use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tauri::WebviewWindow;
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FDE_OVERWRITE_RESPONSE, FDE_SHAREVIOLATION_RESPONSE, FDEOR_DEFAULT, FDESVR_DEFAULT,
    FOS_FORCEFILESYSTEM, FOS_NOTESTFILECREATE, FOS_OVERWRITEPROMPT, FileSaveDialog, IFileDialog,
    IFileDialogEvents, IFileDialogEvents_Impl, IFileSaveDialog, IShellItem,
    SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, HSTRING, Ref, Result, implement, w};

use super::{Destination, SAVE_PROMPT};
use crate::destination::RESELECT_DESTINATION;

pub(crate) fn select_export_path(
    window: &WebviewWindow,
    directory: PathBuf,
    name: String,
) -> std::result::Result<Option<Destination>, String> {
    let parent = window.hwnd().map_err(|error| error.to_string())?;
    let directory = directory.to_str().ok_or("保存先を確認できません。")?;
    // Shell paths use drive or UNC notation even when Rust canonicalizes them verbatim.
    let directory = if let Some(server) = directory.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{server}")
    } else {
        directory
            .strip_prefix(r"\\?\")
            .unwrap_or(directory)
            .to_owned()
    };
    let parent = HWND(parent.0);
    show(parent, &HSTRING::from(directory), &HSTRING::from(name))
        .map_err(|error| error.to_string())?
        .transpose()
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // This guard lives on the thread that successfully initialized COM.
        unsafe { CoUninitialize() };
    }
}

fn show(
    parent: HWND,
    directory: &HSTRING,
    name: &HSTRING,
) -> Result<Option<std::result::Result<Destination, String>>> {
    // The caller is a blocking worker. All COM calls and callbacks use its STA.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
    }
    let _apartment = Apartment;
    let state = Arc::new(Mutex::new(Selection::default()));
    let events: IFileDialogEvents = SaveEvents(Arc::clone(&state)).into();
    let path = unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_NOTESTFILECREATE,
        )?;
        dialog.SetTitle(&HSTRING::from(SAVE_PROMPT))?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("MP4"),
            pszSpec: w!("*.mp4"),
        }])?;
        dialog.SetDefaultExtension(w!("mp4"))?;
        dialog.SetFileName(name)?;
        let folder: IShellItem = SHCreateItemFromParsingName(directory, None)?;
        dialog.SetFolder(&folder)?;
        let cookie = dialog.Advise(&events)?;
        let shown = dialog.Show(Some(parent));
        dialog.Unadvise(cookie)?;
        if shown
            .as_ref()
            .is_err_and(|error| error.code() == HRESULT::from(ERROR_CANCELLED))
        {
            return Ok(None);
        }
        shown?;
        item_path(&dialog.GetResult()?)?
    };
    let result = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .accepted
        .take()
        .ok_or_else(|| RESELECT_DESTINATION.to_string())
        .and_then(|accepted| Destination::confirmed(&path, Some(accepted)));
    Ok(Some(result))
}

fn item_path(item: &IShellItem) -> Result<PathBuf> {
    // GetDisplayName returns a CoTaskMemAlloc string. Keep the original UTF-16 path.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.0.cast()));
        Ok(path)
    }
}

#[derive(Default)]
struct Selection {
    before_prompt: Option<(PathBuf, std::result::Result<Destination, String>)>,
    accepted: Option<std::result::Result<Destination, String>>,
}

#[implement(IFileDialogEvents)]
struct SaveEvents(Arc<Mutex<Selection>>);

impl IFileDialogEvents_Impl for SaveEvents_Impl {
    fn OnFileOk(&self, dialog: Ref<IFileDialog>) -> Result<()> {
        // This event runs when the dialog is about to return its successful result.
        let dialog = dialog.ok()?;
        let path = item_path(&unsafe { dialog.GetResult()? })?;
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let before = state
            .before_prompt
            .take()
            .filter(|(observed, _)| *observed == path)
            .map(|(_, destination)| destination);
        state.accepted = Some(Destination::confirmed(&path, before));
        Ok(())
    }

    fn OnOverwrite(
        &self,
        _: Ref<IFileDialog>,
        item: Ref<IShellItem>,
    ) -> Result<FDE_OVERWRITE_RESPONSE> {
        let before = item.ok().and_then(item_path).ok().map(|path| {
            let destination = Destination::inspect_existing(&path);
            (path, destination)
        });
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_prompt = before;
        // Leave the confirmation and the user's response entirely to Windows.
        Ok(FDEOR_DEFAULT)
    }

    fn OnFolderChanging(&self, _: Ref<IFileDialog>, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }

    fn OnFolderChange(&self, _: Ref<IFileDialog>) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_prompt = None;
        Ok(())
    }

    fn OnSelectionChange(&self, _: Ref<IFileDialog>) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_prompt = None;
        Ok(())
    }

    fn OnTypeChange(&self, _: Ref<IFileDialog>) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_prompt = None;
        Ok(())
    }

    fn OnShareViolation(
        &self,
        _: Ref<IFileDialog>,
        _: Ref<IShellItem>,
    ) -> Result<FDE_SHAREVIOLATION_RESPONSE> {
        Ok(FDESVR_DEFAULT)
    }
}
