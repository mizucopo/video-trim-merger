use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use semver::Version;
use tauri::{AppHandle, Manager};

const SAVE_FAILED: &str = "スキップするバージョンを保存できませんでした。";

pub struct UpdateOffer {
    version: String,
    path: Option<PathBuf>,
}

impl UpdateOffer {
    pub fn new(app: &AppHandle, version: &str, legacy_skip: Option<&str>) -> Option<Self> {
        let directory = app.path().app_local_data_dir().ok();
        Self::for_app(
            &app.package_info().version,
            version,
            directory.as_deref(),
            legacy_skip,
        )
    }

    fn for_app(
        current: &Version,
        version: &str,
        directory: Option<&Path>,
        legacy_skip: Option<&str>,
    ) -> Option<Self> {
        let candidate = Version::parse(version).ok()?;
        if !candidate.pre.is_empty() || !candidate.cmp_precedence(current).is_gt() {
            return None;
        }

        let path = directory.map(|dir| dir.join("skipped-update-version"));
        let saved = path.as_ref().and_then(|path| fs::read_to_string(path).ok());
        if saved.as_deref().or(legacy_skip) == Some(version) {
            return None;
        }
        Some(Self {
            version: version.to_owned(),
            path,
        })
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn skip(&self, displayed_version: &str) -> Result<(), &'static str> {
        if displayed_version != self.version {
            return Err("表示中のアップデートを確認できませんでした。");
        }
        let path = self.path.as_ref().ok_or(SAVE_FAILED)?;
        let parent = path.parent().ok_or(SAVE_FAILED)?;
        fs::create_dir_all(parent).map_err(|_| SAVE_FAILED)?;
        let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|_| SAVE_FAILED)?;
        staged
            .write_all(self.version.as_bytes())
            .map_err(|_| SAVE_FAILED)?;
        staged.persist(path).map_err(|_| SAVE_FAILED)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(dir: &Path, version: &str, legacy: Option<&str>) -> Option<UpdateOffer> {
        UpdateOffer::for_app(&Version::new(1, 2, 2), version, Some(dir), legacy)
    }

    #[test]
    fn only_the_displayed_new_stable_version_can_be_skipped() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path();
        for version in ["1.2.1", "1.2.2+build", "1.2.3-beta.1", "invalid"] {
            assert!(offer(dir, version, None).is_none());
        }
        let pending = offer(dir, "1.2.3", None).unwrap();
        assert!(pending.skip("1.2.4").is_err());
        assert!(!dir.join("skipped-update-version").exists());
        pending.skip(pending.version()).unwrap();
        drop(pending);

        assert!(offer(dir, "1.2.3", None).is_none());
        assert!(offer(&dir.join("other-app"), "1.2.3", None).is_some());
        let next = offer(dir, "1.2.4+build.7", None).unwrap();
        next.skip(next.version()).unwrap();
        assert!(offer(dir, "1.2.4+build.7", None).is_none());
    }

    #[test]
    fn existing_file_takes_priority_over_legacy_webview_storage() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path();
        let legacy = Some("1.2.3");
        assert!(offer(dir, "1.2.3", legacy).is_none());
        assert!(offer(dir, "1.2.4", legacy).is_some());
        let path = dir.join("skipped-update-version");
        assert!(!path.exists());
        fs::write(&path, "1.2.4").unwrap();
        assert!(offer(dir, "1.2.4", legacy).is_none());
        assert!(offer(dir, "1.2.3", legacy).is_some());
        assert_eq!(fs::read_to_string(path).unwrap(), "1.2.4");
    }

    #[test]
    fn failed_save_is_retryable() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path();
        let path = dir.join("skipped-update-version");
        fs::create_dir(&path).unwrap();
        let pending = offer(dir, "1.2.3", None).unwrap();
        assert_eq!(pending.skip("1.2.3"), Err(SAVE_FAILED));
        assert!(offer(dir, "1.2.3", None).is_some());
        fs::remove_dir(path).unwrap();
        pending.skip("1.2.3").unwrap();
        assert!(offer(dir, "1.2.3", None).is_none());
    }
}
