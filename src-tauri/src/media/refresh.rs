use super::*;

// A volume or home folder can contain the destination of the move we just
// confirmed. Do not import the originals again under their new trash paths.
pub(super) fn system_trash(path: &Path) -> bool {
    match path.file_name().and_then(|name| name.to_str()) {
        Some(".Trashes") => path.parent().and_then(Path::parent) == Some(Path::new("/Volumes")),
        Some(".Trash") => std::env::home_dir().is_some_and(|home| path.parent() == Some(&home)),
        _ => false,
    }
}

// Only unchanged entries can reuse probe data, edits and cached images. A path
// alone cannot distinguish an overwrite, and a file key alone aliases hard links.
fn unchanged(old: &Clip) -> bool {
    old.identity.verify(&old.path).is_ok()
        && old.path.parent().is_some_and(|parent| {
            directory_identity(parent).is_ok_and(|key| key == old.folder_identity)
        })
}

pub(super) fn cached_video(clip: &Clip) -> (Clip, Option<NaiveDateTime>) {
    let time = capture_date(&clip.probe, clip.video()).map(|date| date.order);
    (clip.clone(), time)
}

pub(super) fn read_video(
    root: &Path,
    path: &Path,
    old: Option<&Clip>,
    operation: Option<&Operation>,
) -> Result<(Clip, Option<NaiveDateTime>), String> {
    if let Some(clip) = old.filter(|clip| unchanged(clip)) {
        return Ok(cached_video(clip));
    }
    clip_with_operation(root, path.to_owned(), 0, operation)
}

fn recheck_drop(old: &Clip, operation: &Operation) -> Result<Option<Clip>, String> {
    let parent = old.path.parent().ok_or("元動画のフォルダがありません。")?;
    // A disconnected volume is not proof that its files were deleted.
    if crate::directory(parent)? != parent {
        return Err("元動画のフォルダの場所が変わりました。".into());
    }
    match fs::symlink_metadata(&old.path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
        Ok(metadata) if !metadata.is_file() => return Ok(None),
        Ok(_) => {}
    }
    let (mut video, _) = read_video(parent, &old.path, Some(old), Some(operation))?;
    video.relative_path.clone_from(&old.relative_path);
    Ok(Some(video))
}

pub(super) fn covered(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
        && path
            .ancestors()
            .skip(1)
            .take_while(|parent| *parent != root)
            .all(|parent| search_subfolder(parent, true))
}

pub(crate) fn refresh_clips(
    root: Option<&Path>,
    existing: &[Clip],
    next_id: &mut usize,
    operation: &Operation,
) -> Result<(Vec<Clip>, Vec<String>), String> {
    // Re-dropping a replacement can leave two versions of the same path in
    // the old list. Keep the matching entry, or the latest if both changed.
    let mut previous: HashMap<&Path, &Clip> = HashMap::new();
    for clip in existing {
        let path = clip.path.as_path();
        if !previous.get(path).is_some_and(|old| unchanged(old)) {
            previous.insert(path, clip);
        }
    }
    let (mut clips, mut warnings) = match root {
        Some(root) => read_folder(root, Some(operation), Some(&previous))?,
        None => (Vec::new(), Vec::new()),
    };

    // The recursive scan also covers in-folder drops, even if an entire
    // subfolder disappeared. Outside that scope only check the dropped files.
    let mut labels = clips
        .iter()
        .map(|clip| clip.relative_path.clone())
        .collect();
    for old in existing {
        if root.is_some_and(|root| covered(root, &old.path))
            || previous[old.path.as_path()].id != old.id
        {
            continue;
        }
        operation.check_cancelled()?;
        let mut video = match recheck_drop(old, operation) {
            Ok(Some(video)) => video,
            Ok(None) => continue,
            Err(error) => {
                operation.check_cancelled()?;
                warnings.push(format!("{}: {error}", old.relative_path));
                old.clone()
            }
        };
        unique_label(&mut video, &mut labels);
        clips.push(video);
    }

    for clip in &mut clips {
        if let Some(old) = previous.get(clip.path.as_path())
            && old.identity == clip.identity
            && old.folder_identity == clip.folder_identity
        {
            clip.id = old.id;
        } else {
            clip.id = *next_id;
            *next_id += 1;
        }
    }
    Ok((clips, warnings))
}
