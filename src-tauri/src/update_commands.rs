use std::{sync::Arc, time::Duration};

use tauri::{Manager, Resource, ResourceId, State, Webview};
use tauri_plugin_updater::Update;

use crate::update_policy::{UpdateGate, UpdateOffer};

#[cfg(target_os = "macos")]
#[path = "macos_app_update.rs"]
mod macos_app_update;

const UNAVAILABLE: &str = "このアップデートは利用できません。";
const INSTALL_FAILED: &str = "アップデートを適用できませんでした。";

fn pending(webview: &Webview, rid: ResourceId) -> Result<Arc<Update>, &'static str> {
    if webview.label() != "main" {
        return Err(UNAVAILABLE);
    }
    webview
        .resources_table()
        .get::<Update>(rid)
        .map_err(|_| UNAVAILABLE)
}

#[tauri::command]
pub async fn should_offer_update(
    webview: Webview,
    rid: ResourceId,
    legacy_skip: Option<String>,
) -> Result<bool, &'static str> {
    let update = pending(&webview, rid)?;
    Ok(UpdateOffer::new(
        webview.app_handle(),
        &update.version,
        legacy_skip.as_deref(),
    )
    .is_some())
}

#[tauri::command]
pub async fn skip_update(
    webview: Webview,
    rid: ResourceId,
    version: String,
) -> Result<(), &'static str> {
    let update = pending(&webview, rid)?;
    UpdateOffer::new(webview.app_handle(), &update.version, None)
        .ok_or(UNAVAILABLE)?
        .skip(&version)
}

struct Download {
    update: Update,
    bytes: Vec<u8>,
}

impl Resource for Download {}

// Downloads can overlap work. Keep the verified bytes with their original update
// while the dialog checks isBusy again and waits for explicit confirmation.
#[tauri::command]
pub async fn download_update(
    webview: Webview,
    gate: State<'_, UpdateGate>,
    rid: ResourceId,
) -> Result<ResourceId, &'static str> {
    let mut update = (*pending(&webview, rid)?).clone();
    let _downloading = gate.begin_work()?;
    update.timeout = Some(Duration::from_secs(120));
    let bytes = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|_| INSTALL_FAILED)?;
    Ok(webview.resources_table().add(Download { update, bytes }))
}

#[tauri::command]
pub async fn install_update(
    webview: Webview,
    gate: State<'_, UpdateGate>,
    rid: ResourceId,
) -> Result<(), &'static str> {
    if webview.label() != "main" {
        return Err(UNAVAILABLE);
    }
    let download = webview
        .resources_table()
        .get::<Download>(rid)
        .map_err(|_| UNAVAILABLE)?;
    let app = webview.app_handle().clone();
    let guard = gate.begin_update()?;
    tauri::async_runtime::spawn_blocking(move || {
        // Keep the guard with the actual installation, even if the IPC future is dropped.
        let _guard = guard;
        #[cfg(target_os = "linux")]
        {
            crate::appimage::install(&app, download.update.raw_json.clone(), &download.bytes)
                .map_err(|_| INSTALL_FAILED)?;
            app.restart()
        }
        #[cfg(target_os = "macos")]
        {
            let bundle = macos_app_update::install(&app, &download.update, &download.bytes)
                .map_err(|_| "更新を完了できませんでした。アプリを終了し、管理者に公式リリースの macOS 用 ZIP からの手動更新を依頼してください。")?;
            macos_app_update::schedule_relaunch(&bundle)
                .map_err(|_| "更新済みです。アプリを終了して手動で開いてください。")?;
            app.exit(0);
            Ok(())
        }
    })
    .await
    .map_err(|_| INSTALL_FAILED)?
}
