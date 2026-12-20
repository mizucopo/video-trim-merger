mod destination;
mod edit;
mod media;
mod merge_audio;
mod operation;
mod post_export;
mod render;
mod save_dialog;
mod update_commands;
mod update_policy;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use destination::{Destination, directory, suggested_name};
use edit::{ClipEdits, Plan};
use media::{Clip, Span};
use operation::{CancelStatus, Operation, Operations};
use post_export::{SavedExport, TrashResult};
use render::{Approval, Encode, GpuMode, Partial, RenderError, Video};
use serde::Serialize;
use tauri::{AppHandle, Manager, WebviewWindow, async_runtime::spawn_blocking, ipc::Channel};
use tauri_plugin_dialog::DialogExt;
use tempfile::TempDir;

#[derive(Default)]
struct AppState {
    source: Option<Source>,
    pending: Option<Pending>,
    saved: Option<SavedExport>,
}

impl AppState {
    fn add_dropped(
        &mut self,
        paths: Vec<PathBuf>,
        allowed: impl Fn(&Path) -> bool,
    ) -> Result<media::DroppedClips, String> {
        let (root, existing, next_id) = match &self.source {
            Some(source) => (
                source.root.as_deref(),
                source.clips.as_slice(),
                source.next_id,
            ),
            None => {
                media::check_tools()?;
                (None, &[][..], 0)
            }
        };
        let added = media::dropped_clips(root, existing, next_id, paths, allowed);
        if let Some(source) = &mut self.source {
            source.next_id += added.clips.len();
            source.clips.extend_from_slice(&added.clips);
        } else if !added.clips.is_empty() {
            self.source = Some(Source::new(None, added.clips.clone(), Vec::new())?);
        }
        Ok(added)
    }
}

struct Source {
    root: Option<PathBuf>,
    clips: Vec<Clip>,
    // Trashing originals can leave gaps. Preview and thumbnail caches use these IDs.
    next_id: usize,
    warnings: Vec<String>,
    cache: TempDir,
    previews: HashMap<usize, PathBuf>,
    thumbnails: HashMap<(usize, u64), PathBuf>,
}

impl Source {
    fn new(root: Option<PathBuf>, clips: Vec<Clip>, warnings: Vec<String>) -> Result<Self, String> {
        let cache = tempfile::Builder::new()
            .prefix("video-trim-preview-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            root,
            next_id: clips.len(),
            clips,
            warnings,
            cache,
            previews: HashMap::new(),
            thumbnails: HashMap::new(),
        })
    }

    fn export_directory(&self, plan: &Plan) -> Result<PathBuf, String> {
        let root = self
            .root
            .as_deref()
            .or_else(|| plan.adopted_edits().next()?.clip.path.parent())
            .ok_or("元動画のフォルダがありません。")?;
        directory(root).map_err(|error| format!("入力フォルダを確認できません。{error}"))
    }

    fn clip(&self, id: usize) -> Result<&Clip, String> {
        self.clips
            .iter()
            .find(|clip| clip.id == id)
            .ok_or_else(|| "選択した動画が見つかりません。".into())
    }
}

struct Pending {
    plan: Plan,
    destination: Destination,
    render: ExportMethod,
    gpu_mode: GpuMode,
    video: Video,
}

enum ExportAttempt {
    Rendered(render::Rendered),
    Retry(Approval),
}

impl Pending {
    fn approval(&self) -> Option<Approval> {
        self.render
            .approval()
            .map(|approval| self.video.approval(approval))
    }

    fn render(
        &mut self,
        staging: &Path,
        operation: &Operation,
        report: impl Fn(render::Progress),
    ) -> Result<ExportAttempt, String> {
        let mut folder = staging.to_owned();
        let mut checked = render::CheckedParts::default();
        let mut gpu_failure = None;
        loop {
            operation.check_cancelled()?;
            let gpu = if matches!(self.video, Video::Gpu(_)) {
                Some(tempfile::tempdir_in(&folder).map_err(|error| error.to_string())?)
            } else {
                None
            };
            let attempt = gpu.as_ref().map_or(folder.as_path(), TempDir::path);
            let result = match &self.render {
                ExportMethod::Partial(settings) => settings.render_reusing(
                    &self.plan,
                    attempt,
                    &self.video,
                    Some(operation),
                    &report,
                    &mut checked,
                ),
                other => other.render(&self.plan, attempt, &self.video, operation, &report),
            };
            let error = match result {
                Ok(rendered) => {
                    self.plan.verify()?;
                    if let Some(gpu) = gpu {
                        // The enclosing staging directory now owns the verified output.
                        let _ = gpu.keep();
                    }
                    operation.begin_finalizing()?;
                    return Ok(ExportAttempt::Rendered(rendered));
                }
                Err(error) => error,
            };
            operation.check_cancelled()?;
            if let Video::Gpu(hw) = &self.video
                && let Some(mut reason) = hw.fallback_reason(&error)
            {
                self.plan.verify()?;
                self.destination.check()?;
                if let Some(gpu) = gpu {
                    let reused = checked.retain_for_retry(gpu.path(), &folder)?;
                    if reused > 0 {
                        gpu_failure = Some(reason.clone());
                        reason.push_str(&format!(" 検証済みの {reused} 区間を再利用します。"));
                    }
                    close_staging(gpu)?;
                }
                self.video = Video::Fallback(reason.clone());
                report(render::Progress::GpuUnavailable { reason });
                continue;
            }
            if let Some(gpu) = gpu {
                close_staging(gpu)?;
            }
            if matches!(error, RenderError::Stop(_)) {
                return Err(error.message());
            }
            let reason = error.message();
            if matches!(self.render, ExportMethod::Encode(_)) {
                return Err(reason);
            }
            report(render::Progress::Preparing);
            self.plan.verify()?;
            self.destination.check()?;
            self.render = if matches!(self.render, ExportMethod::Copy) {
                ExportMethod::after_copy(
                    &mut self.plan,
                    format!("無劣化コピーを検証できませんでした。{reason}"),
                    operation,
                )?
            } else {
                ExportMethod::full(
                    &self.plan,
                    format!("素材ごとの処理を検証できませんでした。{reason}"),
                    operation,
                )?
            };
            // Keep the failed GPU disabled, but reuse only applies to the
            // partial attempt. A wider approval starts from original files.
            if let Some(reason) = gpu_failure.take() {
                self.video = Video::Fallback(reason);
            } else if !matches!(self.video, Video::Fallback(_)) {
                self.video = self.render.select_video(self.gpu_mode, operation)?;
            }
            if let Some(retry) = self.approval() {
                return Ok(ExportAttempt::Retry(retry));
            }
            // Remuxing to a common clock is covered by the copy-only request.
            folder = staging.join("normalized-copy");
            fs::create_dir(&folder).map_err(|error| error.to_string())?;
        }
    }
}

enum ExportMethod {
    Copy,
    Partial(Partial),
    Encode(Encode),
}

impl ExportMethod {
    fn prepare(plan: &mut Plan, operation: &Operation) -> Result<Self, String> {
        match render::needs_encoding(plan) {
            None => Ok(Self::Copy),
            Some(reason) => Self::after_copy(plan, reason, operation),
        }
    }

    fn after_copy(plan: &mut Plan, reason: String, operation: &Operation) -> Result<Self, String> {
        render::exclude_bad_video(plan, operation)?;
        match Partial::new(plan, reason.clone(), Some(operation)) {
            Ok(settings) => Ok(Self::Partial(settings)),
            Err(error) => {
                operation.check_cancelled()?;
                Self::full(plan, format!("{reason}\n{error}"), operation)
            }
        }
    }

    fn full(plan: &Plan, reason: String, operation: &Operation) -> Result<Self, String> {
        Encode::new(plan, reason.clone(), Some(operation))
            .map(Self::Encode)
            .map_err(|error| format!("{reason}\n{error}"))
    }

    fn approval(&self) -> Option<&Approval> {
        match self {
            Self::Copy => None,
            Self::Partial(settings) => settings.approval.as_ref(),
            Self::Encode(settings) => Some(&settings.approval),
        }
    }

    fn select_video(&self, gpu_mode: GpuMode, operation: &Operation) -> Result<Video, String> {
        let target = match self {
            Self::Copy => None,
            Self::Partial(settings) => settings.target(),
            Self::Encode(settings) => Some(settings.target()),
        };
        Video::select(gpu_mode, target, operation)
    }

    fn render(
        &self,
        plan: &Plan,
        folder: &Path,
        video: &Video,
        operation: &Operation,
        progress: impl FnMut(render::Progress),
    ) -> Result<render::Rendered, RenderError> {
        let operation = Some(operation);
        match self {
            Self::Copy => render::copy(plan, folder, operation, progress),
            Self::Partial(settings) => settings.render(plan, folder, video, operation, progress),
            Self::Encode(settings) => {
                render::encode(plan, folder, settings, video, operation, progress)
            }
        }
    }
}

async fn task<T: Send + 'static>(
    app: AppHandle,
    run: impl FnOnce(&AppHandle, &mut AppState) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let mut state = state.lock().map_err(|error| error.to_string())?;
        run(&app, &mut state)
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn operation_task<T: Send + 'static>(
    app: AppHandle,
    id: String,
    run: impl FnOnce(&mut AppState, &Operation) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    task(app, move |app, state| {
        app.state::<Operations>()
            .run(id, |operation| run(state, operation))
    })
    .await
}

#[tauri::command]
fn cancel_operation(app: AppHandle, operation_id: String) -> CancelStatus {
    // Cancellation must not wait for the task's AppState lock.
    app.state::<Operations>().cancel(&operation_id)
}

#[derive(Serialize)]
struct Folder {
    root: PathBuf,
    name: String,
    clips: Vec<Clip>,
    warnings: Vec<String>,
}

#[tauri::command]
async fn open_folder(app: AppHandle) -> Result<Option<Folder>, String> {
    task(app, |app, state| {
        let Some(picked) = app
            .dialog()
            .file()
            .set_title("入力フォルダを選択")
            .blocking_pick_folder()
        else {
            return Ok(None);
        };
        let root = directory(&picked.into_path().map_err(|error| error.to_string())?)?;
        media::check_tools()?;
        let (clips, warnings) = media::discover(&root)?;
        let response = Folder {
            name: root
                .file_name()
                .unwrap_or(root.as_os_str())
                .to_string_lossy()
                .into_owned(),
            root: root.clone(),
            clips: clips.clone(),
            warnings: warnings.clone(),
        };
        *state = AppState {
            source: Some(Source::new(Some(root), clips, warnings)?),
            ..AppState::default()
        };
        Ok(Some(response))
    })
    .await
}

#[tauri::command]
async fn add_dropped_videos(
    app: AppHandle,
    paths: Vec<PathBuf>,
) -> Result<media::DroppedClips, String> {
    task(app, move |app, state| {
        // Tauri grants the dropped paths to the asset scope before dispatching the drop.
        let scope = app.asset_protocol_scope();
        state.add_dropped(paths, |path| scope.is_allowed(path))
    })
    .await
}

#[derive(Serialize)]
struct Scan {
    clips: Vec<ScannedClip>,
}

#[derive(Serialize)]
struct ScannedClip {
    id: usize,
    ranges: Vec<Span>,
    unscanned: Vec<Span>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct ScanProgress {
    index: usize,
    count: usize,
    name: String,
    processed: Option<f64>,
    duration: f64,
    scanned: Option<f64>,
    total: f64,
}

#[tauri::command]
async fn scan_caps(
    app: AppHandle,
    operation_id: String,
    ids: Vec<usize>,
    progress: Channel<ScanProgress>,
) -> Result<Scan, String> {
    operation_task(app, operation_id, move |state, operation| {
        let source = state.source.as_ref().ok_or("動画を追加してください。")?;
        let mut seen = HashSet::new();
        let clips = ids
            .into_iter()
            .filter(|id| seen.insert(*id))
            .map(|id| source.clip(id))
            .collect::<Result<Vec<_>, _>>()?;
        let count = clips.len();
        let total = clips.iter().map(|clip| clip.duration).sum();
        let mut scanned = 0.0;
        let mut outcomes = Vec::with_capacity(count);
        for (index, clip) in clips.into_iter().enumerate() {
            operation.check_cancelled()?;
            let report = |processed: Option<f64>| {
                let _ = progress.send(ScanProgress {
                    index: index + 1,
                    count,
                    name: clip.name.clone(),
                    processed,
                    duration: clip.duration,
                    scanned: processed.map(|seconds| scanned + seconds),
                    total,
                });
            };
            report(None);
            let mut processed = 0.0;
            let scan = media::scan_caps(clip, Some(operation), |seconds| {
                processed = seconds;
                report(Some(seconds));
            });
            operation.check_cancelled()?;
            let outcome = match scan {
                Ok(scan) => ScannedClip {
                    id: clip.id,
                    ranges: scan.ranges,
                    unscanned: scan.unscanned,
                    error: None,
                },
                Err(error) => ScannedClip {
                    id: clip.id,
                    ranges: Vec::new(),
                    unscanned: Vec::new(),
                    error: Some(error),
                },
            };
            scanned += if outcome.error.is_none() {
                clip.duration
            } else {
                processed
            };
            outcomes.push(outcome);
        }
        operation.finish()?;
        state.pending = None;
        state.saved = None;
        Ok(Scan { clips: outcomes })
    })
    .await
}

#[tauri::command]
async fn preview_path(app: AppHandle, id: usize, proxy: bool) -> Result<PathBuf, String> {
    task(app, move |app, state| {
        let source = state.source.as_mut().ok_or("動画を追加してください。")?;
        let clip = source.clip(id)?;
        clip.verify()?;
        let path = if !proxy {
            clip.path.clone()
        } else if let Some(path) = source.previews.get(&id) {
            path.clone()
        } else {
            let path = source.cache.path().join(format!("preview-{id}.mp4"));
            if let Err(error) = media::preview(clip, &path) {
                let _ = fs::remove_file(&path);
                return Err(error);
            }
            source.previews.insert(id, path.clone());
            path
        };
        allow_asset(app, &path)
    })
    .await
}

#[tauri::command]
async fn thumbnail(app: AppHandle, id: usize, time: f64) -> Result<PathBuf, String> {
    task(app, move |app, state| {
        let source = state.source.as_mut().ok_or("動画を追加してください。")?;
        let clip = source.clip(id)?;
        if !time.is_finite() || time < 0.0 || time > clip.duration {
            return Err("サムネイルの時刻が動画の範囲外です。".into());
        }
        let millis = (time * 1000.0).floor() as u64;
        let key = (id, millis);
        if let Some(path) = source.thumbnails.get(&key) {
            return allow_asset(app, path);
        }
        let path = source
            .cache
            .path()
            .join(format!("thumbnail-{id}-{millis}.jpg"));
        if let Err(error) = media::thumbnail(clip, millis as f64 / 1000.0, &path) {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        source.thumbnails.insert(key, path.clone());
        allow_asset(app, &path)
    })
    .await
}

fn allow_asset(app: &AppHandle, path: &Path) -> Result<PathBuf, String> {
    app.asset_protocol_scope()
        .allow_file(path)
        .map_err(|error| error.to_string())?;
    Ok(path.to_path_buf())
}

#[tauri::command]
async fn apply_edits(app: AppHandle, clips: Vec<ClipEdits>) -> Result<f64, String> {
    task(app, move |_, state| {
        state.pending = None;
        state.saved = None;
        let source = state.source.as_ref().ok_or("動画を追加してください。")?;
        Ok(Plan::new(&source.clips, clips, &source.warnings)?.duration)
    })
    .await
}

#[derive(Serialize)]
struct GpuStatus {
    available: bool,
    message: String,
}

#[tauri::command]
async fn gpu_status() -> Result<GpuStatus, String> {
    spawn_blocking(move || match Video::available_encoder() {
        Ok(name) => GpuStatus {
            available: true,
            message: name.into(),
        },
        Err(reason) => GpuStatus {
            available: false,
            message: reason,
        },
    })
    .await
    .map_err(|error| error.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Assessment {
    reencode: Option<Approval>,
    gpu_unavailable: Option<String>,
}

#[tauri::command]
async fn prepare_export(
    app: AppHandle,
    window: WebviewWindow,
    operation_id: String,
    clips: Vec<ClipEdits>,
    gpu_mode: GpuMode,
    progress: Channel<render::Progress>,
) -> Result<Option<Assessment>, String> {
    task(app, move |app, state| {
        state.pending = None;
        state.saved = None;
        let source = state.source.as_ref().ok_or("動画を追加してください。")?;
        let mut plan = Plan::for_export(&source.clips, clips, &source.warnings)?;
        let root = source.export_directory(&plan)?;
        let name = suggested_name(&root, plan.date.as_deref())
            .map_err(|error| format!("保存ファイルの初期名を決められません。{error}"))?;
        let Some(destination) = save_dialog::select_export_path(&window, root, name)
            .map_err(|error| format!("保存先の選択に失敗しました。{error}"))?
        else {
            return Ok(None);
        };
        app.state::<Operations>().run(operation_id, |operation| {
            let _ = progress.send(render::Progress::Preparing);
            plan.verify()?;
            destination.verify_overwrite(&source.clips, &plan, Some(operation))?;
            let render = ExportMethod::prepare(&mut plan, operation)?;
            let video = render.select_video(gpu_mode, operation)?;
            let pending = Pending {
                plan,
                destination,
                render,
                gpu_mode,
                video,
            };
            let assessment = Assessment {
                reencode: pending.approval(),
                gpu_unavailable: pending.video.unavailable_reason(),
            };
            operation.finish()?;
            state.pending = Some(pending);
            Ok(Some(assessment))
        })
    })
    .await
}

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum ExportResult {
    Retry {
        retry: Approval,
        gpu_unavailable: Option<String>,
    },
    Saved {
        path: PathBuf,
        record: String,
        gpu_unavailable: Option<String>,
        video_processing: String,
        sources: Vec<String>,
        post_export_actions: bool,
    },
}

fn close_staging(staging: TempDir) -> Result<(), String> {
    let folder = staging.path().to_owned();
    staging.close().map_err(|error| {
        format!(
            "書き出し用の一時フォルダを削除できませんでした。\n{}\n{error}",
            folder.display()
        )
    })
}

#[tauri::command]
async fn export_video(
    app: AppHandle,
    operation_id: String,
    reencode: bool,
    partial: Option<bool>,
    progress: Channel<render::Progress>,
) -> Result<ExportResult, String> {
    operation_task(app, operation_id, move |state, operation| {
        state.saved = None;
        let report = |update| {
            let _ = progress.send(update);
        };
        report(render::Progress::Preparing);
        let mut pending = state
            .pending
            .take()
            .ok_or("先に保存先を選択してください。")?;
        if matches!(pending.render, ExportMethod::Encode(_)) != reencode
            || (matches!(pending.render, ExportMethod::Partial(_))
                && pending.render.approval().is_some())
                != partial.unwrap_or_default()
        {
            return Err("再エンコードの変更内容を確認してください。".into());
        }
        pending.destination.check()?;
        pending.plan.verify()?;
        let staging = tempfile::Builder::new()
            .prefix(media::STAGING_PREFIX)
            .tempdir_in(pending.destination.parent())
            .map_err(|error| format!("保存先に一時フォルダを作成できません: {error}"))?;
        let rendered = match pending.render(staging.path(), operation, report) {
            Ok(ExportAttempt::Rendered(rendered)) => rendered,
            Ok(ExportAttempt::Retry(retry)) => {
                close_staging(staging)?;
                operation.finish()?;
                let gpu_unavailable = pending.video.unavailable_reason();
                state.pending = Some(pending);
                return Ok(ExportResult::Retry {
                    retry,
                    gpu_unavailable,
                });
            }
            Err(error) => {
                close_staging(staging)?;
                return Err(error);
            }
        };
        report(render::Progress::Save);
        let saved =
            SavedExport::install(pending.destination, &rendered.path, staging, &pending.plan)?;
        let result = ExportResult::Saved {
            path: saved.path.clone(),
            record: rendered.record,
            video_processing: pending.video.description(),
            gpu_unavailable: pending.video.unavailable_reason(),
            sources: saved.source_names(),
            post_export_actions: cfg!(target_os = "macos"),
        };
        state.saved = Some(saved);
        Ok(result)
    })
    .await
}

#[tauri::command]
async fn open_exported_video(app: AppHandle) -> Result<(), String> {
    task(app, |_, state| {
        state
            .saved
            .as_ref()
            .ok_or("保存した動画がありません。")?
            .open()
    })
    .await
}

#[tauri::command]
async fn dismiss_export_result(app: AppHandle) -> Result<(), String> {
    task(app, |_, state| {
        state.saved = None;
        Ok(())
    })
    .await
}

#[tauri::command]
async fn trash_export_sources(app: AppHandle) -> Result<TrashResult, String> {
    task(app, |_, state| {
        let saved = state.saved.as_mut().ok_or("保存した動画がありません。")?;
        let source = state.source.as_mut().ok_or("元動画がありません。")?;
        let result = saved.trash_sources();
        if !result.moved_ids.is_empty() {
            let moved: HashSet<_> = result.moved_ids.iter().copied().collect();
            source.clips.retain(|clip| !moved.contains(&clip.id));
            for clip in &mut source.clips {
                result.refresh_identity(&clip.path, &mut clip.identity);
            }
            source.previews.retain(|id, _| !moved.contains(id));
            source.thumbnails.retain(|(id, _), _| !moved.contains(id));
            state.pending = None;
        }
        Ok(result)
    })
    .await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Mutex::new(AppState::default()))
        .manage(Operations::default())
        .invoke_handler(tauri::generate_handler![
            update_commands::check_update,
            update_commands::skip_update,
            update_commands::download_update,
            open_folder,
            add_dropped_videos,
            cancel_operation,
            scan_caps,
            preview_path,
            thumbnail,
            apply_edits,
            gpu_status,
            prepare_export,
            export_video,
            open_exported_video,
            dismiss_export_result,
            trash_export_sources,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Tauri application");
}
