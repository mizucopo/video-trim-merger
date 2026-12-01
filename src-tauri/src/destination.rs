use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::edit::Plan;
use crate::media::{self, Clip, FileIdentity, FileKey, directory_identity};
use crate::operation::{Operation, check_cancelled};

pub(crate) fn directory(path: &Path) -> Result<PathBuf, String> {
    let path = path.canonicalize().map_err(|error| error.to_string())?;
    if !path.is_dir() || path.to_str().is_none() {
        return Err("フォルダを利用できません。".into());
    }
    Ok(path)
}

pub(crate) fn suggested_name(directory: &Path, date: Option<&str>) -> Result<String, String> {
    let stem = date.unwrap_or("merged");
    for index in 0.. {
        let name = if index == 0 {
            format!("{stem}.mp4")
        } else {
            format!("{stem}({index}).mp4")
        };
        match fs::symlink_metadata(directory.join(&name)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(name),
            Err(error) => return Err(error.to_string()),
            Ok(_) => {}
        }
    }
    unreachable!()
}

pub(crate) const RESELECT_DESTINATION: &str =
    "保存先のファイルまたは上書き確認の対象を確認できません。保存先を選び直してください。";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) path: PathBuf,
    folder_identity: FileKey,
    existing: Option<FileIdentity>,
}

impl Destination {
    pub(crate) fn inspect(path: &Path) -> Result<Self, String> {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Err("保存先を確認できません。".into());
        };
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
            || !name
                .to_str()
                .is_some_and(|name| !name.chars().any(|char| char.is_control() || char == ':'))
        {
            return Err("拡張子が .mp4 のファイル名を入力してください。".into());
        }
        let folder = directory(folder).map_err(|_| RESELECT_DESTINATION.to_string())?;
        let folder_identity = directory_identity(&folder)
            .map_err(|error| format!("{RESELECT_DESTINATION} ({error})"))?;
        let path = folder.join(name);
        let existing = identity_at(&path)?;
        Ok(Self {
            path,
            folder_identity,
            existing,
        })
    }

    pub(crate) fn confirmed(
        path: &Path,
        before_prompt: Option<Result<Self, String>>,
    ) -> Result<Self, String> {
        let selected = Self::inspect(path)?;
        match before_prompt.transpose()? {
            Some(before) if before == selected => Ok(selected),
            None if selected.existing.is_none() => Ok(selected),
            _ => Err(RESELECT_DESTINATION.into()),
        }
    }

    #[cfg(windows)]
    pub(crate) fn inspect_existing(path: &Path) -> Result<Self, String> {
        let destination = Self::inspect(path)?;
        if destination.existing.is_none() {
            return Err(RESELECT_DESTINATION.into());
        }
        Ok(destination)
    }

    pub(crate) fn verify_overwrite(
        &self,
        source: &[Clip],
        plan: &Plan,
        operation: Option<&Operation>,
    ) -> Result<(), String> {
        self.check()?;
        if let Some(identity) = &self.existing {
            if plan
                .edits
                .iter()
                .any(|edit| edit.clip.identity.same_file(identity))
            {
                return Err("結合に使う元動画と同じ保存先は選べません。".into());
            }
            // A hard-linked alias of a source is never an overwrite target.
            if source.iter().any(|clip| clip.identity.same_file(identity))
                && !source.iter().any(|clip| clip.path == self.path)
            {
                return Err("元動画と同じファイルを指す保存先は選べません。".into());
            }
            let previous_output = media::probe_with_operation(&self.path, operation)
                .ok()
                .and_then(|probe| edit_record(&probe.format))
                .is_some();
            check_cancelled(operation)?;
            self.check()?;
            if !previous_output {
                return Err(
                    "本アプリの書き出し結果と確認できない既存ファイルは上書きできません。".into(),
                );
            }
        }
        Ok(())
    }

    pub(crate) fn parent(&self) -> &Path {
        self.path.parent().expect("destination has a directory")
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        if directory_identity(self.parent()).ok() != Some(self.folder_identity) {
            return Err(RESELECT_DESTINATION.into());
        }
        if identity_at(&self.path)? != self.existing {
            return Err(RESELECT_DESTINATION.into());
        }
        Ok(())
    }

    pub(crate) fn install(&self, staged: &Path, staging: TempDir) -> Result<(), String> {
        fs::OpenOptions::new()
            .write(true)
            .open(staged)
            .and_then(|file| file.sync_all())
            .map_err(|error| format!("書き出しを同期できません: {error}"))?;
        self.check()?;
        let Some(approved) = &self.existing else {
            return self.publish(staged);
        };

        let backup = staging.path().join("previous.mp4");
        fs::rename(&self.path, &backup).map_err(|error| {
            format!("{RESELECT_DESTINATION} (確認済み出力を待避できません: {error})")
        })?;
        let result = (|| {
            let moved = FileIdentity::read(&backup)
                .map_err(|error| format!("{RESELECT_DESTINATION} ({error})"))?;
            if !approved.same_contents(&moved) {
                return Err(RESELECT_DESTINATION.into());
            }
            if directory_identity(self.parent()).ok() != Some(self.folder_identity) {
                return Err(RESELECT_DESTINATION.into());
            }
            self.publish(staged)
        })();
        if let Err(error) = result {
            if let Err(restore) = move_exclusive(&backup, &self.path) {
                let path = staging.keep().join("previous.mp4");
                return Err(format!(
                    "{error} 待避したファイル: {} ({restore})",
                    path.display()
                ));
            }
            return Err(error);
        }
        Ok(())
    }

    fn publish(&self, staged: &Path) -> Result<(), String> {
        move_exclusive(staged, &self.path).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                RESELECT_DESTINATION.into()
            } else {
                format!("書き出しを配置できません: {error}")
            }
        })
    }
}

pub(crate) fn edit_record(format: &serde_json::Value) -> Option<serde_json::Value> {
    let record: serde_json::Value =
        serde_json::from_str(format["tags"]["comment"].as_str()?).ok()?;
    (record["app"] == "video-trim-merger" && record["version"] == 1).then_some(record)
}

fn identity_at(path: &Path) -> Result<Option<FileIdentity>, String> {
    match FileIdentity::read(path) {
        Ok(identity) => Ok(Some(identity)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{RESELECT_DESTINATION} ({error})")),
    }
}

#[cfg(target_os = "macos")]
fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // RENAME_EXCL asks the filesystem to reject a target created since the last check.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let from = wide(from);
    let to = wide(to);
    // With no flags, the same-volume move fails if the destination already exists.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(not(target_os = "macos"), not(windows)))]
fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    // Both paths are on the same volume. The staging directory owns cleanup.
    fs::hard_link(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::{CANCELLED, CancelStatus, Operations};

    #[test]
    fn suggests_first_available_name() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("2026-11-19.mp4"), b"existing").unwrap();
        fs::write(dir.path().join("2026-11-19(1).mp4"), b"existing").unwrap();
        fs::write(dir.path().join("2026-11-19(3).mp4"), b"existing").unwrap();
        assert_eq!(
            suggested_name(dir.path(), Some("2026-11-19")).unwrap(),
            "2026-11-19(2).mp4"
        );
        assert_eq!(suggested_name(dir.path(), None).unwrap(), "merged.mp4");
        fs::write(dir.path().join("merged.mp4"), b"existing").unwrap();
        assert_eq!(suggested_name(dir.path(), None).unwrap(), "merged(1).mp4");
    }

    #[cfg(unix)]
    #[test]
    fn treats_a_dangling_symlink_as_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("missing", dir.path().join("merged.mp4")).unwrap();
        assert_eq!(suggested_name(dir.path(), None).unwrap(), "merged(1).mp4");
    }

    #[test]
    fn requires_a_matching_native_confirmation_for_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.mp4");
        let absent = Destination::inspect(&path);
        fs::write(&path, b"previous").unwrap();

        assert!(Destination::confirmed(&path, None).is_err());
        assert!(Destination::confirmed(&path, Some(absent)).is_err());

        let sibling = dir.path().join("sibling.mp4");
        fs::hard_link(&path, &sibling).unwrap();
        assert!(Destination::confirmed(&path, Some(Destination::inspect(&sibling))).is_err());
        assert!(Destination::confirmed(&path, Some(Destination::inspect(&path))).is_ok());
    }

    #[test]
    fn rejects_replacement_or_removal_during_native_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.mp4");
        fs::write(&path, b"previous").unwrap();
        let removed = Destination::inspect(&path);
        let replaced = Destination::inspect(&path);
        fs::rename(&path, dir.path().join("previous.mp4")).unwrap();
        assert!(Destination::confirmed(&path, Some(removed)).is_err());
        fs::write(&path, b"replacement").unwrap();
        assert!(Destination::confirmed(&path, Some(replaced)).is_err());
        assert_eq!(fs::read(path).unwrap(), b"replacement");
    }

    #[test]
    fn a_destination_created_before_publish_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.mp4");
        let staging = tempfile::tempdir_in(dir.path()).unwrap();
        let output = staging.path().join("ready.mp4");
        fs::write(&output, b"staged").unwrap();
        let destination = Destination::confirmed(&path, None).unwrap();
        fs::write(&path, b"competitor").unwrap();
        assert!(destination.install(&output, staging).is_err());
        assert_eq!(fs::read(path).unwrap(), b"competitor");
    }

    #[test]
    fn confirmed_overwrite_requires_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.mp4");
        fs::write(&path, b"approved").unwrap();
        let destination = Destination::confirmed(&path, Some(Destination::inspect(&path))).unwrap();
        let staging = tempfile::tempdir_in(dir.path()).unwrap();
        let output = staging.path().join("ready.mp4");
        fs::write(&output, b"staged").unwrap();
        fs::rename(&path, dir.path().join("approved.mp4")).unwrap();
        fs::write(&path, b"new file").unwrap();
        assert!(destination.install(&output, staging).is_err());
        assert_eq!(fs::read(path).unwrap(), b"new file");
        assert_eq!(
            fs::read(dir.path().join("approved.mp4")).unwrap(),
            b"approved"
        );
    }

    #[test]
    fn confirmed_overwrite_publishes_the_staged_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.mp4");
        fs::write(&path, b"approved").unwrap();
        let destination = Destination::confirmed(&path, Some(Destination::inspect(&path))).unwrap();
        let staging = tempfile::tempdir_in(dir.path()).unwrap();
        let output = staging.path().join("ready.mp4");
        fs::write(&output, b"staged").unwrap();
        destination.install(&output, staging).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"staged");
    }

    #[test]
    fn cancelling_before_install_preserves_the_overwrite_target_and_allows_retry() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("saved.mp4");
        let source = dir.path().join("source.mp4");
        fs::write(&target, b"approved").unwrap();
        fs::write(&source, b"original").unwrap();
        let destination =
            Destination::confirmed(&target, Some(Destination::inspect(&target))).unwrap();
        let stage = || {
            let temp = tempfile::tempdir_in(dir.path()).unwrap();
            let output = temp.path().join("ready.mp4");
            fs::write(&output, b"staged").unwrap();
            (temp, output)
        };
        let operations = Operations::default();
        let (staging, _) = stage();
        let staging_path = staging.path().to_owned();
        let result = operations.run("cancelled".into(), |operation| {
            assert_eq!(operations.cancel("cancelled"), CancelStatus::Cancelling);
            let finalizing = operation.begin_finalizing();
            crate::close_staging(staging)?;
            finalizing
        });
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert!(!staging_path.exists());
        assert_eq!(fs::read(&target).unwrap(), b"approved");
        assert_eq!(fs::read(&source).unwrap(), b"original");

        let (staging, output) = stage();
        let staging_path = staging.path().to_owned();
        operations
            .run("retry".into(), |operation| {
                operation.begin_finalizing()?;
                assert_eq!(operations.cancel("retry"), CancelStatus::Finalizing);
                assert_eq!(operations.cancel("cancelled"), CancelStatus::Finished);
                destination.install(&output, staging)
            })
            .unwrap();
        assert!(!staging_path.exists());
        assert_eq!(fs::read(target).unwrap(), b"staged");
        assert_eq!(fs::read(source).unwrap(), b"original");
    }

    #[test]
    fn reports_a_staging_cleanup_error_even_after_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir_in(dir.path()).unwrap();
        let staging_path = staging.path().to_owned();
        fs::remove_dir(&staging_path).unwrap();
        fs::write(&staging_path, b"replacement").unwrap();

        let operations = Operations::default();
        let result = operations.run("cancelled".into(), |_| {
            assert_eq!(operations.cancel("cancelled"), CancelStatus::Cancelling);
            crate::close_staging(staging)
        });
        let error = result.unwrap_err();
        assert!(error.contains("一時フォルダを削除できませんでした"));
        assert!(error.contains(staging_path.to_str().unwrap()));
    }

    #[test]
    fn exclusive_move_preserves_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        let to = dir.path().join("to");
        fs::write(&from, b"one").unwrap();
        fs::write(&to, b"two").unwrap();
        assert!(move_exclusive(&from, &to).is_err());
        assert_eq!(fs::read(&to).unwrap(), b"two");
        assert_eq!(fs::read(&from).unwrap(), b"one");
    }
}
