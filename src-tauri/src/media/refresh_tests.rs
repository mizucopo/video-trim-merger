use super::tests::make_test_video;
use super::*;
use crate::AppState;
use crate::operation::{CANCELLED, CancelStatus};

#[cfg(target_os = "macos")]
#[test]
fn an_automatic_scan_can_recognize_the_trash_inside_a_selected_volume_or_home() {
    let volume = Path::new("/Volumes/Camera");
    assert!(!refresh::covered(
        volume,
        &volume.join(".Trashes/501/old.mp4")
    ));
    assert!(refresh::covered(volume, &volume.join("Movies/old.mp4")));
    assert!(refresh::system_trash(Path::new("/Volumes/Camera/.Trashes")));
    assert!(refresh::system_trash(
        &std::env::home_dir().unwrap().join(".Trash")
    ));
    assert!(!refresh::system_trash(Path::new(
        "/Volumes/Camera/Movies/.Trashes"
    )));
    assert!(!refresh::system_trash(Path::new("/Volumes/Camera/Movies")));
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn refresh_after_export_matches_files_across_reordering_and_keeps_external_drops() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("library");
    fs::create_dir(&root).unwrap();
    let changed = root.join("b.mp4");
    let kept = root.join("c.mp4");
    let removed = root.join("d.mp4");
    let outside = base.join("c.mp4");
    make_test_video(&kept, "160x90");
    for path in [&changed, &removed, &outside] {
        fs::copy(&kept, path).unwrap();
    }
    let mut state = AppState::default();
    state.load_folder(root.clone(), None).unwrap();
    state.add_dropped(vec![outside.clone()], |_| true).unwrap();
    let source = state.source.as_mut().unwrap();
    assert_eq!(source.clip(1).unwrap().path, kept);
    assert_eq!(source.clip(3).unwrap().path, outside);
    let next = source.next_id;
    source
        .previews
        .insert(0, source.cache.path().join("old.mp4"));
    source
        .thumbnails
        .insert((2, 0), source.cache.path().join("old.jpg"));

    fs::rename(&changed, base.join("original.mp4")).unwrap();
    make_test_video(&changed, "320x180");
    fs::remove_file(removed).unwrap();
    fs::create_dir(root.join("a")).unwrap();
    fs::copy(&kept, root.join("a/merged.mp4")).unwrap();
    fs::copy(&kept, root.join("._merged.mp4")).unwrap();
    fs::create_dir(root.join(".video-trim-stage")).unwrap();
    fs::copy(&kept, root.join(".video-trim-stage/temp.mp4")).unwrap();

    let operation = Operation::default();
    state.refresh_after_export(&operation).unwrap();
    assert_eq!(operation.cancel(), CancelStatus::Finished);
    let source = state.source.as_ref().unwrap();
    let [added, replacement, stable, dropped] = source.clips.as_slice() else {
        panic!("unexpected clips: {:?}", source.clips);
    };
    assert_eq!(added.relative_path, "a/merged.mp4");
    assert_eq!(replacement.path, changed);
    assert_eq!(replacement.width, 320);
    assert!(added.id >= next && replacement.id >= next && added.id != replacement.id);
    assert!(source.next_id > added.id.max(replacement.id));
    assert_eq!((stable.id, &stable.path), (1, &kept));
    assert_eq!((dropped.id, &dropped.path), (3, &outside));
    assert!(!source.previews.contains_key(&0));
    assert!(!source.thumbnails.contains_key(&(2, 0)));

    let replacement_id = replacement.id;
    fs::remove_file(outside).unwrap();
    state.refresh_after_export(&Operation::default()).unwrap();
    let source = state.source.unwrap();
    assert_eq!(source.clips.len(), 3);
    assert_eq!(source.clip(replacement_id).unwrap().path, changed);
    assert!(source.clip(3).is_err());
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn refresh_after_export_only_rechecks_dropped_paths_without_a_folder() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let changed = base.join("clip.mp4");
    let removed = base.join("other.mp4");
    make_test_video(&changed, "160x90");
    fs::copy(&changed, &removed).unwrap();
    let mut state = AppState::default();
    state
        .add_dropped(vec![changed.clone(), removed.clone()], |_| true)
        .unwrap();
    let output = base.join("merged.mp4");
    make_test_video(&output, "320x180");
    fs::copy(output, &changed).unwrap();
    fs::remove_file(removed).unwrap();

    state.refresh_after_export(&Operation::default()).unwrap();
    let source = state.source.as_ref().unwrap();
    assert!(source.root.is_none());
    assert_eq!(source.clips.len(), 1);
    let clip = &source.clips[0];
    assert_eq!(clip.path, changed);
    assert_eq!(clip.width, 320);
    assert!(clip.id >= 2);
    clip.verify().unwrap();
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn refresh_after_export_distinguishes_cancellation_and_failure_from_an_empty_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("library");
    fs::create_dir(&root).unwrap();
    let path = root.join("clip.mp4");
    make_test_video(&path, "160x90");
    let mut state = AppState::default();
    state.load_folder(root.clone(), None).unwrap();
    fs::remove_file(&path).unwrap();
    let operation = Operation::default();
    operation.cancel();
    assert!(matches!(state.refresh_after_export(&operation), Err(error) if error == CANCELLED));
    assert_eq!(state.source.as_ref().unwrap().clip(0).unwrap().path, path);

    let offline = root.with_file_name("offline");
    fs::rename(&root, &offline).unwrap();
    assert!(state.refresh_after_export(&Operation::default()).is_err());
    assert_eq!(state.source.as_ref().unwrap().clip(0).unwrap().path, path);
    fs::rename(offline, &root).unwrap();
    state.refresh_after_export(&Operation::default()).unwrap();
    let source = state.source.unwrap();
    assert!(source.clips.is_empty());
    assert_eq!(source.root, Some(root));
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn refresh_after_export_keeps_unverified_entries_but_applies_confirmed_changes() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("library");
    let other = base.join("external");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&other).unwrap();
    let broken = root.join("broken.mp4");
    let output = root.join("output.mp4");
    let missing = root.join("removed.mp4");
    let dropped = other.join("clip.mp4");
    make_test_video(&broken, "160x90");
    fs::copy(&broken, &missing).unwrap();
    fs::copy(&broken, &dropped).unwrap();
    let mut state = AppState::default();
    state.load_folder(root, None).unwrap();
    state.add_dropped(vec![dropped.clone()], |_| true).unwrap();
    fs::rename(&missing, &output).unwrap();
    fs::write(&broken, b"unreadable video").unwrap();
    let offline = base.join("offline");
    fs::rename(&other, &offline).unwrap();

    let update = state.refresh_after_export(&Operation::default()).unwrap();
    assert_eq!(update.warnings.len(), 2);
    let source = state.source.as_ref().unwrap();
    assert!(source.clip(0).unwrap().verify().is_err());
    assert!(source.clip(1).is_err());
    assert_eq!(source.clip(2).unwrap().path, dropped);
    assert_eq!(source.clip(3).unwrap().path, output);

    fs::rename(offline, other).unwrap();
    fs::copy(output, &broken).unwrap();
    let update = state.refresh_after_export(&Operation::default()).unwrap();
    assert!(update.warnings.is_empty());
    let source = state.source.unwrap();
    assert!(source.clip(0).is_err());
    assert_eq!(source.clip(4).unwrap().path, broken);
    assert_eq!(source.clip(2).unwrap().path, dropped);
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn refresh_after_export_checks_in_folder_drops_once_and_observes_removed_subfolders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut state = AppState::default();
    state.load_folder(root.clone(), None).unwrap();
    let camera = root.join("camera");
    fs::create_dir(&camera).unwrap();
    let added = camera.join("added.mp4");
    make_test_video(&added, "160x90");
    state.add_dropped(vec![added.clone()], |_| true).unwrap();
    let update = state.refresh_after_export(&Operation::default()).unwrap();
    assert_eq!(update.clips.len(), 1);
    assert_eq!(update.clips[0].id, 0);

    fs::remove_file(added).unwrap();
    fs::remove_dir(camera).unwrap();
    let update = state.refresh_after_export(&Operation::default()).unwrap();
    assert!(update.clips.is_empty());
    assert!(update.warnings.is_empty());
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn a_new_broken_video_does_not_hide_confirmed_removals_or_block_dropped_files() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("library");
    fs::create_dir(&root).unwrap();
    let removed = root.join("removed.mp4");
    let dropped = base.join("clip.mp4");
    make_test_video(&removed, "160x90");
    fs::copy(&removed, &dropped).unwrap();
    let mut state = AppState::default();
    state.load_folder(root.clone(), None).unwrap();
    state.add_dropped(vec![dropped.clone()], |_| true).unwrap();

    fs::remove_file(removed).unwrap();
    fs::remove_file(dropped).unwrap();
    fs::write(root.join("broken.mp4"), b"not a video").unwrap();
    assert!(state.refresh_folder(&Operation::default()).is_err());
    assert_eq!(state.source.as_ref().unwrap().clips.len(), 2);
    let update = state.refresh_after_export(&Operation::default()).unwrap();
    assert!(update.clips.is_empty());
    assert_eq!(update.warnings.len(), 1);
    assert!(update.warnings[0].contains("broken.mp4"));
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn a_redropped_replacement_only_appears_once_and_keeps_its_own_id() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("clip.mp4");
    let mut state = AppState::default();
    make_test_video(&path, "160x90");
    state.add_dropped(vec![path.clone()], |_| true).unwrap();
    fs::rename(&path, root.join("original.mp4")).unwrap();
    make_test_video(&path, "320x180");
    state.add_dropped(vec![path.clone()], |_| true).unwrap();

    let update = state.refresh_after_export(&Operation::default()).unwrap();
    assert_eq!(update.clips.len(), 1);
    assert_eq!(update.clips[0].id, 1);
    assert_eq!(update.clips[0].width, 320);
    assert!(state.source.as_ref().unwrap().clip(0).is_err());
}
