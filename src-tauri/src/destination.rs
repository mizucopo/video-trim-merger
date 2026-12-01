use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::edit::Plan;
use crate::media::{self, Clip, FileIdentity, FileKey, directory_identity};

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

pub(crate) struct Destination {
    pub(crate) path: PathBuf,
    folder_identity: FileKey,
    existing: Option<FileIdentity>,
}

impl Destination {
    pub(crate) fn new(
        folder: &Path,
        name: &str,
        source: &[Clip],
        plan: &Plan,
    ) -> Result<Self, String> {
        let filename = Path::new(name);
        if !filename.file_name().is_some_and(|part| part == name)
            || !filename
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
            || name.chars().any(|char| char.is_control() || char == ':')
        {
            return Err("拡張子が .mp4 のファイル名を入力してください。".into());
        }
        let folder = directory(folder)?;
        let folder_identity = directory_identity(&folder)?;
        let path = folder.join(filename);
        let existing = identity_at(&path)?;
        if let Some(identity) = &existing {
            if plan
                .edits
                .iter()
                .any(|edit| edit.clip.identity.same_file(identity))
            {
                return Err("結合に使う元動画と同じ保存先は選べません。".into());
            }
            // A hard-linked alias of a source is never an overwrite target.
            if source.iter().any(|clip| clip.identity.same_file(identity))
                && !source.iter().any(|clip| clip.path == path)
            {
                return Err("元動画と同じファイルを指す保存先は選べません。".into());
            }
            let previous_output = media::probe(&path)
                .ok()
                .and_then(|probe| edit_record(&probe.format))
                .is_some();
            if !previous_output {
                return Err(
                    "本アプリの書き出し結果と確認できない既存ファイルは上書きできません。".into(),
                );
            }
            identity.verify(&path).map_err(|error| error.to_string())?;
        }
        Ok(Self {
            path,
            folder_identity,
            existing,
        })
    }

    pub(crate) fn overwrites(&self) -> bool {
        self.existing.is_some()
    }

    pub(crate) fn parent(&self) -> &Path {
        self.path.parent().expect("destination has a directory")
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        if directory_identity(self.parent())? != self.folder_identity {
            return Err("保存先のフォルダが変更されました。".into());
        }
        if identity_at(&self.path)? != self.existing {
            return Err("保存先のファイルが変更されました。保存先を選び直してください。".into());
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
            return move_exclusive(staged, &self.path)
                .map_err(|error| format!("書き出しを配置できません: {error}"));
        };

        let backup = staging.path().join("previous.mp4");
        fs::rename(&self.path, &backup)
            .map_err(|error| format!("確認済み出力を待避できません: {error}"))?;
        let result = (|| {
            let moved = FileIdentity::read(&backup).map_err(|error| error.to_string())?;
            if !approved.same_contents(&moved) {
                return Err("上書き確認後に保存先が変更されました。".into());
            }
            if directory_identity(self.parent())? != self.folder_identity {
                return Err("保存先のフォルダが変更されました。".into());
            }
            move_exclusive(staged, &self.path)
                .map_err(|error| format!("書き出しを配置できません: {error}"))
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
        Err(error) => Err(format!("保存先を確認できません: {error}")),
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
    fn a_destination_created_before_publish_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.mp4");
        let staging = tempfile::tempdir_in(dir.path()).unwrap();
        let output = staging.path().join("ready.mp4");
        fs::write(&output, b"staged").unwrap();
        let destination = Destination {
            path: path.clone(),
            folder_identity: directory_identity(dir.path()).unwrap(),
            existing: None,
        };
        fs::write(&path, b"competitor").unwrap();
        assert!(destination.install(&output, staging).is_err());
        assert_eq!(fs::read(path).unwrap(), b"competitor");
    }

    #[test]
    fn confirmed_overwrite_requires_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.mp4");
        fs::write(&path, b"approved").unwrap();
        let destination = Destination {
            path: path.clone(),
            folder_identity: directory_identity(dir.path()).unwrap(),
            existing: Some(FileIdentity::read(&path).unwrap()),
        };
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
        let destination = Destination {
            path: path.clone(),
            folder_identity: directory_identity(dir.path()).unwrap(),
            existing: Some(FileIdentity::read(&path).unwrap()),
        };
        let staging = tempfile::tempdir_in(dir.path()).unwrap();
        let output = staging.path().join("ready.mp4");
        fs::write(&output, b"staged").unwrap();
        destination.install(&output, staging).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"staged");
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
