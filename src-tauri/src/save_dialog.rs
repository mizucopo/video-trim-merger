use std::path::PathBuf;

use tauri::WebviewWindow;

const SAVE_PROMPT: &str = "名前を付けて保存";

#[cfg(not(target_os = "macos"))]
pub(crate) fn select_export_path(
    window: &WebviewWindow,
    directory: PathBuf,
    name: String,
) -> Result<Option<PathBuf>, String> {
    use tauri_plugin_dialog::DialogExt;

    window
        .dialog()
        .file()
        .set_parent(window)
        .set_title(SAVE_PROMPT)
        .set_directory(directory)
        .set_file_name(name)
        .add_filter("MP4", &["mp4"])
        .blocking_save_file()
        .map(|path| path.into_path().map_err(|error| error.to_string()))
        .transpose()
}

#[cfg(target_os = "macos")]
pub(crate) fn select_export_path(
    window: &WebviewWindow,
    directory: PathBuf,
    name: String,
) -> Result<Option<PathBuf>, String> {
    use std::sync::mpsc;

    let (send, receive) = mpsc::channel();
    let parent = window.clone();
    window
        .run_on_main_thread(move || {
            let complete = send.clone();
            if let Err(error) = begin_save_sheet(&parent, directory, &name, move |result| {
                let _ = complete.send(result);
            }) {
                let _ = send.send(Err(error));
            }
        })
        .map_err(|error| error.to_string())?;
    // The command runs in a blocking worker while AppKit presents the sheet on the main thread.
    receive
        .recv()
        .map_err(|_| "保存ダイアログの結果を取得できません。".to_string())?
}

#[cfg(target_os = "macos")]
fn begin_save_sheet(
    window: &WebviewWindow,
    directory: PathBuf,
    name: &str,
    complete: impl Fn(Result<Option<PathBuf>, String>) + 'static,
) -> Result<(), String> {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseCancel, NSModalResponseOK, NSSavePanel, NSWindow};
    use objc2_foundation::{NSArray, NSString, NSURL};
    use objc2_uniform_type_identifiers::UTTypeMPEG4Movie;

    let main_thread = MainThreadMarker::new().ok_or("保存ダイアログを表示できません。")?;
    let parent = window.ns_window().map_err(|error| error.to_string())?;
    // Tauri provides the NSWindow pointer, which is used only on the main thread.
    let parent = unsafe { parent.cast::<NSWindow>().as_ref() }
        .ok_or("保存ダイアログの親ウインドウを取得できません。")?;
    let directory = NSURL::from_directory_path(directory).ok_or("保存先を確認できません。")?;
    let panel = NSSavePanel::savePanel(main_thread);
    panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypeMPEG4Movie }]));
    panel.setAllowsOtherFileTypes(false);
    panel.setMessage(Some(&NSString::from_str(SAVE_PROMPT)));
    panel.setDirectoryURL(Some(&directory));
    panel.setNameFieldStringValue(&NSString::from_str(name));
    panel.setExtensionHidden(false);

    let completed_panel = panel.clone();
    let handler = RcBlock::new(move |response| {
        // Hide the sheet before the caller can show the next confirmation.
        completed_panel.orderOut(None);
        let result = if response == NSModalResponseOK {
            completed_panel
                .URL()
                .and_then(|url| url.to_file_path())
                .map(Some)
                .ok_or_else(|| "保存先を確認できません。".to_string())
        } else if response == NSModalResponseCancel {
            Ok(None)
        } else {
            Err("保存ダイアログを表示できません。".into())
        };
        complete(result);
    });
    panel.beginSheetModalForWindow_completionHandler(parent, &handler);
    Ok(())
}
