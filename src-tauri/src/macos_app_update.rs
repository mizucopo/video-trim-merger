use objc2::{rc::autoreleasepool, runtime::AnyObject};
use objc2_foundation::{NSDictionary, NSString, NSURL, NSURLQuarantinePropertiesKey};
use std::{
    error::Error,
    ffi::{CString, OsStr},
    fs, io,
    os::unix::process::CommandExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};
use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    static kLSQuarantineAgentNameKey: &'static NSString;
    static kLSQuarantineDataURLKey: &'static NSString;
    static kLSQuarantineTypeKey: &'static NSString;
    static kLSQuarantineTypeWebDownload: &'static NSString;
}

pub fn install(app: &AppHandle, update: &Update, bytes: &[u8]) -> Result<PathBuf, Box<dyn Error>> {
    let executable = fs::canonicalize(std::env::current_exe()?)?;
    let macos = executable.parent().ok_or("missing executable directory")?;
    let bundle = macos
        .parent()
        .and_then(Path::parent)
        .filter(|path| path.extension() == Some(OsStr::new("app")))
        .filter(|_| macos.ends_with("Contents/MacOS"))
        .ok_or("executable is not in an application bundle")?;

    // Use Tauri's normal signed installer in a private sibling directory. The installed
    // path only sees the replacement after its quarantine information is in place.
    let staging = tempfile::Builder::new()
        .prefix(".tauri-update-")
        .tempdir_in(bundle.parent().ok_or("missing application directory")?)?;
    let replacement = staging.path().join("update.app");
    fs::create_dir(&replacement)?;
    let updater = app
        .updater_builder()
        .executable_path(replacement.join("Contents/MacOS/update"))
        .build()?;
    let staged_update = updater
        .restore_update(update.raw_json.clone())?
        .ok_or("staged update is no longer newer")?;
    staged_update.install(bytes)?;

    verify_bundle(&replacement, &app.config().identifier, &update.version)?;
    quarantine_bundle(&replacement, update.download_url.as_str())?;
    // The ad-hoc signed bundle must be assessed as a new download by macOS.
    exchange_paths(&replacement, bundle)?;
    Ok(bundle.to_path_buf())
}

fn verify_bundle(path: &Path, identifier: &str, version: &str) -> Result<(), Box<dyn Error>> {
    let contents = path.join("Contents");
    let executable_dir = contents.join("MacOS");
    if !fs::symlink_metadata(&contents)?.is_dir()
        || !fs::symlink_metadata(&executable_dir)?.is_dir()
    {
        return Err("invalid application layout".into());
    }
    let info = contents.join("Info.plist");
    if !fs::symlink_metadata(&info)?.is_file() {
        return Err("missing application metadata".into());
    }
    let metadata = plist::Value::from_file(info)?;
    let metadata = metadata
        .as_dictionary()
        .ok_or("invalid application metadata")?;
    let string = |key| metadata.get(key).and_then(plist::Value::as_string);
    if string("CFBundleIdentifier") != Some(identifier)
        || string("CFBundleShortVersionString") != Some(version)
    {
        return Err("bundle identifier or version does not match the update".into());
    }
    let executable = Path::new(string("CFBundleExecutable").ok_or("missing bundle executable")?);
    let mut components = executable.components();
    if !matches!(components.next(), Some(Component::Normal(_)))
        || components.next().is_some()
        || !fs::symlink_metadata(executable_dir.join(executable))?.is_file()
    {
        return Err("invalid bundle executable".into());
    }
    if !has_valid_code_signature(path)? {
        return Err("updated bundle has an invalid macOS code signature".into());
    }
    Ok(())
}

fn has_valid_code_signature(path: &Path) -> io::Result<bool> {
    Ok(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "--"])
        .arg(path)
        .output()?
        .status
        .success())
}

fn quarantine_bundle(path: &Path, download_url: &str) -> io::Result<()> {
    let bundle_path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    autoreleasepool(|_| {
        let bundle = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(bundle_path), true);
        let source = NSURL::URLWithString(&NSString::from_str(download_url))
            .ok_or(io::ErrorKind::InvalidInput)?;
        let name = NSString::from_str("Tauri Updater");
        // SAFETY: These are immutable CoreServices NSString constants. The values are
        // a download agent name, source NSURL and web-download type as required by the API.
        unsafe {
            let properties = NSDictionary::<NSString, AnyObject>::from_slices(
                &[
                    kLSQuarantineAgentNameKey,
                    kLSQuarantineDataURLKey,
                    kLSQuarantineTypeKey,
                ],
                &[&name, &source, kLSQuarantineTypeWebDownload],
            );
            bundle.setResourceValue_forKey_error(Some(&properties), NSURLQuarantinePropertiesKey)
        }
        .map_err(|error| io::Error::other(error.to_string()))
    })?;
    let path = CString::new(path.as_os_str().as_encoded_bytes())?;
    // SAFETY: The strings are NUL-terminated. A null buffer with length zero queries the size.
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    match size {
        1.. => Ok(()),
        0 => Err(io::Error::other("empty quarantine information")),
        _ => Err(io::Error::last_os_error()),
    }
}

fn exchange_paths(staged: &Path, installed: &Path) -> io::Result<()> {
    let staged = CString::new(staged.as_os_str().as_encoded_bytes())?;
    let installed = CString::new(installed.as_os_str().as_encoded_bytes())?;
    // SAFETY: Both arguments are valid NUL-terminated paths and remain alive for the call.
    if unsafe { libc::renamex_np(staged.as_ptr(), installed.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn schedule_relaunch(bundle: &Path) -> io::Result<()> {
    // Wait for normal app shutdown to release the single-instance lock. LaunchServices
    // owns the only startup attempt, including any Gatekeeper prompt.
    Command::new("/bin/sh")
        .args([
            "-c",
            r#"remaining=300
while kill -0 "$1" 2>/dev/null; do
    [ "$remaining" -gt 0 ] || exit 1
    remaining=$((remaining - 1))
    /bin/sleep 0.1
done
exec /usr/bin/open -n -g "$2""#,
            "tauri-relaunch",
        ])
        .arg(std::process::id().to_string())
        .arg(bundle)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atomically_exchanges_the_quarantined_bundle_and_rollback_copy() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("installed.app");
        let new = directory.path().join("staged.app");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&new).unwrap();
        fs::write(old.join("version"), "3.14.0").unwrap();
        fs::write(new.join("version"), "3.15.0").unwrap();
        quarantine_bundle(&new, "https://example.invalid/update.app.tar.gz").unwrap();

        exchange_paths(&new, &old).unwrap();
        assert_eq!(fs::read_to_string(old.join("version")).unwrap(), "3.15.0");
        assert_eq!(fs::read_to_string(new.join("version")).unwrap(), "3.14.0");
        assert!(
            Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(old)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[test]
    fn failed_exchange_keeps_the_current_bundle() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("installed.app");
        fs::create_dir(&old).unwrap();
        assert!(exchange_paths(&directory.path().join("missing.app"), &old).is_err());
        assert!(old.is_dir());
    }
}
