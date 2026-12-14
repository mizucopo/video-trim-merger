use std::{fs, path::Path};

use tauri::Manager;
use tauri_plugin_updater::{Error, Result, UpdaterExt};

pub fn install(app: &tauri::AppHandle, manifest: serde_json::Value, bytes: &[u8]) -> Result<()> {
    let path = app
        .env()
        .appimage
        .ok_or(Error::FailedToDetermineExtractPath)?;
    replace(Path::new(&path), |staged| {
        app.updater_builder()
            .executable_path(staged)
            .build()?
            .restore_update(manifest)?
            .ok_or(Error::ReleaseNotFound)?
            .install(bytes)
    })
}

// The plugin moves its target aside before writing. Only ever give it a disposable
// target on the same filesystem, then switch the original path in one rename.
pub fn replace(path: &Path, install: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let parent = path.parent().ok_or(Error::FailedToDetermineExtractPath)?;
    let directory = tempfile::tempdir_in(parent)?;
    let staged = directory.path().join("update.AppImage");
    fs::File::create(&staged)?;
    install(&staged)?;
    let file = fs::File::open(&staged)?;
    file.set_permissions(fs::metadata(path)?.permissions())?;
    file.sync_all()?;
    fs::rename(staged, path)?;
    Ok(())
}
