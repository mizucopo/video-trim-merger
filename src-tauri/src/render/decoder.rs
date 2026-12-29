//! Full conversion only. Require device frames, then return to the existing
//! software filter graph. The encoder and CPU verification stay independent.
use super::*;
use std::io::BufReader;

#[derive(Clone, Copy)]
pub(super) struct Decoder {
    pub(super) name: &'static str,
    pub(super) options: &'static [&'static str],
}

pub(super) const CPU: Decoder = Decoder {
    name: "cpu",
    options: &[],
};

const D3D11VA: Decoder = Decoder {
    name: "d3d11va",
    options: &["-hwaccel", "d3d11va", "-hwaccel_output_format", "d3d11"],
};

pub(super) fn backend(os: &str, encoder: &str) -> Decoder {
    match (os, encoder) {
        ("macos", "h264_videotoolbox") => Decoder {
            name: "videotoolbox",
            options: &[
                "-hwaccel",
                "videotoolbox",
                "-hwaccel_output_format",
                "videotoolbox_vld",
            ],
        },
        ("windows", "h264_nvenc") => Decoder {
            name: "cuda",
            options: &["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"],
        },
        ("windows", "h264_qsv") => Decoder {
            name: "qsv",
            options: &["-hwaccel", "qsv", "-hwaccel_output_format", "qsv"],
        },
        ("windows", "h264_amf") => Decoder {
            name: "amf",
            options: &["-hwaccel", "amf", "-hwaccel_output_format", "amf"],
        },
        ("windows", "h264_mf") => D3D11VA,
        _ => CPU,
    }
}

pub(super) fn eligible(clip: &Clip) -> bool {
    let v = clip.video();
    clip.probe.is_mp4_family()
        && simple_tracks(clip)
        && matches!(v["codec_name"].as_str(), Some("h264" | "hevc"))
        && v["has_b_frames"] == 0
        && (v["field_order"] == "progressive"
            || (v["codec_name"] == "hevc"
                && (v["field_order"].is_null() || v["field_order"] == "unknown")))
        && matches!(
            (v["pix_fmt"].as_str(), v["color_range"].as_str()),
            (Some("yuv420p"), Some("tv")) | (Some("yuvj420p"), Some("pc"))
        )
        && ["color_space", "color_transfer", "color_primaries"]
            .iter()
            .all(|k| v[*k] == "bt709")
        && v.get("side_data_list").is_none()
        && clip.protected_features().is_empty()
}

impl Decoder {
    pub(super) fn hardware(self) -> bool {
        !self.options.is_empty()
    }

    pub(super) fn download(self, clip: &Clip) -> &'static str {
        if !self.hardware() {
            ""
        } else if clip.video()["color_range"] == "pc" {
            "hwdownload,format=nv12,format=yuvj420p,"
        } else {
            "hwdownload,format=nv12,format=yuv420p,"
        }
    }

    fn fallback(self) -> Self {
        // The three vendor backends are Windows-only in full conversion.
        match self.name {
            "cuda" | "amf" | "qsv" => D3D11VA,
            _ => CPU,
        }
    }
}

// The trial has its own files. A partial MOV must never be concatenated,
// block FFmpeg's -n on retry, or be reused on a later encoder fallback.
pub(super) fn render(
    folder: &Path,
    index: usize,
    decoder: &mut Decoder,
    mut attempt: impl FnMut(&Path, Decoder) -> Result<media::Probe, RenderError>,
) -> Result<(String, media::Probe), RenderError> {
    let name = format!("part-{index}.mov");
    while decoder.hardware() {
        let dir = tempfile::Builder::new()
            .prefix("decode-")
            .tempdir_in(folder)
            .map_err(|e| e.to_string())?;
        match attempt(&dir.path().join(&name), *decoder) {
            Ok(output) => {
                let component = dir.path().file_name().unwrap().to_string_lossy();
                let relative = format!("{component}/{name}");
                // The export staging directory owns successful parts until mux.
                let _ = dir.keep();
                return Ok((relative, output));
            }
            Err(RenderError::Decoder(_)) => *decoder = decoder.fallback(),
            // A timeline mismatch is not a capability problem. Use the
            // strict CPU reference directly, without another device trial.
            Err(RenderError::DecodedTimeline(_)) => *decoder = CPU,
            Err(error) => return Err(error),
        }
    }
    let output = attempt(&folder.join(&name), CPU)?;
    Ok((name, output))
}

// Compare the kept frames *before* fps/tpad can hide dropped or repeated
// pictures. FFmpeg's trim converts microsecond times to nearest stream ticks.
fn expected(edit: &Edit, span: Span) -> Option<(&str, &[i64])> {
    let base = edit.clip.video()["time_base"].as_str()?;
    let (num, den) = ratio(base, '/')?;
    let ticks = |offset: f64| {
        let us = ((edit.clip.video_start() + offset) * 1_000_000.).round() as i64;
        let d = i128::from(num) * 1_000_000;
        let value = i128::from(us) * i128::from(den);
        (value + value.signum() * (d / 2)) / d
    };
    let pts = &edit.verified_video_pts;
    let index = |tick| pts.partition_point(|&p| i128::from(p) < tick);
    let kept = pts.get(index(ticks(span.start))..index(ticks(span.end)))?;
    (!kept.is_empty()).then_some((base, kept))
}

impl Encode {
    pub(super) fn decoder_for(&self, edit: &Edit, span: Span, encoding: &Video) -> Decoder {
        // A recovered audio suffix is a separate input. Only the original
        // video input gets hardware options, and all audio checks still apply.
        if !edit.video_damage.is_empty() || expected(edit, span).is_none() {
            return CPU;
        }
        #[cfg(test)]
        if let Some(forced) = self.decoder {
            return forced;
        }
        backend(std::env::consts::OS, encoding.encoder_name())
    }
}

fn matches_pts(reader: impl BufRead, base: &str, expected: &[i64]) -> io::Result<bool> {
    let mut lines = reader.lines();
    for &pts in expected {
        let Some(line) = lines.next().transpose()? else {
            return Ok(false);
        };
        if line
            .split_once(' ')
            .is_none_or(|(tb, value)| tb != base || value.parse().ok() != Some(pts))
        {
            return Ok(false);
        }
    }
    Ok(lines.next().transpose()?.is_none())
}

pub(super) fn run(
    command: &mut Command,
    path: &Path,
    edit: &Edit,
    span: Span,
    encoding: &Video,
    operation: Option<&Operation>,
    progress: impl FnMut(f64),
) -> Result<(), RenderError> {
    let stats = path.with_extension("pts");
    command
        .args([
            "-map",
            "[check]",
            "-c:v",
            "wrapped_avframe",
            "-fps_mode:v",
            "passthrough",
            "-enc_time_base:v",
            "filter",
            "-stats_enc_pre:v",
        ])
        .arg(&stats)
        .args([
            "-stats_enc_pre_fmt:v",
            "{tb} {pts}",
            "-f",
            "null",
            "-",
            "-progress",
            "pipe:1",
            "-nostats",
            "-stats_period",
            "0.25",
        ]);
    let (_, diagnostics) = media::read_with_diagnostics(
        command,
        operation,
        None,
        |stdout| read_progress(stdout, progress),
        |tool, stderr| RenderError::decoding(tool, stderr, encoding),
    )?;
    if !diagnostics.is_empty() {
        return Err(RenderError::decoding("ffmpeg", &diagnostics, encoding));
    }
    let file = fs::File::open(stats).map_err(|e| e.to_string())?;
    let (base, pts) = expected(edit, span).ok_or("復号時刻を確認できません。")?;
    let valid = matches_pts(BufReader::new(file), base, pts).map_err(|e| e.to_string())?;
    check_cancelled(operation)?;
    if !valid {
        return Err(RenderError::DecodedTimeline(
            "復号したフレームの時刻が CPU 診断と一致しません。".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_supported_gpu_encoders_enable_device_frames() {
        for (encoder, name, format) in [
            ("h264_qsv", "qsv", "qsv"),
            ("h264_amf", "amf", "amf"),
            ("h264_mf", "d3d11va", "d3d11"),
        ] {
            let d = backend("windows", encoder);
            assert_eq!(d.name, name);
            assert_eq!(
                d.options,
                ["-hwaccel", name, "-hwaccel_output_format", format]
            );
        }
        assert_eq!(backend("windows", "h264_nvenc").name, "cuda");
        assert_eq!(backend("macos", "h264_videotoolbox").name, "videotoolbox");
        for os in ["windows", "macos", "linux"] {
            for v in [
                Video::Copy,
                Video::Cpu,
                Video::Fallback(String::new()),
                Video::Hevc,
            ] {
                assert!(!backend(os, v.encoder_name()).hardware());
            }
        }
    }

    #[test]
    fn vendor_failure_uses_d3d11_then_cpu_and_keeps_the_choice_for_this_source() {
        for (encoder, first) in [
            ("h264_amf", "amf"),
            ("h264_qsv", "qsv"),
            ("h264_nvenc", "cuda"),
        ] {
            for (available, expected) in [
                (first, vec![first, first]),
                ("d3d11va", vec![first, "d3d11va", "d3d11va"]),
                ("cpu", vec![first, "d3d11va", "cpu", "cpu"]),
            ] {
                let folder = tempfile::tempdir().unwrap();
                let mut device = backend("windows", encoder);
                let mut attempts = Vec::new();
                for index in 0..2 {
                    let (part, _) = render(folder.path(), index, &mut device, |path, decoder| {
                        assert!(!path.exists());
                        attempts.push(decoder.name);
                        if decoder.name != available {
                            fs::write(path, "partial").unwrap();
                            return Err(RenderError::Decoder("unavailable".into()));
                        }
                        fs::write(path, decoder.name).unwrap();
                        Ok(
                            serde_json::from_value(serde_json::json!({"streams":[], "format":{}}))
                                .unwrap(),
                        )
                    })
                    .unwrap();
                    assert_eq!(
                        fs::read_to_string(folder.path().join(part)).unwrap(),
                        available
                    );
                }
                assert_eq!(attempts, expected);
                assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
            }
        }
        assert!(!backend("macos", "h264_videotoolbox").fallback().hardware());
    }

    #[test]
    fn compare_ticks_before_frame_rate_conversion() {
        let valid = |s: &str| matches_pts(s.as_bytes(), "1/90", &[3, 6]).unwrap();
        assert!(valid("1/90 3\r\n1/90 6\r\n"));
        for invalid in [
            "",
            "1/90 3\n",
            "1/90 3\n1/90 3\n",
            "1/90 6\n1/90 3\n",
            "1/90 3\n1/90 6\n1/90 9\n",
            "1/30 3\n1/90 6\n",
        ] {
            assert!(!valid(invalid));
        }
    }

    #[test]
    fn timeline_mismatch_goes_straight_to_cpu_and_unrelated_failures_stop() {
        let folder = tempfile::tempdir().unwrap();
        let mut hw = backend("windows", "h264_nvenc");
        let mut attempts = Vec::new();
        let failed = render(folder.path(), 1, &mut hw, |path, decoder| {
            attempts.push(decoder.name);
            if decoder.hardware() {
                fs::write(path, "unfinished").unwrap();
                return Err(RenderError::DecodedTimeline("mismatch".into()));
            }
            assert!(!path.exists());
            assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
            Err(RenderError::Stop("original CPU failure".into()))
        });
        assert!(matches!(failed, Err(RenderError::Stop(s)) if s == "original CPU failure"));
        assert_eq!(attempts, ["cuda", "cpu"]);
        for failure in [
            RenderError::Hardware("encoder".into()),
            RenderError::Stop("disk".into()),
            RenderError::Stop(crate::operation::CANCELLED.into()),
        ] {
            let mut error = Some(failure);
            let mut hw = backend("windows", "h264_nvenc");
            let result = render(folder.path(), 2, &mut hw, |_, decoder| {
                assert!(decoder.hardware());
                Err(error.take().unwrap())
            });
            assert!(matches!(
                result,
                Err(RenderError::Stop(_) | RenderError::Hardware(_))
            ));
        }
    }
}
