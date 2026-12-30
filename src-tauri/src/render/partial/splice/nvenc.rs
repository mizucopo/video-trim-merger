//! Lossless HEVC is a candidate only for bounded, independently seekable
//! cuts. A successful encoder probe alone says nothing about the pictures.
use super::*;

pub(in crate::render::partial) fn candidate(stream: &Value, parts: &[Part]) -> bool {
    if !supported(stream) {
        return false;
    }
    let pixels = stream["width"].as_u64().unwrap() * stream["height"].as_u64().unwrap();
    let mut total = 0;
    for part in parts {
        let Some(section) = &part.splice else {
            return false;
        };
        let frames = section.copy_from - section.frames.start;
        if frames == 0 {
            continue;
        }
        // Short leads cannot amortize device startup and two extra CPU
        // decodes. Bound total work and temporary lossless output per save.
        let work = pixels.saturating_mul(frames as u64);
        if !section.copies() || work < 128_000_000 || work > 512_000_000 - total {
            return false;
        }
        total += work;
    }
    total > 0
}

fn supported(stream: &Value) -> bool {
    stream["codec_name"] == "hevc"
        && stream["profile"] == "Main"
        && stream["pix_fmt"] == "yuv420p"
        && stream["has_b_frames"] == 0
        && stream["field_order"] == "progressive"
        && stream["color_range"] == "tv"
        && stream["color_space"] == "bt709"
        && stream["color_transfer"] == "bt709"
        && stream["color_primaries"] == "bt709"
        && stream["chroma_location"] == "left"
        && stream["side_data_list"].is_null()
        && stream["extradata_hash"]
            .as_str()
            .and_then(|s| s.strip_prefix("SHA256:"))
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        && stream["width"]
            .as_u64()
            .is_some_and(|w| (128..=3840).contains(&w))
        && stream["height"]
            .as_u64()
            .is_some_and(|h| (128..=2160).contains(&h))
}

fn mismatch() -> RenderError {
    RenderError::Invalid("HEVC の切り口の再生設定または復号した画素が一致しません。".into())
}

// hev1 permits different decoder configurations. Keep both until every
// staged IDR has been checked against the corresponding hashed hvcC.
pub(in crate::render::partial) fn source_headers(
    clip: &Clip,
    operation: Option<&Operation>,
) -> Result<[Vec<u8>; 3], RenderError> {
    let hash = clip.video()["extradata_hash"]
        .as_str()
        .ok_or_else(mismatch)?;
    hvc1::parameter_sets(clip.video_extradata(operation)?, hash).ok_or_else(mismatch)
}

pub(super) fn cut_headers(
    clip: &Clip,
    cut: &Path,
    operation: Option<&Operation>,
) -> Result<[Vec<u8>; 3], RenderError> {
    let probe = probe_output(cut, operation)?;
    let [actual] = probe.streams.as_slice() else {
        return Err(mismatch());
    };
    if !supported(actual)
        || !matches(clip.video(), actual)
        || !probe.protected_features(actual).is_empty()
    {
        return Err(mismatch());
    }
    let hash = actual["extradata_hash"].as_str().ok_or_else(mismatch)?;
    hvc1::parameter_sets(media::video_extradata(cut, 0, operation)?, hash).ok_or_else(mismatch)
}

impl Section {
    // Seek into the final mux, not the encoder's standalone file. Include
    // the first copied pictures to exercise both parameter-set switches.
    pub(in crate::render::partial) fn verify_pixels(
        &self,
        clip: &Clip,
        output: &Path,
        start: f64,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), RenderError> {
        if self.frames.start == self.copy_from {
            return Ok(());
        }
        progress(Progress::step("切り口の画素を照合中", &clip.name));
        let count = self.preview_end() - self.frames.start;
        let mut command = output_command()?;
        command.arg("-noauto_conversion_filters");
        for (path, seek) in [
            (clip.path.as_path(), self.time(self.frames.start)),
            (output, start),
        ] {
            media::input_options(&mut command)
                .args([
                    "-err_detect",
                    "explode",
                    "-ec",
                    "0",
                    "-ss",
                    &format!("{seek:.6}"),
                    "-i",
                ])
                .arg(path);
        }
        // Timing has already been checked packet by packet. Match pictures
        // by ordinal without repeating the last frame of a short decode.
        let trim = format!("trim=end_frame={count},settb=1/1,setpts=N");
        let compare = format!(
            "[0:{}]{trim}[a];[1:v:0]{trim}[b];[a][b]psnr=stats_file=-:shortest=1:repeatlast=0[out]",
            clip.video_index()
        );
        command.args([
            "-filter_complex",
            &compare,
            "-map",
            "[out]",
            "-fps_mode",
            "passthrough",
            "-f",
            "null",
            "-",
        ]);
        let equal = read_verification(&mut command, operation, |reader| identical(reader, count))?;
        if !equal {
            return Err(mismatch());
        }
        Ok(())
    }
}

// Only infinite PSNR means zero squared error. Printed MSE is rounded and
// can be 0.00 even for a changed pixel. Require every plane on every frame.
fn identical(reader: impl BufRead, expected: usize) -> io::Result<bool> {
    let mut count = 0;
    let mut equal = true;
    for line in reader.lines() {
        let line = line?;
        count += 1;
        let mut fields = line.split_ascii_whitespace();
        equal &= fields.next() == Some(format!("n:{count}").as_str())
            && fields.filter(|s| s.starts_with("psnr_")).eq([
                "psnr_avg:inf",
                "psnr_y:inf",
                "psnr_u:inf",
                "psnr_v:inf",
            ]);
    }
    Ok(equal && count == expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "requires libx265 with 8 and 10 bit support"]
    fn hevc_nvenc_export_rejects_hdr_and_reordered_inputs() {
        if std::env::var("VIDEO_TRIM_TEST_REQUIRE_HEVC_NVENC").as_deref() != Ok("1") {
            return;
        }
        for (format, params) in [
            (
                "yuv420p10le",
                "bframes=0:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc",
            ),
            (
                "yuv420p",
                "bframes=3:colorprim=bt709:transfer=bt709:colormatrix=bt709",
            ),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("source.mp4");
            media::run(output_command().unwrap().args([
                "-f", "lavfi", "-i", "testsrc2=size=320x192:rate=25:duration=1",
                "-pix_fmt", format, "-c:v", "libx265", "-x265-params",
                &format!("pools=1:frame-threads=1:log-level=error:open-gop=0:scenecut=0:keyint=20:{params}"),
                "-tag:v", "hvc1",
            ]).arg(&path)).unwrap();
            let probe = media::probe(&path).unwrap();
            let stream = &probe.streams[0];
            if format == "yuv420p10le" {
                assert_eq!(stream["profile"], "Main 10");
                assert!(probe.protected_features(stream).contains(&"HDR"));
            } else {
                assert!(stream["has_b_frames"].as_u64().unwrap() > 0);
            }
            assert!(!supported(stream));
        }
    }

    #[test]
    fn requires_explicit_sdr_and_a_bounded_cut_with_a_copy_tail() {
        let stream = json!({
            "codec_name":"hevc", "profile":"Main", "pix_fmt":"yuv420p", "has_b_frames":0,
            "field_order":"progressive", "color_range":"tv", "color_space":"bt709",
            "color_transfer":"bt709", "color_primaries":"bt709", "chroma_location":"left",
            "extradata_hash":format!("SHA256:{}", "0".repeat(64)), "width":1920, "height":1080,
        });
        let part = |lead: usize| Part {
            piece: Piece::Whole,
            source: 0,
            span: Span { start: 0., end: 8. },
            duration: 8.,
            video: Track::Encode { audio_end: None },
            audio: vec![],
            splice: Some(Section {
                codec: Codec::Hevc,
                frames: 1..201,
                copy_from: lead + 1,
                step: 0.04,
            }),
        };
        assert!(candidate(&stream, &[part(0), part(64), part(64)]));
        for leads in [vec![0], vec![1], vec![200], vec![150, 150]] {
            assert!(!candidate(
                &stream,
                &leads.into_iter().map(part).collect::<Vec<_>>()
            ));
        }
        for (key, value) in [
            ("profile", json!("Main 10")),
            ("pix_fmt", json!("yuv420p10le")),
            ("has_b_frames", json!(1)),
            ("color_primaries", json!("bt2020")),
            ("color_transfer", json!("smpte2084")),
            ("color_transfer", json!("arib-std-b67")),
            ("color_range", json!("pc")),
            ("side_data_list", json!([{}])),
            ("extradata_hash", json!(null)),
            ("extradata_hash", json!("SHA256:bad")),
        ] {
            let mut other = stream.clone();
            other[key] = value;
            assert!(!candidate(&other, &[part(64)]), "{key}");
        }
    }

    #[test]
    fn rejects_rounded_errors_and_missing_or_repeated_pictures() {
        let frame = "n:1 mse_avg:0.00 psnr_avg:inf psnr_y:inf psnr_u:inf psnr_v:inf\n";
        assert!(identical(frame.as_bytes(), 1).unwrap());
        assert!(!identical(frame.as_bytes(), 2).unwrap());
        assert!(!identical(frame.repeat(2).as_bytes(), 2).unwrap());
        assert!(!identical(frame.replace("u:inf", "u:99.99").as_bytes(), 1).unwrap());
        assert!(!identical(frame.replace("psnr_v:inf", "").as_bytes(), 1).unwrap());
    }
}
