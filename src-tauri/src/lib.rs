mod destination;
mod edit;
mod media;
mod merge_audio;
mod operation;
mod post_export;
mod progress;
mod render;
mod save_dialog;
mod sound;
mod update_commands;
mod update_policy;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, TryLockError};

use destination::{Destination, directory, suggested_name};
use edit::{ClipEdits, Plan};
use media::tools::ToolPaths;
use media::{Clip, Span};
use operation::{CancelStatus, Operation, Operations};
use post_export::{SavedExport, TrashResult};
use progress::Progress;
use render::{Approval, Encode, GpuMode, Partial, RenderError, Video};
use serde::Serialize;
use tauri::{AppHandle, Manager, WebviewWindow, async_runtime::spawn_blocking, ipc::Channel};
use tauri_plugin_dialog::DialogExt;
use tempfile::TempDir;

#[derive(Default)]
struct AppState {
    source: Option<Source>,
    pending: Option<(Pending, ToolPaths, render::timing::Log)>,
    saved: Option<SavedExport>,
}

impl AppState {
    fn load_folder(
        &mut self,
        root: PathBuf,
        refresh: Option<&Operation>,
    ) -> Result<Folder, String> {
        media::check_tools_with_operation(refresh)?;
        let (clips, warnings) = media::discover_folder(&root, refresh)?;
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
        let source = Source::new(Some(root), clips, warnings)?;
        if let Some(operation) = refresh {
            // An accepted cancellation must never leave the UI and native cache out of sync.
            operation.finish()?;
        }
        *self = Self {
            source: Some(source),
            ..Self::default()
        };
        Ok(response)
    }

    fn refresh_folder(&mut self, operation: &Operation) -> Result<Folder, String> {
        let root = self
            .source
            .as_ref()
            .ok_or("フォルダを選択してください。")?
            .checked_root()?
            .ok_or("フォルダを選択してください。")?;
        self.load_folder(root.to_owned(), Some(operation))
    }

    fn refresh_after_export(&mut self, operation: &Operation) -> Result<LibraryUpdate, String> {
        let source = self.source.as_mut().ok_or("元動画がありません。")?;
        let mut next_id = source.next_id;
        media::check_tools_with_operation(Some(operation))?;
        let (clips, warnings) = media::refresh_clips(
            source.checked_root()?,
            &source.clips,
            &mut next_id,
            operation,
        )?;
        let retained: HashSet<_> = clips.iter().map(|clip| clip.id).collect();
        operation.finish()?;
        source.previews.retain(|id, _| retained.contains(id));
        source.thumbnails.retain(|(id, _), _| retained.contains(id));
        source.next_id = next_id;
        source.clips.clone_from(&clips);
        source.warnings.clone_from(&warnings);
        self.pending = None;
        Ok(LibraryUpdate { clips, warnings })
    }

    fn add_dropped(
        &mut self,
        paths: Vec<PathBuf>,
        allowed: impl Fn(&Path) -> bool,
    ) -> Result<media::DroppedClips, String> {
        media::check_tools()?;
        let (root, existing, next_id) = match &self.source {
            Some(source) => (
                source.root.as_deref(),
                source.clips.as_slice(),
                source.next_id,
            ),
            None => (None, &[][..], 0),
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
    fn checked_root(&self) -> Result<Option<&Path>, String> {
        // Do not follow a link that replaced the previously selected directory.
        if let Some(root) = &self.root
            && directory(root)? != *root
        {
            return Err("選択したフォルダの場所が変わりました。".into());
        }
        Ok(self.root.as_deref())
    }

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
    VerificationFailed(String),
}

fn verify_sources(plan: &Plan, progress: &mut dyn FnMut(Progress)) -> Result<(), String> {
    plan.verify(|index, clip| {
        progress(Progress::Counted {
            label: "元動画を確認中",
            detail: clip.name.clone(),
            completed: index,
            total: plan.edits.len(),
            unit: "本",
        });
    })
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
        mut report: impl FnMut(Progress),
    ) -> Result<ExportAttempt, String> {
        let mut folder = staging.to_owned();
        let mut checked = render::CheckedParts::default();
        let mut packets = render::SourcePackets::default();
        let mut gpu_failure = None;
        loop {
            operation.check_cancelled()?;
            let gpu = if matches!(self.video, Video::Gpu(_)) {
                Some(tempfile::tempdir_in(&folder).map_err(|error| error.to_string())?)
            } else {
                None
            };
            let attempt = gpu.as_ref().map_or(folder.as_path(), TempDir::path);
            let timer = render::timing::Timer::new(
                "render_attempt",
                match &self.render {
                    ExportMethod::Copy => "direct",
                    ExportMethod::Partial(_) => "staged",
                    ExportMethod::Encode(_) => "full",
                },
            );
            let result = match &self.render {
                ExportMethod::Partial(settings) => settings.render_reusing(
                    &self.plan,
                    attempt,
                    &self.video,
                    Some(operation),
                    &mut report,
                    &mut checked,
                ),
                other => other.render_with_packets(
                    &self.plan,
                    attempt,
                    &self.video,
                    operation,
                    &mut report,
                    &mut packets,
                ),
            };
            if result.is_ok() {
                timer.finish();
            } else {
                drop(timer);
            }
            let error = match result {
                Ok(rendered) => {
                    verify_sources(&self.plan, &mut report)?;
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
                verify_sources(&self.plan, &mut report)?;
                report(Progress::step("保存先を確認中", ""));
                self.destination.check()?;
                if hw.hevc() {
                    // Rebuild the same cuts from source. Never mix candidate
                    // packets into the CPU retry or disable H.264 acceleration.
                    checked = render::CheckedParts::default();
                    if let Some(gpu) = gpu {
                        close_staging(gpu)?;
                    }
                    report(Progress::step("CPUへの切り替えを準備中", &reason));
                    self.video = Video::HevcFallback(reason);
                    continue;
                }
                if let Some(gpu) = gpu {
                    report(Progress::step("CPUへの切り替えを準備中", &reason));
                    let reused = checked.retain_for_retry(gpu.path(), &folder)?;
                    if reused > 0 {
                        gpu_failure = Some(reason.clone());
                        reason.push_str(&format!(" 検証済みの {reused} 区間を再利用します。"));
                    }
                    close_staging(gpu)?;
                }
                self.video = Video::Fallback(reason.clone());
                report(Progress::GpuUnavailable {
                    reason,
                    retry: true,
                });
                continue;
            }
            // An approved partial re-encode cannot be widened. Single trims
            // and copy-only adjustments never use that approval.
            if !matches!(error, RenderError::Stop(_))
                && self.plan.edits.len() > 1
                && self
                    .render
                    .approval()
                    .is_some_and(Approval::is_partial_reencode)
            {
                // Clean up the entire staging tree together so a locked GPU
                // file cannot hide the original verification failure.
                if let Some(gpu) = gpu {
                    let _ = gpu.keep();
                }
                return Ok(ExportAttempt::VerificationFailed(error.message()));
            }
            if let Some(gpu) = gpu {
                close_staging(gpu)?;
            }
            if self.video.hevc_gpu()
                || matches!(error, RenderError::Stop(_))
                || matches!(self.render, ExportMethod::Encode(_))
            {
                return Err(error.message());
            }
            let reason = error.message();
            verify_sources(&self.plan, &mut report)?;
            report(Progress::step("保存先を確認中", ""));
            self.destination.check()?;
            self.render = if matches!(self.render, ExportMethod::Copy) {
                ExportMethod::after_copy_with_packets(
                    &mut self.plan,
                    format!("無劣化コピーを検証できませんでした。{reason}"),
                    operation,
                    &mut report,
                    std::mem::take(&mut packets),
                )?
            } else {
                ExportMethod::full(
                    &self.plan,
                    format!("素材ごとの処理を検証できませんでした。{reason}"),
                    operation,
                    &mut report,
                )?
            };
            // Keep the failed GPU disabled, but reuse only applies to the
            // partial attempt. A wider approval starts from original files.
            if let Some(reason) = gpu_failure.take() {
                self.video = Video::Fallback(reason);
            } else if !matches!(self.video, Video::Fallback(_)) {
                self.video = self
                    .render
                    .select_video(self.gpu_mode, operation, &mut report)?;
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
    fn prepare(
        plan: &mut Plan,
        operation: &Operation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Self, String> {
        progress(Progress::step(
            "映像と音声の形式を確認中",
            format!("{}本", plan.adopted_edits().count()),
        ));
        match render::needs_encoding(plan) {
            None => Ok(Self::Copy),
            Some(reason) => Self::after_copy(plan, reason, operation, progress),
        }
    }

    fn after_copy(
        plan: &mut Plan,
        reason: String,
        operation: &Operation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Self, String> {
        Self::after_copy_with_packets(plan, reason, operation, progress, Default::default())
    }

    fn after_copy_with_packets(
        plan: &mut Plan,
        reason: String,
        operation: &Operation,
        progress: &mut dyn FnMut(Progress),
        packets: render::SourcePackets,
    ) -> Result<Self, String> {
        render::exclude_bad_video(plan, operation, progress)?;
        match Partial::prepare(plan, reason.clone(), Some(operation), progress, packets) {
            Ok(settings) => Ok(Self::Partial(settings)),
            Err(error) => {
                operation.check_cancelled()?;
                plan.verify(|_, _| {})?;
                Self::full(plan, format!("{reason}\n{error}"), operation, progress)
            }
        }
    }

    fn full(
        plan: &Plan,
        reason: String,
        operation: &Operation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Self, String> {
        Encode::new(plan, reason.clone(), Some(operation), progress)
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

    fn select_video(
        &self,
        gpu_mode: GpuMode,
        operation: &Operation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Video, String> {
        let target = match self {
            Self::Copy => None,
            Self::Partial(settings) => settings.target(),
            Self::Encode(settings) => Some(settings.target()),
        };
        Video::select(gpu_mode, target, operation, progress)
    }

    #[cfg(test)]
    fn render(
        &self,
        plan: &Plan,
        folder: &Path,
        video: &Video,
        operation: &Operation,
        progress: impl FnMut(Progress),
    ) -> Result<render::Rendered, RenderError> {
        self.render_with_packets(
            plan,
            folder,
            video,
            operation,
            progress,
            &mut Default::default(),
        )
    }

    fn render_with_packets(
        &self,
        plan: &Plan,
        folder: &Path,
        video: &Video,
        operation: &Operation,
        progress: impl FnMut(Progress),
        packets: &mut render::SourcePackets,
    ) -> Result<render::Rendered, RenderError> {
        let operation = Some(operation);
        match self {
            Self::Copy => render::copy_with_packets(plan, folder, operation, progress, packets),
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

async fn task_with_sound<T: sound::Completion + Send + 'static>(
    app: AppHandle,
    play_sound: bool,
    run: impl FnOnce(&AppHandle, &mut AppState, Arc<Operation>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let operation = Arc::new(Operation::default());
    let worker = Arc::clone(&operation);
    let result = task(app, move |app, state| run(app, state, worker)).await;
    sound::notify(play_sound, &operation, &result);
    result
}

async fn operation_task<T: sound::Completion + Send + 'static>(
    app: AppHandle,
    id: String,
    play_sound: bool,
    run: impl FnOnce(&mut AppState, &Operation) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    task_with_sound(app, play_sound, move |app, state, operation| {
        app.state::<Operations>()
            .run(id, operation, |operation| run(state, operation))
    })
    .await
}

#[tauri::command]
fn play_confirmation_sound() {
    sound::play(sound::Sound::Success);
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
async fn open_folder(app: AppHandle, tools: ToolPaths) -> Result<Option<Folder>, String> {
    task(app, move |app, state| {
        let Some(picked) = app
            .dialog()
            .file()
            .set_title("入力フォルダを選択")
            .blocking_pick_folder()
        else {
            return Ok(None);
        };
        let root = directory(&picked.into_path().map_err(|error| error.to_string())?)?;
        tools.run(|| state.load_folder(root, None)).map(Some)
    })
    .await
}

#[tauri::command]
async fn refresh_folder(
    app: AppHandle,
    tools: ToolPaths,
    operation_id: String,
    progress: Channel<Progress>,
) -> Result<Folder, String> {
    run_refresh(app, tools, operation_id, progress, AppState::refresh_folder).await
}

#[derive(Serialize)]
struct LibraryUpdate {
    clips: Vec<Clip>,
    warnings: Vec<String>,
}

#[tauri::command]
async fn refresh_after_export(
    app: AppHandle,
    tools: ToolPaths,
    operation_id: String,
    progress: Channel<Progress>,
) -> Result<LibraryUpdate, String> {
    run_refresh(
        app,
        tools,
        operation_id,
        progress,
        AppState::refresh_after_export,
    )
    .await
}

async fn run_refresh<T: Send + 'static>(
    app: AppHandle,
    tools: ToolPaths,
    operation_id: String,
    progress: Channel<Progress>,
    refresh: fn(&mut AppState, &Operation) -> Result<T, String>,
) -> Result<T, String> {
    spawn_blocking(move || {
        app.state::<Operations>()
            .run(operation_id, Arc::default(), |operation| {
                let _ = progress.send(Progress::step("動画一覧を更新中", ""));
                tools.run(|| refresh_library(&app.state::<Mutex<AppState>>(), operation, refresh))
            })
    })
    .await
    .map_err(|error| error.to_string())?
}

fn refresh_library<T>(
    state: &Mutex<AppState>,
    operation: &Operation,
    refresh: fn(&mut AppState, &Operation) -> Result<T, String>,
) -> Result<T, String> {
    // A preview conversion or thumbnail may still hold the library when refresh starts.
    loop {
        operation.check_cancelled()?;
        match state.try_lock() {
            Ok(mut state) => return refresh(&mut state, operation),
            Err(TryLockError::Poisoned(error)) => return Err(error.to_string()),
            Err(TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(25))
            }
        }
    }
}

#[tauri::command]
async fn add_dropped_videos(
    app: AppHandle,
    tools: ToolPaths,
    paths: Vec<PathBuf>,
) -> Result<media::DroppedClips, String> {
    task(app, move |app, state| {
        // Tauri grants the dropped paths to the asset scope before dispatching the drop.
        let scope = app.asset_protocol_scope();
        tools.run(|| state.add_dropped(paths, |path| scope.is_allowed(path)))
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

#[tauri::command]
async fn scan_caps(
    app: AppHandle,
    tools: ToolPaths,
    operation_id: String,
    ids: Vec<usize>,
    play_sound: bool,
    progress: Channel<Progress>,
) -> Result<Scan, String> {
    operation_task(app, operation_id, play_sound, move |state, operation| {
        let source = state.source.as_ref().ok_or("動画を追加してください。")?;
        tools
            .clone()
            .run(|| media::check_tools_with_operation(Some(operation)))?;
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
                let _ = progress.send(Progress::Scan {
                    index: index + 1,
                    count,
                    name: clip.name.clone(),
                    processed,
                    duration: clip.duration,
                    scanned: processed
                        .map(|seconds| scanned + seconds)
                        .or_else(|| (scanned > 0.).then_some(scanned)),
                    total,
                });
            };
            report(None);
            let mut processed = 0.0;
            let scan = tools.clone().run(|| {
                media::scan_caps(
                    clip,
                    Some(operation),
                    |seconds| {
                        processed = seconds;
                        report(Some(seconds));
                    },
                    &mut |update| {
                        let _ = progress.send(update);
                    },
                )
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
async fn preview_path(
    app: AppHandle,
    tools: ToolPaths,
    id: usize,
    proxy: bool,
) -> Result<PathBuf, String> {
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
            if let Err(error) = tools.run(|| media::preview(clip, &path)) {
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
async fn thumbnail(
    app: AppHandle,
    tools: ToolPaths,
    id: usize,
    time: f64,
) -> Result<PathBuf, String> {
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
        if let Err(error) = tools.run(|| media::thumbnail(clip, millis as f64 / 1000.0, &path)) {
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
async fn gpu_status(tools: ToolPaths) -> Result<GpuStatus, String> {
    spawn_blocking(move || match tools.run(Video::available_encoder) {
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
    tools: ToolPaths,
    window: WebviewWindow,
    operation_id: String,
    clips: Vec<ClipEdits>,
    gpu_mode: GpuMode,
    play_sound: bool,
    progress: Channel<Progress>,
) -> Result<Option<Assessment>, String> {
    let app = window.app_handle().clone();
    task_with_sound(app, play_sound, move |app, state, operation| {
        state.pending = None;
        state.saved = None;
        let source = state.source.as_ref().ok_or("動画を追加してください。")?;
        let mut plan = Plan::for_export(&source.clips, clips, &source.warnings)?;
        let root = source.export_directory(&plan)?;
        let name = suggested_name(&root, plan.date.as_deref())
            .map_err(|error| format!("保存ファイルの初期名を決められません。{error}"))?;
        let mut report = |update| {
            let _ = progress.send(update);
        };
        report(Progress::SelectDestination);
        let Some(destination) = save_dialog::select_export_path(&window, root, name)
            .map_err(|error| format!("保存先の選択に失敗しました。{error}"))?
        else {
            return Ok(None);
        };
        let operations = app.state::<Operations>();
        operations.run(operation_id, operation, |operation| {
            verify_sources(&plan, &mut report)?;
            report(Progress::step("保存先を確認中", ""));
            let log = render::timing::Log::new(app.path().app_log_dir().ok().as_deref());
            let (render, video) = log.record(|| {
                tools.clone().run(|| {
                    media::check_tools_with_operation(Some(operation))?;
                    destination.verify_overwrite(&source.clips, &plan, Some(operation))?;
                    let render = ExportMethod::prepare(&mut plan, operation, &mut report)?;
                    let video = render.select_video(gpu_mode, operation, &mut report)?;
                    Ok::<_, String>((render, video))
                })
            })?;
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
            if !assessment.reencode.as_ref().is_some_and(Approval::blocked) {
                state.pending = Some((pending, tools, log));
            }
            Ok(Some(assessment))
        })
    })
    .await
}

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum ExportResult {
    VerificationFailed {
        verification_failure: String,
    },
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

fn finish_verification_failure(
    staging: TempDir,
    operation: &Operation,
    verification_failure: String,
) -> Result<ExportResult, String> {
    let cleanup = close_staging(staging);
    if let Err(cancelled) = operation.finish() {
        cleanup?;
        return Err(cancelled);
    }
    let verification_failure = match cleanup {
        Ok(()) => verification_failure,
        Err(error) => format!("{verification_failure}\n{error}"),
    };
    Ok(ExportResult::VerificationFailed {
        verification_failure,
    })
}

#[tauri::command]
async fn export_video(
    app: AppHandle,
    operation_id: String,
    reencode: bool,
    partial: Option<bool>,
    play_sound: bool,
    progress: Channel<Progress>,
) -> Result<ExportResult, String> {
    operation_task(app, operation_id, play_sound, move |state, operation| {
        state.export_video(operation, reencode, partial.unwrap_or_default(), |update| {
            let _ = progress.send(update);
        })
    })
    .await
}

impl AppState {
    fn export_video(
        &mut self,
        operation: &Operation,
        reencode: bool,
        partial: bool,
        mut report: impl FnMut(Progress),
    ) -> Result<ExportResult, String> {
        self.saved = None;
        report(Progress::step("保存先を確認中", ""));
        let (mut pending, tools, log) = self
            .pending
            .take()
            .ok_or("先に保存先を選択してください。")?;
        if matches!(pending.render, ExportMethod::Encode(_)) != reencode
            || (matches!(pending.render, ExportMethod::Partial(_))
                && pending.render.approval().is_some())
                != partial
        {
            return Err("再エンコードの変更内容を確認してください。".into());
        }
        pending.destination.check()?;
        verify_sources(&pending.plan, &mut report)?;
        report(Progress::step("作業用フォルダを作成中", ""));
        let staging = tempfile::Builder::new()
            .prefix(media::STAGING_PREFIX)
            .tempdir_in(pending.destination.parent())
            .map_err(|error| format!("保存先に一時フォルダを作成できません: {error}"))?;
        if let Video::Fallback(reason) = &pending.video {
            report(Progress::GpuUnavailable {
                reason: reason.clone(),
                retry: false,
            });
        }
        // Approval, retries and verification use the pair from prepare_export.
        let attempt = log.record(|| {
            tools
                .clone()
                .run(|| pending.render(staging.path(), operation, &mut report))
        });
        let rendered = match attempt {
            Ok(ExportAttempt::Rendered(rendered)) => rendered,
            Ok(ExportAttempt::VerificationFailed(reason)) => {
                return finish_verification_failure(staging, operation, reason);
            }
            Ok(ExportAttempt::Retry(retry)) => {
                close_staging(staging)?;
                operation.finish()?;
                let gpu_unavailable = pending.video.unavailable_reason();
                if !retry.blocked() {
                    self.pending = Some((pending, tools, log));
                }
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
        report(Progress::Save);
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
        self.saved = Some(saved);
        Ok(result)
    }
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
            refresh_folder,
            refresh_after_export,
            add_dropped_videos,
            cancel_operation,
            play_confirmation_sound,
            scan_caps,
            preview_path,
            thumbnail,
            apply_edits,
            media::tools::choose_tool,
            media::tools::check_tool,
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
