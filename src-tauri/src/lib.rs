mod destination;
mod edit;
mod media;
mod post_export;
mod render;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use destination::{Destination, directory, suggested_name};
use edit::{ClipEdits, Plan};
use media::{Clip, Span};
use post_export::{SavedExport, TrashResult};
use render::{Approval, Encode};
use serde::Serialize;
use tauri::{AppHandle, Manager, async_runtime::spawn_blocking, ipc::Channel};
use tauri_plugin_dialog::DialogExt;
use tempfile::TempDir;

#[derive(Default)]
struct AppState {
    source: Option<Source>,
    plan: Option<Plan>,
    pending: Option<Pending>,
    saved: Option<SavedExport>,
}

struct Source {
    root: PathBuf,
    clips: Vec<Clip>,
    warnings: Vec<String>,
    cache: TempDir,
    previews: HashMap<usize, PathBuf>,
    thumbnails: HashMap<(usize, u64), PathBuf>,
}

impl Source {
    fn clip(&self, id: usize) -> Result<&Clip, String> {
        self.clips
            .iter()
            .find(|clip| clip.id == id)
            .ok_or_else(|| "選択した動画が見つかりません。".into())
    }
}

struct Pending {
    destination: Destination,
    encode: Option<Encode>,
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

#[derive(Serialize)]
struct Folder {
    root: PathBuf,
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
        let cache = tempfile::Builder::new()
            .prefix("video-trim-preview-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        let response = Folder {
            root: root.clone(),
            clips: clips.clone(),
            warnings: warnings.clone(),
        };
        *state = AppState {
            source: Some(Source {
                root,
                clips,
                warnings,
                cache,
                previews: HashMap::new(),
                thumbnails: HashMap::new(),
            }),
            ..AppState::default()
        };
        Ok(Some(response))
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
    ids: Vec<usize>,
    progress: Channel<ScanProgress>,
) -> Result<Scan, String> {
    task(app, move |_, state| {
        let source = state
            .source
            .as_ref()
            .ok_or("入力フォルダを選択してください。")?;
        let mut seen = HashSet::new();
        let clips = ids
            .into_iter()
            .filter(|id| seen.insert(*id))
            .map(|id| source.clip(id))
            .collect::<Result<Vec<_>, _>>()?;
        state.plan = None;
        state.pending = None;
        state.saved = None;
        let count = clips.len();
        let total = clips.iter().map(|clip| clip.duration).sum();
        let mut scanned = 0.0;
        let mut outcomes = Vec::with_capacity(count);
        for (index, clip) in clips.into_iter().enumerate() {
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
            let outcome = match media::scan_caps(clip, |seconds| {
                processed = seconds;
                report(Some(seconds));
            }) {
                Ok(ranges) => ScannedClip {
                    id: clip.id,
                    ranges,
                    error: None,
                },
                Err(error) => ScannedClip {
                    id: clip.id,
                    ranges: Vec::new(),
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
        Ok(Scan { clips: outcomes })
    })
    .await
}

#[tauri::command]
async fn preview_path(app: AppHandle, id: usize, proxy: bool) -> Result<PathBuf, String> {
    task(app, move |app, state| {
        let source = state
            .source
            .as_mut()
            .ok_or("入力フォルダを選択してください。")?;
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
        let source = state
            .source
            .as_mut()
            .ok_or("入力フォルダを選択してください。")?;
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Applied {
    suggested_name: String,
    root: PathBuf,
    duration: f64,
}

#[tauri::command]
async fn apply_edits(app: AppHandle, clips: Vec<ClipEdits>) -> Result<Applied, String> {
    task(app, move |_, state| {
        state.plan = None;
        state.pending = None;
        state.saved = None;
        let source = state
            .source
            .as_ref()
            .ok_or("入力フォルダを選択してください。")?;
        let plan = Plan::new(&source.clips, clips, &source.warnings)?;
        let response = Applied {
            suggested_name: suggested_name(&source.root, plan.date.as_deref())?,
            root: source.root.clone(),
            duration: plan.duration,
        };
        state.plan = Some(plan);
        Ok(response)
    })
    .await
}

#[tauri::command]
async fn suggest_name(app: AppHandle, directory: PathBuf) -> Result<String, String> {
    task(app, move |_, state| {
        let plan = state.plan.as_ref().ok_or("先に除外を適用してください。")?;
        suggested_name(&destination::directory(&directory)?, plan.date.as_deref())
    })
    .await
}

#[tauri::command]
async fn pick_destination(app: AppHandle, directory: PathBuf) -> Result<Option<PathBuf>, String> {
    task(app, move |app, _| {
        let mut dialog = app.dialog().file().set_title("保存先フォルダを選択");
        if let Ok(folder) = destination::directory(&directory) {
            dialog = dialog.set_directory(folder);
        }
        dialog
            .blocking_pick_folder()
            .map(|pick| {
                destination::directory(&pick.into_path().map_err(|error| error.to_string())?)
            })
            .transpose()
    })
    .await
}

#[derive(Serialize)]
struct Assessment {
    path: PathBuf,
    overwrite: bool,
    reencode: Option<Approval>,
}

#[tauri::command]
async fn prepare_export(
    app: AppHandle,
    directory: PathBuf,
    name: String,
) -> Result<Assessment, String> {
    task(app, move |_, state| {
        state.pending = None;
        state.saved = None;
        let source = state
            .source
            .as_ref()
            .ok_or("入力フォルダを選択してください。")?;
        let plan = state.plan.as_ref().ok_or("先に除外を適用してください。")?;
        plan.verify()?;
        let destination = Destination::new(&directory, &name, &source.clips, plan)?;
        let encode = render::needs_encoding(plan)
            .map(|reason| Encode::new(plan, reason))
            .transpose()?;
        let assessment = Assessment {
            path: destination.path.clone(),
            overwrite: destination.overwrites(),
            reencode: encode.as_ref().map(|settings| settings.approval.clone()),
        };
        state.pending = Some(Pending {
            destination,
            encode,
        });
        Ok(assessment)
    })
    .await
}

#[derive(Serialize)]
#[serde(untagged)]
enum ExportResult {
    Retry {
        retry: Approval,
    },
    Saved {
        path: PathBuf,
        record: String,
        sources: Vec<String>,
    },
}

#[tauri::command]
async fn export_video(
    app: AppHandle,
    overwrite: bool,
    reencode: bool,
    progress: Channel<render::Progress>,
) -> Result<ExportResult, String> {
    task(app, move |_, state| {
        state.saved = None;
        let report = |update| {
            let _ = progress.send(update);
        };
        let plan = state.plan.as_ref().ok_or("先に除外を適用してください。")?;
        let pending = state
            .pending
            .take()
            .ok_or("先に保存先を選択してください。")?;
        if pending.destination.overwrites() != overwrite {
            return Err("同名ファイルの上書きを確認してください。".into());
        }
        if pending.encode.is_some() != reencode {
            return Err("再エンコードの変更内容を確認してください。".into());
        }
        pending.destination.check()?;
        plan.verify()?;
        let staging = tempfile::Builder::new()
            .prefix(media::STAGING_PREFIX)
            .tempdir_in(pending.destination.parent())
            .map_err(|error| format!("保存先に一時フォルダを作成できません: {error}"))?;
        let rendered = if let Some(settings) = &pending.encode {
            render::encode(plan, staging.path(), settings, report)?
        } else {
            match render::copy(plan, staging.path(), report) {
                Ok(rendered) => rendered,
                Err(reason) => {
                    report(render::Progress::Preparing);
                    plan.verify()?;
                    pending.destination.check()?;
                    let settings = Encode::new(
                        plan,
                        format!("無劣化コピーを検証できませんでした。{reason}"),
                    )
                    .map_err(|error| format!("{reason} {error}"))?;
                    let retry = settings.approval.clone();
                    state.pending = Some(Pending {
                        destination: pending.destination,
                        encode: Some(settings),
                    });
                    return Ok(ExportResult::Retry { retry });
                }
            }
        };
        plan.verify()?;
        report(render::Progress::Save);
        let saved = SavedExport::install(pending.destination, &rendered.path, staging, plan)?;
        let result = ExportResult::Saved {
            path: saved.path.clone(),
            record: rendered.record,
            sources: saved.source_names(),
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
        let source = state.source.as_mut().ok_or("入力フォルダがありません。")?;
        let result = saved.trash_sources();
        if !result.moved_ids.is_empty() {
            let moved: HashSet<_> = result.moved_ids.iter().copied().collect();
            source.clips.retain(|clip| !moved.contains(&clip.id));
            for clip in &mut source.clips {
                result.refresh_identity(&clip.path, &mut clip.identity);
            }
            source.previews.retain(|id, _| !moved.contains(id));
            source.thumbnails.retain(|(id, _), _| !moved.contains(id));
            state.plan = None;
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
        .invoke_handler(tauri::generate_handler![
            open_folder,
            scan_caps,
            preview_path,
            thumbnail,
            apply_edits,
            suggest_name,
            pick_destination,
            prepare_export,
            export_video,
            open_exported_video,
            dismiss_export_result,
            trash_export_sources,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Tauri application");
}
