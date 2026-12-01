use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tempfile::TempDir;

use crate::destination::Destination;
use crate::edit::Plan;
use crate::media::{Clip, FileIdentity, FileKey, directory_identity};

pub(crate) struct SavedExport {
    pub(crate) path: PathBuf,
    identity: FileIdentity,
    sources: Vec<Original>,
}

struct Original {
    id: usize,
    path: PathBuf,
    name: String,
    identity: FileIdentity,
    folder_identity: FileKey,
}

impl From<&Clip> for Original {
    fn from(clip: &Clip) -> Self {
        Self {
            id: clip.id,
            path: clip.path.clone(),
            name: clip.relative_path.clone(),
            identity: clip.identity.clone(),
            folder_identity: clip.folder_identity,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TrashResult {
    pub(crate) moved_ids: Vec<usize>,
    pub(crate) failures: Vec<TrashFailure>,
    #[serde(skip)]
    moved_files: HashSet<FileKey>,
}

#[derive(Serialize)]
pub(crate) struct TrashFailure {
    name: String,
    reason: String,
}

impl TrashResult {
    pub(crate) fn refresh_identity(&self, path: &Path, identity: &mut FileIdentity) {
        if self.moved_files.contains(&identity.file_key())
            && let Ok(current) = FileIdentity::read(path)
            && identity.same_contents(&current)
        {
            *identity = current;
        }
    }
}

impl SavedExport {
    pub(crate) fn install(
        destination: Destination,
        verified: &Path,
        staging: TempDir,
        plan: &Plan,
    ) -> Result<Self, String> {
        let identity = FileIdentity::read(verified).map_err(|error| error.to_string())?;
        destination.install(verified, staging)?;
        let saved = FileIdentity::read(&destination.path)
            .map_err(|error| format!("保存した動画を確認できません: {error}"))?;
        if !identity.same_contents(&saved) {
            return Err("保存した動画が変更または置換されています。".into());
        }
        Ok(Self {
            path: destination.path,
            identity: saved,
            sources: plan
                .adopted_edits()
                .map(|edit| Original::from(&edit.clip))
                .collect(),
        })
    }

    pub(crate) fn source_names(&self) -> Vec<String> {
        self.sources.iter().map(|clip| clip.name.clone()).collect()
    }

    fn verify_output(&self) -> Result<(), String> {
        self.identity
            .verify(&self.path)
            .map_err(|error| format!("保存した動画を確認できません: {error}"))
    }

    pub(crate) fn open(&self) -> Result<(), String> {
        self.verify_output()?;
        open_default(&self.path)
    }

    pub(crate) fn trash_sources(&mut self) -> TrashResult {
        self.move_sources(move_to_trash)
    }

    fn move_sources(&mut self, move_file: impl Fn(&Path) -> Result<(), String>) -> TrashResult {
        let mut result = TrashResult {
            moved_ids: Vec::new(),
            failures: Vec::new(),
            moved_files: HashSet::new(),
        };
        for clip in std::mem::take(&mut self.sources) {
            let moved = (|| {
                self.verify_output()?;
                if clip.path == self.path || clip.identity.same_file(&self.identity) {
                    return Err("保存した動画と同じファイルです。".into());
                }
                let parent = clip.path.parent().ok_or("元動画のフォルダがありません。")?;
                if fs::canonicalize(parent).map_err(|error| error.to_string())? != parent
                    || directory_identity(parent)? != clip.folder_identity
                {
                    return Err("元動画の場所が変更されています。".into());
                }
                let current = FileIdentity::read(&clip.path).map_err(|error| error.to_string())?;
                // Trashing another hard link can change ctime for this inode.
                if current != clip.identity
                    && !(result.moved_files.contains(&clip.identity.file_key())
                        && clip.identity.same_contents(&current))
                {
                    return Err("ファイルが変更または置換されています。".into());
                }
                move_file(&clip.path)
            })();
            match moved {
                Ok(()) => {
                    result.moved_files.insert(clip.identity.file_key());
                    result.moved_ids.push(clip.id);
                }
                Err(reason) => result.failures.push(TrashFailure {
                    name: clip.name,
                    reason,
                }),
            }
        }
        result
    }
}

#[cfg(target_os = "macos")]
fn open_default(path: &Path) -> Result<(), String> {
    let output = std::process::Command::new("/usr/bin/open")
        .arg(path)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    if reason.trim().is_empty() {
        Err(output.status.to_string())
    } else {
        Err(reason.trim().to_owned())
    }
}

#[cfg(target_os = "macos")]
fn move_to_trash(path: &Path) -> Result<(), String> {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    let path = path.to_str().ok_or("元動画の場所を読み取れません。")?;
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), false);
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| error.localizedDescription().to_string())
    })
}

#[cfg(not(target_os = "macos"))]
fn open_default(_path: &Path) -> Result<(), String> {
    Err("この環境では既定のプレイヤーを開けません。".into())
}

#[cfg(not(target_os = "macos"))]
fn move_to_trash(_path: &Path) -> Result<(), String> {
    Err("この環境ではゴミ箱へ移せません。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_export(dir: &Path) -> SavedExport {
        let dir = dir.canonicalize().unwrap();
        let path = dir.join("merged.mp4");
        fs::write(&path, b"output").unwrap();
        let identity = FileIdentity::read(&path).unwrap();
        let sources = ["first.mp4", "second.mp4", "third.mp4"]
            .into_iter()
            .enumerate()
            .map(|(id, name)| {
                let path = dir.join(name);
                fs::write(&path, name).unwrap();
                Original {
                    id,
                    identity: FileIdentity::read(&path).unwrap(),
                    folder_identity: directory_identity(&dir).unwrap(),
                    name: name.into(),
                    path,
                }
            })
            .collect();
        SavedExport {
            path,
            identity,
            sources,
        }
    }

    #[test]
    fn moves_only_unchanged_originals_and_reports_each_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = saved_export(dir.path());
        let other = dir.path().join("unselected.mp4");
        let moved = dir.path().join("trashed.mp4");
        fs::write(&other, b"unselected").unwrap();
        let replaced = &saved.sources[1].path;
        fs::rename(replaced, dir.path().join("original-second.mp4")).unwrap();
        fs::hard_link(&saved.path, replaced).unwrap();
        // Record the output after adding the new link so the replaced source is checked too.
        saved.identity = FileIdentity::read(&saved.path).unwrap();
        let outcome = saved.move_sources(|path| {
            if path.ends_with("third.mp4") {
                return Err("ゴミ箱を使用できません。".into());
            }
            fs::rename(path, &moved).map_err(|error| error.to_string())
        });
        assert_eq!(outcome.moved_ids, [0]);
        assert_eq!(outcome.failures.len(), 2);
        assert_eq!(outcome.failures[0].name, "second.mp4");
        assert!(outcome.failures[0].reason.contains("変更または置換"));
        assert_eq!(outcome.failures[1].name, "third.mp4");
        assert_eq!(outcome.failures[1].reason, "ゴミ箱を使用できません。");
        assert_eq!(fs::read(moved).unwrap(), b"first.mp4");
        assert_eq!(fs::read(dir.path().join("second.mp4")).unwrap(), b"output");
        assert_eq!(
            fs::read(dir.path().join("third.mp4")).unwrap(),
            b"third.mp4"
        );
        assert_eq!(fs::read(other).unwrap(), b"unselected");
        assert_eq!(fs::read(&saved.path).unwrap(), b"output");
        let repeated = saved.move_sources(|_| panic!("The same confirmation was already used"));
        assert!(repeated.moved_ids.is_empty() && repeated.failures.is_empty());
    }

    #[test]
    fn changed_output_blocks_player_launch_and_all_source_moves() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = saved_export(dir.path());
        fs::write(&saved.path, b"modified output").unwrap();
        assert!(saved.open().unwrap_err().contains("変更または置換"));
        let outcome = saved.move_sources(|_| panic!("Source move attempted with a changed output"));
        assert!(outcome.moved_ids.is_empty());
        assert_eq!(outcome.failures.len(), 3);
        for failure in outcome.failures {
            assert!(failure.reason.contains("保存した動画"));
            assert!(dir.path().join(failure.name).is_file());
        }
    }

    #[test]
    fn moves_selected_hard_links_and_keeps_other_links_usable() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = saved_export(dir.path());
        let root = dir.path().canonicalize().unwrap();
        let first = saved.sources[0].path.clone();
        let selected_alias = root.join("selected-alias.mp4");
        let unselected_alias = root.join("unselected-alias.mp4");
        fs::hard_link(&first, &selected_alias).unwrap();
        fs::hard_link(&first, &unselected_alias).unwrap();
        let mut unchanged = FileIdentity::read(&first).unwrap();
        saved.sources.truncate(1);
        saved.sources[0].identity = unchanged.clone();
        saved.sources.push(Original {
            id: 1,
            name: "selected-alias.mp4".into(),
            identity: unchanged.clone(),
            path: selected_alias.clone(),
            folder_identity: directory_identity(&root).unwrap(),
        });
        let result = saved.move_sources(|path| {
            fs::rename(path, path.with_extension("trashed")).map_err(|error| error.to_string())
        });
        assert_eq!(result.moved_ids, [0, 1]);
        assert!(result.failures.is_empty());
        assert!(!first.exists() && !selected_alias.exists());
        result.refresh_identity(&unselected_alias, &mut unchanged);
        assert!(unchanged.verify(&unselected_alias).is_ok());
        assert_eq!(fs::read(unselected_alias).unwrap(), b"first.mp4");
        assert_eq!(fs::read(&saved.path).unwrap(), b"output");
    }

    #[test]
    fn does_not_follow_a_replaced_source_folder_to_an_unselected_alias() {
        check_replaced_folder(|unselected, selected| fs::rename(unselected, selected).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_a_replaced_source_folder_through_a_symlink() {
        check_replaced_folder(|unselected, selected| {
            std::os::unix::fs::symlink(unselected, selected).unwrap();
        });
    }

    fn check_replaced_folder(replace: impl FnOnce(&Path, &Path)) {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = saved_export(dir.path());
        let root = dir.path().canonicalize().unwrap();
        let selected = root.join("selected");
        let unselected = root.join("unselected");
        fs::create_dir(&selected).unwrap();
        fs::create_dir(&unselected).unwrap();
        let source = selected.join("same.mp4");
        let alias = unselected.join("same.mp4");
        fs::write(&source, b"original").unwrap();
        fs::hard_link(&source, &alias).unwrap();
        let identity = FileIdentity::read(&source).unwrap();
        saved.sources = vec![Original {
            id: 0,
            name: "selected/same.mp4".into(),
            path: source,
            identity,
            folder_identity: directory_identity(&selected).unwrap(),
        }];
        fs::rename(&selected, root.join("moved")).unwrap();
        replace(&unselected, &selected);
        let result = saved.move_sources(|_| panic!("An unselected path was sent to Trash"));
        assert_eq!(result.failures.len(), 1);
        assert!(result.failures[0].reason.contains("場所が変更"));
        assert_eq!(fs::read(selected.join("same.mp4")).unwrap(), b"original");
    }
}
