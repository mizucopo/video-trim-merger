use objc2::{rc::autoreleasepool, runtime::AnyObject};
use objc2_foundation::{
    NSDictionary, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL,
    NSURLQuarantinePropertiesKey,
};
use std::{
    error::Error,
    ffi::{CString, OsStr},
    fs, io,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::CommandExt,
    },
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

    let parent = bundle.parent().ok_or("missing application directory")?;
    let original = directories(parent, bundle)?;
    // Never ask for authorization to extract untrusted bytes. Foundation can find a
    // writable staging directory on the installation volume even for /Applications.
    let staging = staging_directory(parent, bundle)?;
    let replacement = staging.path().join("update.app");
    fs::create_dir(&replacement)?;
    check_volume(bundle, &replacement)?;
    let updater = app
        .updater_builder()
        .executable_path(replacement.join("Contents/MacOS/update"))
        .build()?;
    let staged_update = updater
        .restore_update(update.raw_json.clone())?
        .ok_or("staged update is no longer newer")?;
    staged_update.install(bytes)?;

    let new_id = directory_id(&replacement)?;
    let hash = code_hash(&replacement)?;
    verify_bundle(&replacement, &app.config().identifier, &update.version)?;
    quarantine_bundle(&replacement, update.download_url.as_str())?;
    if directory_id(&replacement)? != new_id {
        return Err("replacement changed during verification".into());
    }
    // The ad-hoc signed bundle must be assessed as a new download by macOS.
    replace_bundle(
        &replacement,
        bundle,
        &original,
        exchange_paths,
        |privileged| {
            run_worker(
                &replacement,
                bundle,
                &original,
                &new_id,
                &hash,
                privileged.then_some(AUTHORIZE),
                REPLACE,
            )
        },
    )?;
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

fn staging_directory(parent: &Path, bundle: &Path) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder
        .prefix(".tauri-update-")
        .permissions(fs::Permissions::from_mode(0o700));
    match builder.tempdir_in(parent) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let temporary = fs::canonicalize(std::env::temp_dir())?;
            if fs::metadata(&temporary)?.dev() == fs::metadata(bundle)?.dev() {
                return builder.tempdir_in(temporary);
            }
            let directory = autoreleasepool(|_| {
                let path = NSString::from_str(bundle.to_str().ok_or(io::ErrorKind::InvalidInput)?);
                let url = NSURL::fileURLWithPath_isDirectory(&path, true);
                NSFileManager::defaultManager()
                    .URLForDirectory_inDomain_appropriateForURL_create_error(
                        NSSearchPathDirectory::ItemReplacementDirectory,
                        NSSearchPathDomainMask::UserDomainMask,
                        Some(&url),
                        true,
                    )
                    .map_err(|e| io::Error::other(e.to_string()))?
                    .path()
                    .map(|path| PathBuf::from(path.to_string()))
                    .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))
            })?;
            builder.tempdir_in(fs::canonicalize(directory)?)
        }
        result => result,
    }
}

fn check_volume(bundle: &Path, staged: &Path) -> io::Result<()> {
    if fs::metadata(bundle)?.dev() != fs::metadata(staged)?.dev() {
        return Err(io::ErrorKind::CrossesDevices.into());
    }
    let path = CString::new(bundle.as_os_str().as_encoded_bytes())?;
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: statfs initializes the buffer on success and the path is NUL-terminated.
    if unsafe { libc::statfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { info.assume_init() }.f_flags & libc::MNT_RDONLY as u32 != 0 {
        return Err(io::ErrorKind::ReadOnlyFilesystem.into());
    }
    Ok(())
}

fn directory_id(path: &Path) -> io::Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    // A rename on macOS may change Unicode normalization. Compare file IDs,
    // and reject symlinks without treating equivalent spellings as different apps.
    if !metadata.is_dir() || path.ancestors().skip(1).any(Path::is_symlink) {
        return Err(io::Error::other("application path changed"));
    }
    Ok(format!("{}:{}", metadata.dev(), metadata.ino()))
}

fn directories(parent: &Path, bundle: &Path) -> io::Result<[String; 2]> {
    Ok([directory_id(parent)?, directory_id(bundle)?])
}

// AppleScript quotes every argument individually. The privileged process runs
// only the embedded system-script source, never code from either application.
const AUTHORIZE: &str = r#"on run argv
    set cmd to "/bin/sh -c"
    repeat with arg in argv
        set cmd to cmd & " " & quoted form of (contents of arg)
    end repeat
    return do shell script cmd with administrator privileges
end run"#;

// Keep the supervisor in the same authorization session. A worker killed between
// moves cannot run its finally block. Recovery never retries the installation.
const SUPERVISE: &str = r#"token=$(/usr/bin/uuidgen) || exit 1
/usr/bin/osascript -l JavaScript -e "$@" "$token" ||
    exec /usr/bin/osascript -l JavaScript -e "$@" "$token" recover"#;

const REPLACE: &str = include_str!("macos_replace.jxa");

fn code_hash(bundle: &Path) -> io::Result<String> {
    let result = Command::new("/usr/bin/codesign")
        .args(["--display", "-vvv", "--"])
        .arg(bundle)
        .output()?;
    String::from_utf8_lossy(&result.stderr)
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .filter(|hash| {
            result.status.success()
                && hash.len() == 40
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("missing code directory hash"))
}

fn replace_bundle(
    staged: &Path,
    installed: &Path,
    original: &[String; 2],
    exchange: impl FnOnce(&Path, &Path) -> io::Result<()>,
    worker: impl Fn(bool) -> io::Result<()>,
) -> io::Result<()> {
    let parent = installed.parent().ok_or(io::ErrorKind::InvalidInput)?;
    check_volume(installed, staged)?;
    if &directories(parent, installed)? != original {
        return Err(io::Error::other("installation changed during update"));
    }
    let Err(error) = exchange(staged, installed) else {
        return Ok(());
    };
    let error = match error.raw_os_error() {
        Some(libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOSYS | libc::EINVAL) => {
            let Err(error) = worker(false) else {
                return Ok(());
            };
            error
        }
        _ => error,
    };
    if error.kind() == io::ErrorKind::PermissionDenied {
        worker(true)
    } else {
        Err(error)
    }
}

fn run_worker(
    staged: &Path,
    installed: &Path,
    original: &[String; 2],
    new_id: &str,
    hash: &str,
    authorization: Option<&str>,
    script: &str,
) -> io::Result<()> {
    let mut command = match authorization {
        Some(source) => {
            let mut command = Command::new("/usr/bin/osascript");
            command.args(["-e", source]);
            command
        }
        None => {
            let mut command = Command::new("/bin/sh");
            command.arg("-c");
            command
        }
    };
    let output = command
        .args([SUPERVISE, "tauri-replace"])
        .arg(script)
        .arg(installed.parent().ok_or(io::ErrorKind::InvalidInput)?)
        .arg(installed.file_name().ok_or(io::ErrorKind::InvalidInput)?)
        .args(original)
        .arg(staged)
        .arg(new_id)
        .arg(hash)
        .arg(if authorization.is_some() {
            "copy"
        } else {
            "move"
        })
        .process_group(0)
        .output()
        .map_err(io::Error::other)?;
    match (output.status.success(), output.stdout.trim_ascii()) {
        (true, b"installed") => Ok(()),
        (true, b"permission") if authorization.is_none() => {
            Err(io::ErrorKind::PermissionDenied.into())
        }
        _ => Err(io::Error::other("application replacement did not complete")),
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
    relaunch_command(bundle, std::process::id()).spawn()?;
    Ok(())
}

fn relaunch_command(bundle: &Path, pid: u32) -> Command {
    let mut command = Command::new("/bin/sh");
    command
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
        .arg(pid.to_string())
        .arg(bundle)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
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

    struct Fixture {
        _dir: tempfile::TempDir,
        staging: tempfile::TempDir,
        old: PathBuf,
        new: PathBuf,
        original: [String; 2],
        new_id: String,
    }

    impl Fixture {
        fn create() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let parent = dir.path().canonicalize().unwrap();
            let old = parent.join("O'ld アプリ.app");
            let staging = staging_directory(&parent, &old).unwrap();
            let new = staging.path().join("update.app");
            fs::create_dir(&old).unwrap();
            fs::write(old.join("version"), "old").unwrap();
            fs::create_dir(&new).unwrap();
            quarantine_bundle(&new, "https://example.invalid/update.app.tar.gz").unwrap();
            let original = directories(&parent, &old).unwrap();
            let new_id = directory_id(&new).unwrap();
            Self {
                _dir: dir,
                staging,
                old,
                new,
                original,
                new_id,
            }
        }

        fn worker(&self, authorization: Option<&str>, script: &str) -> io::Result<()> {
            run_worker(
                &self.new,
                &self.old,
                &self.original,
                &self.new_id,
                &code_hash(&self.new)?,
                authorization,
                script,
            )
        }

        fn old_intact(&self) {
            assert_eq!(directory_id(&self.old).unwrap(), self.original[1]);
            assert_eq!(fs::read(self.old.join("version")).unwrap(), b"old");
        }

        fn sign(&self) {
            let contents = self.new.join("Contents");
            fs::create_dir_all(contents.join("MacOS")).unwrap();
            fs::copy(
                std::env::current_exe().unwrap(),
                contents.join("MacOS/fixture"),
            )
            .unwrap();
            fs::write(
                contents.join("Info.plist"),
                r#"<plist version="1.0"><dict>
                <key>CFBundleExecutable</key><string>fixture</string>
                <key>CFBundleIdentifier</key><string>test.fixture</string>
                <key>CFBundleShortVersionString</key><string>2.0.0</string>
                <key>CFBundlePackageType</key><string>APPL</string>
            </dict></plist>"#,
            )
            .unwrap();
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(&self.new)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            verify_bundle(&self.new, "test.fixture", "2.0.0").unwrap();
        }

        fn quarantined(&self) {
            let result = Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&self.old)
                .output()
                .unwrap();
            assert!(result.status.success() && !result.stdout.trim_ascii().is_empty());
        }
    }

    #[test]
    fn unsupported_swap_keeps_the_verified_quarantined_app() {
        let f = Fixture::create();
        f.sign();
        replace_bundle(
            &f.new,
            &f.old,
            &f.original,
            |_, _| Err(io::Error::from_raw_os_error(libc::ENOTSUP)),
            |admin| {
                assert!(!admin);
                f.worker(None, REPLACE)
            },
        )
        .unwrap();
        assert_eq!(directory_id(&f.old).unwrap(), f.new_id);
        verify_bundle(&f.old, "test.fixture", "2.0.0").unwrap();
        f.quarantined();
    }

    #[test]
    fn restores_on_move_failure_or_interruption_and_retains_an_unrestorable_backup() {
        for fault in [
            "return false;",
            "throw Error('interrupted');",
            "ObjC.import('stdlib'); $.exit(23);",
            "$.mkdir(destination, 448); return false;",
        ] {
            let f = Fixture::create();
            f.sign();
            // Inject only the second move. The first move and recovery use FileManager.
            let script = format!(
                r#"{REPLACE}
                const normalMove = move;
                move = function(source, destination, error) {{
                    if (source.endsWith("/update.app")) {{ {fault} }}
                    return normalMove(source, destination, error);
                }};"#
            );
            assert!(f.worker(None, &script).is_err());
            drop(f.staging);
            if fault.contains("mkdir") {
                assert!(f.old.is_dir() && !f.old.join("version").exists());
                let backup = fs::read_dir(f.old.parent().unwrap())
                    .unwrap()
                    .flatten()
                    .map(|entry| entry.path().join("previous.app"))
                    .find(|path| path.is_dir())
                    .expect("missing recovery copy");
                assert_eq!(directory_id(&backup).unwrap(), f.original[1]);
                assert_eq!(fs::read(backup.join("version")).unwrap(), b"old");
            } else {
                assert_eq!(directory_id(&f.old).unwrap(), f.original[1]);
            }
        }
    }

    #[test]
    fn permission_denial_does_not_retry_or_replace_the_app() {
        let f = Fixture::create();
        for errno in [
            libc::EACCES,
            libc::EPERM,
            libc::EIO,
            libc::EROFS,
            libc::EXDEV,
            libc::ENOENT,
        ] {
            let calls = std::cell::Cell::new(0);
            assert!(
                replace_bundle(
                    &f.new,
                    &f.old,
                    &f.original,
                    |_, _| Err(io::Error::from_raw_os_error(errno)),
                    |admin| {
                        assert!(admin);
                        calls.set(calls.get() + 1);
                        Err(io::ErrorKind::PermissionDenied.into())
                    }
                )
                .is_err()
            );
            assert_eq!(
                calls.get(),
                usize::from(matches!(errno, libc::EACCES | libc::EPERM))
            );
            f.old_intact();
        }
    }

    #[test]
    fn protected_install_uses_same_volume_and_only_prompts_for_replacement() {
        let mut f = Fixture::create();
        f.sign();
        let parent = f.old.parent().unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
        let outside = staging_directory(parent, &f.old);
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
        let outside = outside.unwrap();
        check_volume(&f.old, outside.path()).unwrap();
        assert_eq!(fs::metadata(outside.path()).unwrap().mode() & 0o777, 0o700);
        let new = outside.path().join("update.app");
        fs::rename(&f.new, &new).unwrap();
        f.new = new;
        f.staging = outside;

        // Use a real write restriction, then grant access only to the test
        // directory. Never request credentials or modify a system application.
        let approved = AUTHORIZE.replace(" with administrator privileges", "");
        fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
        let result = replace_bundle(&f.new, &f.old, &f.original, exchange_paths, |admin| {
            assert!(admin);
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
            f.worker(Some(&approved), REPLACE)
        });
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
        result.unwrap();
        verify_bundle(&f.old, "test.fixture", "2.0.0").unwrap();
        f.quarantined();
    }

    #[test]
    fn rechecks_pinned_signature_and_handles_cancelled_authorization() {
        let f = Fixture::create();
        f.sign();
        let cancelled = "on run argv\nerror number -128\nend run";
        assert!(f.worker(Some(cancelled), REPLACE).is_err());
        f.old_intact();
        let approved = AUTHORIZE.replace(" with administrator privileges", "");
        assert!(
            run_worker(
                &f.new,
                &f.old,
                &f.original,
                &f.new_id,
                "0000000000000000000000000000000000000000",
                Some(&approved),
                REPLACE
            )
            .is_err()
        );
        f.old_intact();
    }

    #[test]
    fn refuses_a_changed_path_before_or_during_authorization() {
        let f = Fixture::create();
        f.sign();
        let saved = f.old.with_extension("saved");
        fs::rename(&f.old, &saved).unwrap();
        fs::create_dir(&f.old).unwrap();
        assert!(
            replace_bundle(
                &f.new,
                &f.old,
                &f.original,
                |_, _| panic!("exchanged changed path"),
                |_| panic!("asked for authorization")
            )
            .is_err()
        );
        let approved = AUTHORIZE.replace(" with administrator privileges", "");
        assert!(f.worker(Some(&approved), REPLACE).is_err());
        assert_eq!(directory_id(&saved).unwrap(), f.original[1]);
        assert!(f.new.is_dir());
    }

    #[test]
    fn refuses_invalid_metadata_signature_or_missing_quarantine() {
        let f = Fixture::create();
        f.sign();
        assert!(verify_bundle(&f.new, "other", "2.0.0").is_err());
        assert!(verify_bundle(&f.new, "test.fixture", "3.0.0").is_err());
        let hash = code_hash(&f.new).unwrap();
        fs::write(f.new.join("Contents/MacOS/fixture"), "invalid").unwrap();
        assert!(
            replace_bundle(
                &f.new,
                &f.old,
                &f.original,
                |_, _| Err(io::Error::from_raw_os_error(libc::ENOTSUP)),
                |admin| {
                    assert!(!admin);
                    run_worker(&f.new, &f.old, &f.original, &f.new_id, &hash, None, REPLACE)
                }
            )
            .is_err()
        );
        f.old_intact();
        assert!(verify_bundle(&f.new, "test.fixture", "2.0.0").is_err());
        let bare = f.staging.path().join("bare.app");
        fs::create_dir(&bare).unwrap();
        assert!(
            run_worker(
                &bare,
                &f.old,
                &f.original,
                &directory_id(&bare).unwrap(),
                "0000000000000000000000000000000000000000",
                None,
                REPLACE
            )
            .is_err()
        );
        f.old_intact();
    }

    #[test]
    fn relaunches_only_via_launch_services() {
        let bundle = Path::new("/Applications/O'ld App.app");
        let command = relaunch_command(bundle, 12345);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(command.get_program(), "/bin/sh");
        assert!(
            args[1]
                .to_str()
                .unwrap()
                .ends_with(r#"exec /usr/bin/open -n -g "$2""#)
        );
        assert_eq!(args[3], "12345");
        assert_eq!(args[4], bundle);
    }
}
