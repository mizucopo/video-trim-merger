use super::*;
use crate::{GpuStatus, Video};
use tauri::{WebviewWindow, async_runtime::spawn_blocking};
use tauri_plugin_dialog::DialogExt;

#[derive(Clone, Default, Deserialize)]
pub(crate) struct ToolPaths {
    ffmpeg: String,
    ffprobe: String,
}

// Media commands are built synchronously inside a blocking worker. Scope the
// snapshot there, so a concurrent settings probe cannot redirect a running job.
tokio::task_local! {
    static PATHS: ToolPaths;
}

impl ToolPaths {
    pub(crate) fn run<T>(self, work: impl FnOnce() -> T) -> T {
        PATHS.sync_scope(self, work)
    }

    fn resolve(&self, tool: Tool) -> Result<PathBuf, String> {
        let configured = match tool {
            Tool::Ffmpeg => &self.ffmpeg,
            Tool::Ffprobe => &self.ffprobe,
        };
        let name = tool.name();
        if configured.trim().is_empty() {
            return autodetect(name);
        }

        let path = Path::new(configured);
        if !path.is_absolute() {
            return Err(format!(
                "{name} の実行ファイルを絶対パスで指定してください。"
            ));
        }
        #[cfg(windows)]
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(format!("{name} の実行ファイル（.exe）を指定してください。"));
        }
        if !path.is_file() {
            return Err(format!(
                "指定した {name} の実行ファイルが見つかりません。設定のパスを確認してください。"
            ));
        }
        Ok(path.to_owned())
    }
}

#[cfg(unix)]
fn autodetect(name: &str) -> Result<PathBuf, String> {
    // Native PR tests must use the verified tools even on hosts with Homebrew.
    #[cfg(test)]
    if let Some(directory) = std::env::var_os("VIDEO_TRIM_TEST_FFMPEG_DIR") {
        return Ok(PathBuf::from(directory).join(name));
    }
    Ok(["/opt/homebrew/bin", "/usr/local/bin"]
        .into_iter()
        .map(|directory| Path::new(directory).join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name)))
}

#[cfg(windows)]
fn autodetect(name: &str) -> Result<PathBuf, String> {
    let filename = format!("{name}.exe");
    std::env::var_os("PATH")
        .as_deref()
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(&filename))
        .find(|path| path.is_file())
        .ok_or_else(|| tool_error(name, &io::Error::from(io::ErrorKind::NotFound)))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Tool {
    Ffmpeg,
    Ffprobe,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
        }
    }

    pub(super) fn command(self) -> Result<Command, String> {
        let path = match PATHS.try_with(|paths| paths.resolve(self)) {
            Ok(path) => path?,
            // Unit tests can exercise media helpers without a Tauri command.
            #[cfg(test)]
            Err(_) => autodetect(self.name())?,
            #[cfg(not(test))]
            Err(_) => return Err("動画処理の設定を取得できませんでした。".into()),
        };
        let mut command = Command::new(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command.stdin(Stdio::null());
        Ok(command)
    }

    pub(crate) fn version(self, operation: Option<&Operation>) -> Result<String, String> {
        let bytes = run_tool_check(self.command()?.arg("-version"), operation)?;
        let banner = String::from_utf8_lossy(&bytes);
        let name = self.name();
        banner
            .lines()
            .next()
            .and_then(|line| line.strip_prefix(&format!("{name} version ")))
            .and_then(|line| line.split_ascii_whitespace().next())
            .filter(|version| version.len() <= 128 && version.bytes().all(|c| c.is_ascii_graphic()))
            .map(str::to_owned)
            .ok_or_else(|| {
                format!(
                    "{name} のバージョンを確認できません。正しい実行ファイルを指定してください。"
                )
            })
    }

    fn check(self) -> Result<CheckResult, String> {
        let version = self.version(None)?;
        let (label, other) = match self {
            Self::Ffmpeg => ("FFmpeg", Self::Ffprobe),
            Self::Ffprobe => ("ffprobe", Self::Ffmpeg),
        };
        let mut warnings = Vec::new();
        match other.version(None) {
            Ok(pair) if pair != version => warnings.push(format!(
                "{} は {pair} です。バージョンが異なるため、同じ配布版の FFmpeg と ffprobe を指定してください。", other.name()
            )),
            Err(reason) => warnings.push(format!("{} との組み合わせを確認できません。{reason}", other.name())),
            _ => {}
        }
        let mut message = format!("✓ 正常（{label} {version}");
        let gpu = matches!(self, Self::Ffmpeg).then(|| {
            let status = gpu_report(Video::probe_encoders(), &mut warnings);
            if status.available {
                message.push_str(&format!(" / {} 利用可能", status.message));
            } else {
                message.push_str(" / GPU 支援は利用不可");
            }
            status
        });
        message.push('）');
        Ok(CheckResult {
            message,
            warning: (!warnings.is_empty()).then(|| warnings.join("\n")),
            gpu,
        })
    }
}

fn gpu_report(results: Vec<(&str, Result<(), String>)>, warnings: &mut Vec<String>) -> GpuStatus {
    let mut available = Vec::new();
    for (encoder, result) in results {
        let name = match encoder {
            "h264_nvenc" => "NVENC",
            "h264_qsv" => "QSV",
            "h264_amf" => "AMF",
            "h264_mf" => "Media Foundation",
            "h264_vaapi" => "VAAPI",
            "h264_videotoolbox" => "VideoToolbox",
            _ => encoder,
        };
        match result {
            Ok(()) => available.push(name),
            Err(reason) => warnings.push(format!("{name} は利用不可：{reason}")),
        }
    }
    GpuStatus {
        available: !available.is_empty(),
        message: available.join("、"),
    }
}

#[derive(Serialize)]
pub(crate) struct CheckResult {
    message: String,
    warning: Option<String>,
    gpu: Option<GpuStatus>,
}

#[tauri::command]
pub(crate) async fn check_tool(tool: Tool, paths: ToolPaths) -> Result<CheckResult, String> {
    spawn_blocking(move || paths.run(|| tool.check()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub(crate) async fn choose_tool(
    window: WebviewWindow,
    tool: Tool,
) -> Result<Option<PathBuf>, String> {
    spawn_blocking(move || {
        let dialog = window
            .dialog()
            .file()
            .set_parent(&window)
            .set_title(format!("{} の実行ファイルを選択", tool.name()));
        #[cfg(windows)]
        let dialog = dialog.add_filter("実行ファイル", &["exe"]);
        dialog
            .blocking_pick_file()
            .map(|file| file.into_path().map_err(|error| error.to_string()))
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests;
