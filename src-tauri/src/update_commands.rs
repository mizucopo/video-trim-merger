use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{Manager, Resource, ResourceId, Webview};
use tauri_plugin_dialog::DialogExt;
use tempfile::NamedTempFile;
use tokio::sync::watch;

use crate::update_policy::UpdateOffer;

const REPOSITORY: &str = "mizucopo/video-trim-merger";
const API: &str = "https://api.github.com";
const DOWNLOAD: &str = "https://github.com";
const UNAVAILABLE: &str = "このアップデートは利用できません。";
const MISSING: &str = "この OS とアーキテクチャに対応する ZIP がありません。";
const NETWORK: &str = "配布元に接続できませんでした。もう一度お試しください。";
const INVALID: &str = "配布 ZIP のサイズまたは SHA-256 を確認できませんでした。";
const SAVE: &str = "選択した場所に ZIP を保存できませんでした。";
const EXISTS: &str = "同名のファイルがあります。別の名前か場所を選んでください。";
const CANCELLED: &str = "ダウンロードをキャンセルしました。";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

fn platform(os: &str, arch: &str) -> Result<&'static str, &'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Ok("linux-x86_64"),
        ("windows", "x86_64") => Ok("windows-x64"),
        ("windows", "aarch64") => Ok("windows-arm64"),
        ("macos", "aarch64") => Ok("macos-arm64"),
        _ => Err(MISSING),
    }
}

#[cfg(target_os = "windows")]
fn native_platform() -> Result<&'static str, &'static str> {
    use windows_sys::Win32::System::{
        SystemInformation::{IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64},
        Threading::{GetCurrentProcess, IsWow64Process2},
    };
    // An x64 process can be running under emulation on Windows ARM64.
    let (mut process, mut native) = (0, 0);
    // SAFETY: The pseudo handle is for this process and both outputs are writable.
    if unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut native) } == 0 {
        return Err(MISSING);
    }
    match native {
        IMAGE_FILE_MACHINE_AMD64 => platform("windows", "x86_64"),
        IMAGE_FILE_MACHINE_ARM64 => platform("windows", "aarch64"),
        _ => Err(MISSING),
    }
}

#[cfg(not(target_os = "windows"))]
fn native_platform() -> Result<&'static str, &'static str> {
    platform(std::env::consts::OS, std::env::consts::ARCH)
}

fn asset_name(version: &str, platform: &str) -> String {
    let project = REPOSITORY.split_once('/').unwrap().1;
    format!("{project}-{version}-{platform}.zip")
}

impl Release {
    fn select(&self, version: &str, platform: &str) -> Result<&Asset, &'static str> {
        if self.draft || self.prerelease || self.tag_name != version {
            return Err("最新版が変わりました。アプリを開き直して確認してください。");
        }
        let name = asset_name(version, platform);
        let mut matching = self.assets.iter().filter(|asset| asset.name == name);
        let asset = matching.next().ok_or(MISSING)?;
        if matching.next().is_some() || asset.state != "uploaded" || asset.size == 0 {
            return Err(MISSING);
        }
        if asset.digest.is_none() {
            return Err(INVALID);
        }
        Ok(asset)
    }
}

fn client() -> Result<Client, &'static str> {
    Client::builder()
        .https_only(true)
        .user_agent(REPOSITORY)
        .build()
        .map_err(|_| NETWORK)
}

async fn latest(client: &Client) -> Result<Release, &'static str> {
    client
        .get(format!("{API}/repos/{REPOSITORY}/releases/latest"))
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| NETWORK)?
        .json()
        .await
        .map_err(|_| UNAVAILABLE)
}

// The webview can only refer to an offer created here. It supplies neither
// the URL nor a destination. Closing the resource also interrupts stalled I/O.
struct Pending {
    offer: UpdateOffer,
    cancelled: watch::Sender<bool>,
}

impl Resource for Pending {
    fn close(self: Arc<Self>) {
        self.cancelled.send_replace(true);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    rid: ResourceId,
    current_version: String,
    version: String,
    skipped: bool,
}

#[tauri::command]
pub async fn check_update(
    webview: Webview,
    legacy_skip: Option<String>,
) -> Result<Option<Update>, &'static str> {
    if webview.label() != "main" {
        return Err(UNAVAILABLE);
    }
    let release = latest(&client()?).await?;
    if release.draft || release.prerelease {
        return Err(UNAVAILABLE);
    }
    let app = webview.app_handle();
    let Some(offer) = UpdateOffer::new(app, &release.tag_name, legacy_skip.as_deref())? else {
        return Ok(None);
    };
    let current_version = app.package_info().version.to_string();
    let version = offer.version().to_owned();
    let skipped = offer.skipped;
    let rid = webview.resources_table().add(Pending {
        offer,
        cancelled: watch::Sender::new(false),
    });
    Ok(Some(Update {
        rid,
        current_version,
        version,
        skipped,
    }))
}

fn pending(webview: &Webview, rid: ResourceId) -> Result<Arc<Pending>, &'static str> {
    if webview.label() != "main" {
        return Err(UNAVAILABLE);
    }
    webview
        .resources_table()
        .get::<Pending>(rid)
        .map_err(|_| UNAVAILABLE)
}

#[tauri::command]
pub async fn skip_update(
    webview: Webview,
    rid: ResourceId,
    version: String,
) -> Result<(), &'static str> {
    pending(&webview, rid)?.offer.skip(&version)
}

async fn stage(
    mut response: reqwest::Response,
    asset: &Asset,
    directory: &Path,
) -> Result<NamedTempFile, &'static str> {
    if response.status() != reqwest::StatusCode::OK {
        return Err(NETWORK);
    }
    let mut file = NamedTempFile::new_in(directory).map_err(|_| SAVE)?;
    let mut hash = Sha256::new();
    let mut remaining = asset.size;
    while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
        remaining = remaining.checked_sub(chunk.len() as u64).ok_or(INVALID)?;
        hash.update(&chunk);
        file.write_all(&chunk).map_err(|_| SAVE)?;
    }
    use std::fmt::Write as _;
    let mut digest = String::from("sha256:");
    for byte in hash.finalize() {
        write!(digest, "{byte:02x}").unwrap();
    }
    if remaining != 0 || asset.digest.as_ref() != Some(&digest) {
        return Err(INVALID);
    }
    file.as_file().sync_all().map_err(|_| SAVE)?;
    Ok(file)
}

fn publish(
    file: NamedTempFile,
    path: &Path,
    cancelled: &watch::Sender<bool>,
) -> Result<(), &'static str> {
    // Serialize cancellation with the one operation that makes the ZIP visible.
    let guard = cancelled.borrow();
    if *guard {
        return Err(CANCELLED);
    }
    file.persist_noclobber(path)
        .map_err(|error| match error.error.kind() {
            std::io::ErrorKind::AlreadyExists => EXISTS,
            _ => SAVE,
        })?;
    Ok(())
}

#[cfg(target_os = "macos")]
mod quarantine {
    use std::{ffi::CString, io, path::Path};

    use objc2::{rc::autoreleasepool, runtime::AnyObject};
    use objc2_foundation::{NSDictionary, NSString, NSURL, NSURLQuarantinePropertiesKey};

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        static kLSQuarantineAgentNameKey: &'static NSString;
        static kLSQuarantineDataURLKey: &'static NSString;
        static kLSQuarantineTypeKey: &'static NSString;
        static kLSQuarantineTypeWebDownload: &'static NSString;
    }

    pub fn mark(path: &Path, download_url: &str) -> io::Result<()> {
        let file_path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        autoreleasepool(|_| {
            let file = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(file_path), false);
            let source = NSURL::URLWithString(&NSString::from_str(download_url))
                .ok_or(io::ErrorKind::InvalidInput)?;
            let name = NSString::from_str(env!("CARGO_PKG_NAME"));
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
                file.setResourceValue_forKey_error(Some(&properties), NSURLQuarantinePropertiesKey)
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
}

#[cfg(target_os = "windows")]
fn mark_download(path: &Path, url: &str) -> std::io::Result<()> {
    // Record the Internet zone on the staged file. Renaming preserves its streams.
    let mut zone = path.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    std::fs::write(
        zone,
        format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={url}\r\n"),
    )
}

async fn choose_destination(
    webview: &Webview,
    name: &str,
) -> Result<Option<PathBuf>, &'static str> {
    let mut dialog = webview
        .dialog()
        .file()
        .set_parent(&webview.window())
        .add_filter("ZIP", &["zip"])
        .set_file_name(name);
    if let Ok(directory) = webview.path().download_dir()
        && directory.is_dir()
    {
        dialog = dialog.set_directory(directory);
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    dialog.save_file(move |selection| {
        let _ = sender.send(selection);
    });
    receiver
        .await
        .map_err(|_| SAVE)?
        .map(|file| file.into_path().map_err(|_| SAVE))
        .transpose()
}

fn zip_path(mut path: PathBuf) -> Result<PathBuf, &'static str> {
    if !path.is_absolute() || path.file_name().is_none() || path.to_str().is_none() {
        return Err(SAVE);
    }
    match path.extension() {
        None => {
            path.set_extension("zip");
        }
        Some(ext) if ext.eq_ignore_ascii_case("zip") => {}
        _ => return Err("ファイル名の末尾に .zip を指定してください。"),
    }
    if path.try_exists().map_err(|_| SAVE)? {
        return Err(EXISTS);
    }
    Ok(path)
}

async fn download(webview: &Webview, pending: &Pending) -> Result<Option<PathBuf>, &'static str> {
    let version = pending.offer.version();
    let target = native_platform()?;
    let name = asset_name(version, target);
    let Some(path) = choose_destination(webview, &name).await? else {
        return Ok(None);
    };
    let path = zip_path(path)?;
    let directory = path.parent().ok_or(SAVE)?;
    // A newer release may have appeared while the native dialog was open.
    let client = client()?;
    let release = latest(&client).await?;
    let asset = release.select(version, target)?;
    // Build the URL from a validated stable SemVer and our own target table.
    let url = format!(
        "{DOWNLOAD}/{REPOSITORY}/releases/download/{version}/{}",
        asset.name
    );
    let response = client
        .get(url.as_str())
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|_| NETWORK)?;
    let file = stage(response, asset, directory).await?;
    #[cfg(target_os = "macos")]
    quarantine::mark(file.path(), &url).map_err(|_| SAVE)?;
    #[cfg(target_os = "windows")]
    mark_download(file.path(), &url).map_err(|_| SAVE)?;
    publish(file, &path, &pending.cancelled)?;
    Ok(Some(path))
}

#[tauri::command]
pub async fn download_update(
    webview: Webview,
    rid: ResourceId,
) -> Result<Option<PathBuf>, &'static str> {
    let pending = pending(&webview, rid)?;
    let mut cancel = pending.cancelled.subscribe();
    tokio::select! {
        biased;
        _ = cancel.wait_for(|value| *value) => Err(CANCELLED),
        result = download(&webview, &pending) => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Read, net::TcpListener, thread};

    fn asset(target: &str) -> Asset {
        let project = REPOSITORY.split_once('/').unwrap().1;
        Asset {
            name: format!("{project}-1.2.3-{target}.zip"),
            size: 3,
            state: "uploaded".into(),
            digest: Some(
                "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            ),
        }
    }

    #[test]
    fn requires_one_matching_product_from_the_same_stable_release() {
        let targets = [
            ("windows", "x86_64", "windows-x64"),
            ("windows", "aarch64", "windows-arm64"),
            ("macos", "aarch64", "macos-arm64"),
            ("linux", "x86_64", "linux-x86_64"),
        ];
        let mut release = Release {
            tag_name: "1.2.3".into(),
            draft: false,
            prerelease: false,
            assets: targets.iter().map(|(_, _, t)| asset(t)).collect(),
        };
        for (os, arch, expected) in targets {
            let target = platform(os, arch).unwrap();
            assert_eq!(
                release.select("1.2.3", target).unwrap().name,
                asset(expected).name
            );
        }
        assert!(platform("linux", "aarch64").is_err());
        assert!(platform("macos", "x86_64").is_err());
        let linux = "linux-x86_64";
        assert!(release.select("1.2.2", linux).is_err());
        release.prerelease = true;
        assert!(release.select("1.2.3", linux).is_err());
        release.prerelease = false;
        release.assets.push(asset(linux));
        assert!(release.select("1.2.3", linux).is_err());
        release.assets.pop();
        release.assets.last_mut().unwrap().name = "Source code.zip".into();
        assert!(release.select("1.2.3", linux).is_err());
    }

    async fn response(status: u16, bytes: &'static str) -> reqwest::Response {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut buffer = [0; 2048];
            let _ = stream.read(&mut buffer).unwrap();
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Length: 3\r\n\r\n{bytes}"
            )
            .unwrap();
        });
        Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}"))
            .send()
            .await
            .unwrap()
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn saved_zip_keeps_download_origin() {
        let directory = tempfile::tempdir().unwrap();
        let file = NamedTempFile::new_in(directory.path()).unwrap();
        let path = directory.path().join("release.zip");
        let url = "https://github.com/example/app/releases/download/1.2.3/release.zip";
        #[cfg(target_os = "macos")]
        quarantine::mark(file.path(), url).unwrap();
        #[cfg(target_os = "windows")]
        mark_download(file.path(), url).unwrap();
        publish(file, &path, &watch::Sender::new(false)).unwrap();
        #[cfg(target_os = "macos")]
        assert!(
            std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(path)
                .output()
                .unwrap()
                .status
                .success()
        );
        #[cfg(target_os = "windows")]
        {
            let mut zone = path.into_os_string();
            zone.push(":Zone.Identifier");
            let contents = fs::read_to_string(zone).unwrap();
            assert!(contents.contains("ZoneId=3") && contents.contains(url));
        }
    }

    #[tokio::test]
    async fn failed_downloads_never_publish_partial_files() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let mut asset = asset("linux-x86_64");
        for (status, bytes) in [(404, "abc"), (200, "ab"), (200, "abd")] {
            assert!(
                stage(response(status, bytes).await, &asset, dir)
                    .await
                    .is_err()
            );
            assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        }
        for wrong_size in [2, 4] {
            asset.size = wrong_size;
            assert!(
                stage(response(200, "abc").await, &asset, dir)
                    .await
                    .is_err()
            );
            assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        }
    }

    #[test]
    fn save_as_accepts_a_custom_zip_and_never_overwrites_an_existing_file() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let path = dir.join("名前 1.zip");
        assert_eq!(zip_path(dir.join("名前 1")).unwrap(), path);
        let uppercase = dir.join("別名.ZIP");
        assert_eq!(zip_path(uppercase.clone()).unwrap(), uppercase);
        assert!(zip_path(dir.join("wrong.exe")).is_err());
        assert!(zip_path("relative.zip".into()).is_err());
        fs::write(&path, b"existing").unwrap();
        assert_eq!(zip_path(dir.join("名前 1")), Err(EXISTS));
        assert_eq!(zip_path(path.clone()), Err(EXISTS));
        assert_eq!(fs::read(path).unwrap(), b"existing");
    }

    #[tokio::test]
    async fn only_a_verified_uncancelled_transfer_can_create_a_new_zip() {
        let directory = tempfile::tempdir().unwrap();
        let dir = directory.path();
        let asset = asset("windows-arm64");
        let path = dir.join(&asset.name);
        let stage_file = || async {
            stage(response(200, "abc").await, &asset, dir)
                .await
                .unwrap()
        };
        let cancel = watch::Sender::new(true);
        assert_eq!(publish(stage_file().await, &path, &cancel), Err(CANCELLED));
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        cancel.send_replace(false);
        publish(stage_file().await, &path, &cancel).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        fs::write(&path, b"existing").unwrap();
        assert!(publish(stage_file().await, &path, &cancel).is_err());
        assert!(
            stage(response(200, "abc").await, &asset, &path)
                .await
                .is_err()
        );
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        assert_eq!(fs::read(&path).unwrap(), b"existing");
    }
}
