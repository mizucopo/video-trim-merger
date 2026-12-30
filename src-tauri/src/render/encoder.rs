use super::*;

// The encoder's input format can differ from the decoded H.264 pixel format.
// Device decoding is selected separately for full conversion.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hardware {
    name: &'static str,
    quality: &'static str,
    device: &'static [&'static str],
    options: &'static [&'static str],
}

const VIDEOTOOLBOX: Hardware = Hardware {
    name: "h264_videotoolbox",
    quality: "品質 80",
    device: &[],
    options: &["-allow_sw", "0", "-q:v", "80", "-pix_fmt", "yuv420p"],
};
const NVENC: Hardware = Hardware {
    name: "h264_nvenc",
    quality: "CQ 18",
    device: &[],
    options: &[
        "-preset", "p5", "-rc", "vbr", "-cq", "18", "-b:v", "0", "-pix_fmt", "yuv420p",
    ],
};
// MP4 uses global headers. Repeat the encoder's VPS/SPS/PPS at IDRs
// so a hev1 decoder can switch back and forth across a cut.
pub(super) const HEVC_NVENC: Hardware = Hardware {
    name: "hevc_nvenc",
    quality: "lossless",
    device: &[],
    options: &[
        "-preset",
        "p5",
        "-tune",
        "lossless",
        "-profile:v",
        "main",
        "-rc",
        "constqp",
        "-qp",
        "0",
        "-bf",
        "0",
        "-forced-idr",
        "1",
        "-flags:v",
        "+cgop",
        "-pix_fmt",
        "yuv420p",
        "-bsf:v",
        "dump_extra",
    ],
};
const QSV: Hardware = Hardware {
    name: "h264_qsv",
    quality: "ICQ 18",
    device: &["-init_hw_device", "qsv=encoder:hw"],
    options: &["-global_quality:v", "18", "-pix_fmt", "nv12"],
};
const AMF: Hardware = Hardware {
    name: "h264_amf",
    quality: "QP 18",
    device: &[],
    options: &[
        "-rc", "cqp", "-qp_i", "18", "-qp_p", "18", "-qp_b", "18", "-pix_fmt", "nv12",
    ],
};
const MEDIA_FOUNDATION: Hardware = Hardware {
    name: "h264_mf",
    quality: "品質 90",
    device: &[],
    options: &[
        "-hw_encoding",
        "1",
        "-rate_control",
        "quality",
        "-quality",
        "90",
        "-pix_fmt",
        "nv12",
    ],
};
const VAAPI: Hardware = Hardware {
    name: "h264_vaapi",
    quality: "QP 18",
    device: &[
        "-init_hw_device",
        "vaapi=encoder:/dev/dri/renderD128",
        "-filter_hw_device",
        "encoder",
    ],
    options: &["-rc_mode", "CQP", "-qp", "18"],
};

fn candidates(os: &str) -> &'static [Hardware] {
    match os {
        "macos" => &[VIDEOTOOLBOX],
        "windows" => &[NVENC, QSV, AMF, MEDIA_FOUNDATION],
        "linux" => &[NVENC, QSV, VAAPI],
        _ => &[],
    }
}

// Snapshot the decision at the start of a save, including a later copy-to-encode retry.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum GpuMode {
    Enabled,
    Off,
    Checking,
    Unavailable,
}

#[derive(Debug)]
pub(crate) enum Video {
    Copy,
    Hevc,
    HevcFallback(String),
    Cpu,
    Gpu(Hardware),
    Fallback(String),
}

pub(crate) struct Target<'a> {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fps: (u32, u32),
    pub(super) partial: Option<&'a Value>,
    pub(super) in_band: bool,
    pub(super) hevc_cuts: bool,
}

// There is no selected clip at startup or in settings. Recheck the actual
// output format when exporting.
const PROBE_TARGET: Target<'static> = Target {
    width: 1280,
    height: 720,
    fps: (30, 1),
    partial: None,
    in_band: false,
    hevc_cuts: false,
};

fn probe_failure(error: String) -> String {
    // command_error puts the first FFmpeg diagnostic after a generic heading.
    // Launch errors and timeouts already have a specific single-line message.
    let reason = error.lines().nth(1).unwrap_or(&error);
    let reason = reason
        .split_once("] ")
        .filter(|(prefix, detail)| prefix.contains(" @ ") && !detail.is_empty())
        .map_or(reason, |(_, detail)| detail);
    reason.chars().take(180).collect()
}

impl Video {
    pub(crate) fn hevc_gpu(&self) -> bool {
        matches!(self, Self::Gpu(hw) if hw.hevc())
    }

    pub(crate) fn available_encoder() -> Result<&'static str, String> {
        media::tools::Tool::Ffmpeg.version(None)?;
        match Self::select(
            GpuMode::Enabled,
            Some(PROBE_TARGET),
            &Operation::default(),
            &mut |_| {},
        )? {
            Self::Gpu(hw) => Ok(hw.name),
            Self::Fallback(reason) => Err(reason),
            _ => unreachable!("an enabled probe always has a video target"),
        }
    }

    pub(crate) fn probe_encoders() -> Vec<(&'static str, Result<(), String>)> {
        candidates(std::env::consts::OS)
            .iter()
            .map(|candidate| {
                let result = output_command()
                    .and_then(|command| candidate.probe(command, &PROBE_TARGET, None))
                    .map_err(probe_failure);
                (candidate.name, result)
            })
            .collect()
    }

    pub(crate) fn unavailable_reason(&self) -> Option<String> {
        match self {
            Self::Fallback(reason) => Some(reason.clone()),
            _ => None,
        }
    }

    pub(crate) fn select(
        gpu_mode: GpuMode,
        target: Option<Target<'_>>,
        operation: &Operation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Self, String> {
        let Some(target) = target else {
            return Ok(Self::Copy);
        };
        if target.partial.is_some_and(|s| s["codec_name"] == "hevc") {
            if !cfg!(windows) || !matches!(gpu_mode, GpuMode::Enabled) || !target.hevc_cuts {
                return Ok(Self::Hevc);
            }
            operation.check_cancelled()?;
            progress(Progress::step("GPU支援をテスト中", HEVC_NVENC.name));
            let probe = HEVC_NVENC.probe(output_command()?, &target, Some(operation));
            operation.check_cancelled()?;
            return Ok(if probe.is_ok() {
                Self::Gpu(HEVC_NVENC)
            } else {
                Self::HevcFallback("HEVC の GPU 支援を確認できませんでした。".into())
            });
        }
        if target.in_band {
            return Ok(Self::Cpu);
        }
        match gpu_mode {
            GpuMode::Enabled => {}
            GpuMode::Off => return Ok(Self::Cpu),
            GpuMode::Checking => {
                return Ok(Self::Fallback(
                    "書き出し開始時に GPU 支援を確認中でした。".into(),
                ));
            }
            GpuMode::Unavailable => {
                return Ok(Self::Fallback(
                    "動作確認で GPU 支援を利用できませんでした。".into(),
                ));
            }
        }
        if target
            .partial
            .is_some_and(|stream| !stream["extradata_hash"].is_string())
        {
            return Ok(Self::Fallback(
                "コピーする映像との互換性を確認できません。".into(),
            ));
        }
        let mut unavailable = Vec::new();
        for &candidate in candidates(std::env::consts::OS) {
            operation.check_cancelled()?;
            progress(Progress::step("GPU支援をテスト中", candidate.name));
            let result = candidate.probe(output_command()?, &target, Some(operation));
            operation.check_cancelled()?;
            if result.is_ok() {
                return Ok(Self::Gpu(candidate));
            }
            unavailable.push(candidate.name);
        }
        Ok(Self::Fallback(format!(
            "FFmpeg でこの映像設定に対応するハードウェアエンコーダー（{}）を利用できませんでした。",
            unavailable.join("、")
        )))
    }

    pub(super) fn encoder_name(&self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Hevc | Self::HevcFallback(_) => "libx265",
            Self::Cpu | Self::Fallback(_) => "libx264",
            Self::Gpu(hw) => hw.name,
        }
    }

    pub(crate) fn description(&self) -> String {
        match self {
            Self::Hevc => "必要な映像区間を CPU（libx265、CRF 18）で HEVC に変換しました。".into(),
            Self::HevcFallback(reason) => format!("{reason} {}", Self::Hevc.description()),
            Self::Gpu(hw) if hw.hevc() => "切り口だけを GPU（hevc_nvenc、lossless）で HEVC に変換し、復号した画素の一致を確認しました。".into(),
            Self::Copy => "映像は無劣化でコピーしました。".into(),
            Self::Cpu => "映像を CPU（libx264、CRF 18）で再エンコードしました。".into(),
            Self::Gpu(hw) => format!(
                "映像を GPU（{}、{}）で再エンコードしました。",
                hw.name, hw.quality
            ),
            Self::Fallback(reason) => {
                format!("映像の再エンコードは CPU（libx264、CRF 18）に切り替えました。{reason}")
            }
        }
    }

    pub(crate) fn approval(&self, original: &Approval) -> Approval {
        let mut approval = original.clone();
        let detail = match self {
            Self::Copy => return approval,
            Self::Hevc | Self::HevcFallback(_) => "映像の変換には CPU（libx265、CRF 18）を使います。".into(),
            Self::Gpu(hw) if hw.hevc() => "切り口に GPU（hevc_nvenc、lossless）を試します。容量が増えることがあります。処理や画素の照合に失敗した場合は同じ範囲を CPU（libx265、CRF 18）で変換します。".into(),
            Self::Cpu => "映像の再エンコードには CPU（libx264、CRF 18）を使います。".into(),
            Self::Fallback(reason) => {
                format!("{reason} 映像には CPU（libx264、CRF 18）を使います。")
            }
            Self::Gpu(hw) => format!(
                "映像には GPU（{}、{}）を使います。処理や検証に失敗した場合は CPU（libx264、CRF 18）に切り替え、再利用できない区間を再処理します。方式によって画質や容量が変わります。",
                hw.name, hw.quality
            ),
        };
        approval.changes.push(detail);
        approval
    }

    pub(super) fn settings(&self, original: &[String]) -> Vec<String> {
        let mut settings = original.to_vec();
        if !matches!(self, Self::Copy) {
            settings.push(self.description());
        }
        settings
    }

    pub(super) fn device(&self, command: &mut Command) {
        if let Self::Gpu(hw) = self {
            command.args(hw.device);
        }
    }

    pub(super) fn upload(&self) -> &'static str {
        match self {
            Self::Gpu(hw) if hw.name == VAAPI.name => ",format=nv12,hwupload",
            _ => "",
        }
    }

    pub(super) fn configure(&self, command: &mut Command, partial: Option<&Value>) {
        match self {
            Self::Gpu(hw) => {
                command.args(["-c:v", hw.name]).args(hw.options);
                if hw.hevc() {
                    partial::configure_color(
                        command,
                        partial.expect("only HEVC cuts use NVENC lossless"),
                    );
                    return;
                }
            }
            Self::Cpu | Self::Fallback(_) => {
                command.args([
                    "-c:v", "libx264", "-preset", "medium", "-crf", "18", "-pix_fmt", "yuv420p",
                ]);
            }
            Self::Copy | Self::Hevc | Self::HevcFallback(_) => {
                unreachable!("software HEVC is configured by splice")
            }
        }
        if let Some(target) = partial {
            partial::configure_target(command, target);
        } else {
            command.args([
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
                "-colorspace",
                "bt709",
                "-color_range",
                "tv",
            ]);
        }
    }
}

#[derive(Debug)]
pub(crate) enum RenderError {
    Stop(String),
    // A copy or audio mismatch cannot be repaired by changing the video encoder.
    Incompatible(String),
    Invalid(String),
    Hardware(String),
    Decoder(String),
    DecodedTimeline(String),
}

// Unclassified errors (including process launch, file I/O and cancellation)
// must not start another render. Only opt in at a verification boundary.
impl From<String> for RenderError {
    fn from(reason: String) -> Self {
        Self::Stop(reason)
    }
}

impl From<&str> for RenderError {
    fn from(reason: &str) -> Self {
        Self::Stop(reason.into())
    }
}

impl RenderError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Invalid(reason)
            | Self::Incompatible(reason)
            | Self::Stop(reason)
            | Self::Hardware(reason)
            | Self::Decoder(reason)
            | Self::DecodedTimeline(reason) => reason,
        }
    }

    pub(super) fn independent_of_encoder(self) -> Self {
        match self {
            Self::Invalid(reason) => Self::Incompatible(reason),
            other => other,
        }
    }

    // A failed device decode retries just the part. Preserve the usual
    // encoder, mux, audio and I/O handling for unrelated failures.
    pub(super) fn decoding(tool: &str, stderr: &[u8], video: &Video) -> Self {
        let log = String::from_utf8_lossy(stderr).to_ascii_lowercase();
        // FFmpeg maps QSV device loss to EIO. Ignore that specific text only
        // on decoder lines and only with an explicit QSV device diagnostic.
        let qsv_fault = log.lines().any(|line| {
            line.contains("error during qsv decoding")
                && ["device lost", "device failed", "gpu hang"]
                    .iter()
                    .any(|message| line.contains(message))
        });
        let io_failure = log.lines().any(|line| {
            if qsv_fault && (line.contains("[dec:h264_qsv ") || line.contains("[dec:hevc_qsv ")) {
                storage_error(&line.replace("input/output error", ""))
            } else {
                storage_error(line)
            }
        });
        let decode_error = qsv_fault
            || [
                "hwaccel",
                "hwdownload",
                "stats_enc_pre",
                "wrapped_avframe",
                "enc_time_base",
                "[dec:h264 ",
                "[dec:hevc ",
                "[dec:h264_qsv ",
                "[dec:hevc_qsv ",
                "[dec:h264_amf ",
                "[dec:hevc_amf ",
                "[h264 @",
                "[hevc @",
                "cuda_error",
                "cuviddecodepicture",
                "d3d11va",
                "vtdecompressionsession",
            ]
            .iter()
            .any(|s| log.contains(s));
        // Driver setup can report "Operation not permitted" even before
        // FFmpeg opens the input or output.
        if log.contains("device setup failed for decoder")
            || log.contains("no device available for decoder")
            || (!io_failure && decode_error)
        {
            return Self::Decoder(media::command_error(tool, stderr));
        }
        Self::process(tool, stderr, Some(video))
    }

    pub(super) fn process(tool: &str, stderr: &[u8], video: Option<&Video>) -> Self {
        // Classify before truncating diagnostics for display. A video encoder
        // can emit follow-on errors after the muxer stops accepting packets.
        let log = String::from_utf8_lossy(stderr).to_ascii_lowercase();
        let reason = media::command_error(tool, stderr);
        if video.is_some_and(Video::hevc_gpu) && storage_error(&log) {
            return Self::Stop(reason);
        }
        // Driver setup can fail before the input or output is opened.
        if let Some(Video::Gpu(hw)) = video
            && (!hw.device.is_empty() && log.contains("init_hw_device")
                || hw.options.as_chunks::<2>().0.iter().any(|pair| {
                    log.contains(&format!(
                        "unrecognized option '{}'",
                        pair[0].trim_start_matches('-')
                    ))
                }))
        {
            return Self::Hardware(reason);
        }
        // A concat with different timescales fails in the muxer too. Let
        // the existing copy path normalize timestamps without re-encoding.
        let mux_error = log.contains("error submitting a packet to the muxer")
            || log.contains("error muxing a packet");
        let timestamp_error =
            log.contains("non-monotonic dts") || log.contains("non monotonically increasing dts");
        if storage_error(&log) || (mux_error && !timestamp_error) {
            return Self::Stop(reason);
        }
        if timestamp_error {
            return Self::Invalid(reason);
        }
        if let Some(Video::Gpu(hw)) = video {
            // An unavailable encoder also reports a generic output-open error.
            if log.contains(&format!("unknown encoder '{}'", hw.name)) {
                return Self::Hardware(reason);
            }
            if !log.contains("error opening output file ")
                && log.lines().any(|line| {
                    line.starts_with(&format!("[{} @", hw.name))
                        || line.contains(&format!("[enc:{}", hw.name))
                        || line.contains("hwupload") && hw.name == VAAPI.name
                })
            {
                return Self::Hardware(reason);
            }
            return Self::Stop(reason);
        }
        if log.contains("unknown encoder 'libx265'") {
            return Self::Incompatible("HEVC の切り口を変換する libx265 を利用できません。".into());
        }
        if log.contains("error opening output file ") {
            return Self::Stop(reason);
        }
        Self::Invalid(reason)
    }

    pub(super) fn verification(reason: String) -> Self {
        if storage_error(&reason.to_ascii_lowercase()) {
            Self::Stop(reason)
        } else {
            Self::Invalid(reason)
        }
    }
}

fn storage_error(log: &str) -> bool {
    [
        "no space left",
        "disk full",
        "disk quota",
        "permission denied",
        "access is denied",
        "read-only file system",
        "file too large",
        "input/output error",
        "no such file",
        "file exists",
        "operation not permitted",
        "error writing",
        "error closing file",
    ]
    .iter()
    .any(|text| log.contains(text))
}

impl Hardware {
    pub(crate) fn hevc(&self) -> bool {
        self.name == HEVC_NVENC.name
    }

    // An encoder listed by -encoders may have no usable hardware at runtime.
    fn probe(
        self,
        mut command: Command,
        target: &Target<'_>,
        operation: Option<&Operation>,
    ) -> Result<(), String> {
        let video = Video::Gpu(self);
        video.device(&mut command);
        let input = format!(
            "color=size={}x{}:rate={}/{}",
            target.width, target.height, target.fps.0, target.fps.1
        );
        command.args(["-f", "lavfi", "-i", &input, "-frames:v", "3", "-an"]);
        if let Some(upload) = video.upload().strip_prefix(',') {
            command.args(["-vf", upload]);
        }
        video.configure(&mut command, target.partial);
        media::run_tool_check(
            command.args(["-abort_on", "empty_output", "-f", "null", "-"]),
            operation,
        )?;
        Ok(())
    }

    pub(crate) fn fallback_reason(&self, error: &RenderError) -> Option<String> {
        let reason = match error {
            RenderError::Hardware(_) if self.hevc() => {
                "HEVC の変換または再生設定の確認に失敗しました。"
            }
            RenderError::Hardware(_) => "映像のエンコードに失敗しました。",
            RenderError::Invalid(_) => "出力の形式または同期を検証できませんでした。",
            RenderError::Stop(_)
            | RenderError::Incompatible(_)
            | RenderError::Decoder(_)
            | RenderError::DecodedTimeline(_) => {
                return None;
            }
        };
        Some(format!("GPU（{}）での{reason}", self.name))
    }
}

#[cfg(test)]
mod tests;
