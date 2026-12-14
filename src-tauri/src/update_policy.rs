use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use semver::Version;
use tauri::{AppHandle, Manager, async_runtime::RwLock};

const SAVE_FAILED: &str = "スキップするバージョンを保存できませんでした。";

/// Keep this with the app's pending release, whether it opens a page or installs a package.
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

/// One per running app. Owned guards can move into a task and are released on drop.
#[derive(Default)]
pub struct UpdateGate(Arc<RwLock<()>>);

impl UpdateGate {
    pub fn begin_work(&self) -> Result<impl Send + use<>, &'static str> {
        self.0
            .clone()
            .try_read_owned()
            .map_err(|_| "アップデート中です。")
    }

    pub fn begin_update(&self) -> Result<impl Send + use<>, &'static str> {
        self.0
            .clone()
            .try_write_owned()
            .map_err(|_| "作業または別の更新が終わってから、もう一度更新を選んでください。")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread};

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

    #[test]
    fn all_work_must_finish_before_an_exclusive_update() {
        let gate = UpdateGate::default();
        let first = gate.begin_work().unwrap();
        let last = gate.begin_work().unwrap();
        assert!(gate.begin_update().is_err());
        drop(first);
        assert!(gate.begin_update().is_err());
        drop(last);
        let update = gate.begin_update().unwrap();
        assert!(gate.begin_work().is_err());
        assert!(gate.begin_update().is_err());
        drop(update);
        assert!(gate.begin_work().is_ok());
    }

    #[test]
    fn simultaneous_starts_have_exactly_one_winner() {
        let gate = UpdateGate::default();
        let barrier = Barrier::new(2);
        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                barrier.wait();
                let work = gate.begin_work();
                barrier.wait();
                work.is_ok()
            });
            barrier.wait();
            let update = gate.begin_update();
            // Both attempts must finish before either guard is dropped.
            barrier.wait();
            assert_ne!(worker.join().unwrap(), update.is_ok());
        });
    }

    #[test]
    fn failure_cancellation_and_unwinding_release_guards() {
        let gate = UpdateGate::default();
        let fail = || {
            let _update = gate.begin_update()?;
            Err::<(), _>("install failed")
        };
        assert_eq!(fail(), Err("install failed"));
        let guard = gate.begin_update().unwrap();
        let cancelled = async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        };
        drop(cancelled);
        let work = gate.begin_work().unwrap();
        assert!(
            thread::spawn(move || {
                let _work = work;
                panic!("work aborted");
            })
            .join()
            .is_err()
        );
        assert!(gate.begin_update().is_ok());
        assert!(gate.begin_work().is_ok());
    }
}
