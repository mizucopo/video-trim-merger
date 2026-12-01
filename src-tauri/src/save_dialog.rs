#[cfg(not(windows))]
use std::path::PathBuf;

#[cfg(not(windows))]
use tauri::WebviewWindow;

use crate::destination::Destination;

const SAVE_PROMPT: &str = "名前を付けて保存";

#[cfg(windows)]
mod win32;
#[cfg(windows)]
pub(crate) use win32::select_export_path;

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn select_export_path(
    window: &WebviewWindow,
    directory: PathBuf,
    name: String,
) -> Result<Option<Destination>, String> {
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
        .map(|path| {
            let path = path.into_path().map_err(|error| error.to_string())?;
            Destination::confirmed(&path, None)
        })
        .transpose()
}

#[cfg(target_os = "macos")]
pub(crate) fn select_export_path(
    window: &WebviewWindow,
    directory: PathBuf,
    name: String,
) -> Result<Option<Destination>, String> {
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
    complete: impl Fn(Result<Option<Destination>, String>) + 'static,
) -> Result<(), String> {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::runtime::ProtocolObject;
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
    let delegate = macos::SaveDelegate::new(main_thread);
    // AppKit holds a weak delegate reference. The completion handler owns it.
    unsafe { panel.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };

    let completed_panel = panel.clone();
    let handler = RcBlock::new(move |response| {
        // Hide the sheet before the caller can show the encoding confirmation.
        completed_panel.orderOut(None);
        let result = if response == NSModalResponseOK {
            completed_panel
                .URL()
                .and_then(|url| url.to_file_path())
                .ok_or_else(|| "保存先を確認できません。".to_string())
                .and_then(|path| Destination::confirmed(&path, delegate.take_destination()))
                .map(Some)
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

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::path::Path;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
    use objc2_app_kit::{NSOpenSavePanelDelegate, NSSavePanel};
    use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

    use super::Destination;

    define_class!(
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        // Objective-C ivars require pointer alignment. Destination contains a 128-bit file ID.
        #[ivars = Box<RefCell<Option<Result<Destination, String>>>>]
        pub(super) struct SaveDelegate;

        unsafe impl NSObjectProtocol for SaveDelegate {}

        unsafe impl NSOpenSavePanelDelegate for SaveDelegate {
            #[unsafe(method_id(panel:userEnteredFilename:confirmed:))]
            fn entered_filename(
                &self,
                sender: &AnyObject,
                filename: &NSString,
                confirmed: bool,
            ) -> Option<Retained<NSString>> {
                if confirmed {
                    // AppKit calls this before checking for replacement and adding .mp4.
                    self.ivars().replace(Some(destination(sender, filename)));
                }
                Some(filename.retain())
            }
        }
    );

    impl SaveDelegate {
        pub(super) fn new(main_thread: MainThreadMarker) -> Retained<Self> {
            let delegate = Self::alloc(main_thread).set_ivars(Box::default());
            // NSObject has no additional initialization requirements.
            unsafe { msg_send![super(delegate), init] }
        }

        pub(super) fn take_destination(&self) -> Option<Result<Destination, String>> {
            self.ivars().take()
        }
    }

    fn destination(sender: &AnyObject, filename: &NSString) -> Result<Destination, String> {
        let path = sender
            .downcast_ref::<NSSavePanel>()
            .and_then(|panel| panel.directoryURL())
            .and_then(|directory| {
                directory.URLByAppendingPathComponent_isDirectory(filename, false)
            })
            .ok_or("保存先を確認できません。保存先を選び直してください。")?;
        let filename = filename.to_string();
        let url = if Path::new(&filename)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("mp4"))
        {
            Some(path)
        } else {
            path.URLByAppendingPathExtension(&NSString::from_str("mp4"))
        };
        let path = url
            .and_then(|url| url.to_file_path())
            .ok_or("保存先を確認できません。保存先を選び直してください。")?;
        Destination::inspect(&path)
    }

    #[cfg(test)]
    #[test]
    fn registers_the_save_delegate_with_the_objective_c_runtime() {
        use objc2::ClassType;

        // Registration panics if the delegate's ivars exceed the supported alignment.
        let _ = SaveDelegate::class();
    }
}
