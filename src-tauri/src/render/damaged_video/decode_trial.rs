//! Synthetic fixtures only. Check the unfiltered frames before timing a
//! complete normalization. Neither fps nor tpad can repair a bad comparison.
use super::*;
use std::time::Instant;

use decoder::{CPU, eligible};

fn candidate(os: &str) -> Option<Decoder> {
    match os {
        "macos" => Some(decoder::backend(os, "h264_videotoolbox")),
        "windows" | "linux" => Some(decoder::backend("windows", "h264_nvenc")),
        _ => None,
    }
}

// hwdownload rejects FFmpeg's software frames. VideoToolbox can itself
// decode HEVC in software, so this only identifies the FFmpeg backend.
fn hashes(clip: &Clip, decoder: Decoder) -> Result<String, String> {
    let mut command = output_command()?;
    command.args(["-copyts", "-err_detect", "explode", "-ec", "0"]);
    media::input_options(command.args(decoder.options))
        .arg("-i")
        .arg(&clip.path)
        .args(["-map", "0:v:0"]);
    if let Some(download) = decoder.download(clip).strip_suffix(',') {
        command.args(["-vf", download]);
    }
    command.args([
        "-fps_mode",
        "passthrough",
        "-enc_time_base",
        "demux",
        "-f",
        "framehash",
        "-hash",
        "sha256",
        "-",
    ]);
    let (bytes, diagnostic) = media::read_with_diagnostics(
        &mut command,
        None,
        Some(Duration::from_secs(60)),
        media::read_bytes,
        media::command_error,
    )?;
    if !diagnostic.is_empty() {
        return Err(media::command_error("ffmpeg", &diagnostic));
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

fn matches_packets(scan: &Scan, time_base: &str, hashes: &str) -> bool {
    let mut frames = hashes.lines().filter(|s| !s.starts_with('#'));
    !scan.ambiguous
        && !scan.packets.is_empty()
        && scan.decoded.len() == scan.packets.len()
        && hashes
            .lines()
            .any(|s| s.strip_prefix("#tb 0: ") == Some(time_base))
        && scan.packets.iter().all(|packet| {
            let Some(line) = frames.next() else {
                return false;
            };
            let mut fields = line.split(',').map(str::trim).skip(2);
            scan.decoded.contains(&packet.pts)
                && fields.next().and_then(|v| v.parse().ok()) == Some(packet.pts)
                && fields.next().and_then(|v| v.parse().ok()) == Some(packet.duration)
        })
        && frames.next().is_none()
}

fn baseline(clip: &Clip) -> Result<String, String> {
    if !eligible(clip) {
        return Err("unsupported".into());
    }
    let mut probe = media::ffprobe()?;
    inspection_input(&mut probe, clip);
    let (scan, diagnostics) = media::read_with_diagnostics(
        &mut probe,
        None,
        None,
        |r| scan(r, |_| {}),
        media::command_error,
    )?;
    if !diagnostics.is_empty()
        || number(clip.video(), "nb_frames") != Some(scan.packets.len() as f64)
    {
        return Err("diagnostic or packet count mismatch".into());
    }
    let cpu = hashes(clip, CPU)?;
    let base = clip.video()["time_base"].as_str().ok_or("no time base")?;
    if !matches_packets(&scan, base, &cpu) {
        return Err("CPU frame or timestamp mismatch".into());
    }
    Ok(cpu)
}

fn qualify(clip: &Clip, cpu: &str, device: Decoder) -> Result<Decoder, String> {
    if hashes(clip, device)? != cpu {
        return Err("backend frame, timestamp or pixel mismatch".into());
    }
    Ok(device)
}

#[test]
fn missing_replaced_or_reordered_frames_do_not_qualify() {
    let data = b"packet|pts=0|dts=0|duration=1|flags=K\nframe|pts=0\npacket|pts=1|dts=1|duration=1\nframe|pts=1\n";
    let baseline = scan(&data[..], |_| {}).unwrap();
    let frames = "#tb 0: 1/30\n0,0,0,1,8,a\n0,1,1,1,8,b\n";
    assert!(matches_packets(&baseline, "1/30", frames));
    assert!(!matches_packets(&baseline, "1/60", frames));
    for bad in [
        "",
        "0,1,0,1,8,b\n",
        "0,1,1,2,8,b\n",
        "0,1,1,1,8,b\n0,2,2,1,8,c\n",
    ] {
        let changed = frames.replace("0,1,1,1,8,b\n", bad);
        assert!(!matches_packets(&baseline, "1/30", &changed));
    }
}

fn fixture(folder: &Path, codec: &str, large: bool) -> Clip {
    color_fixture(folder, codec, large, false)
}

fn color_fixture(folder: &Path, codec: &str, large: bool, full_range: bool) -> Clip {
    let mut cmd = output_command().unwrap();
    let size = if large { "1920x1080" } else { "640x360" };
    let seconds = if large { 6 } else { 2 };
    cmd.args([
        "-f",
        "lavfi",
        "-i",
        &format!("testsrc2=size={size}:rate=30:duration={seconds}"),
        "-f",
        "lavfi",
        "-i",
        &format!("sine=sample_rate=48000:duration={seconds}"),
        "-c:a",
        "aac",
        "-c:v",
        codec,
        "-pix_fmt",
        "yuv420p",
        "-bf",
        "0",
        "-g",
        "30",
    ]);
    let color = "colorprim=bt709:transfer=bt709:colormatrix=bt709";
    let range = if full_range { ":range=full" } else { "" };
    match codec {
        "libx264" => cmd.args(["-preset", "veryfast", "-x264-params", color]),
        "libx265" => cmd.args([
            "-preset",
            "ultrafast",
            "-tag:v",
            "hvc1",
            "-x265-params",
            &format!("log-level=error:open-gop=0:{color}{range}"),
        ]),
        _ => &mut cmd,
    };
    media::run(cmd.arg(folder.join("source.mp4"))).unwrap();
    media::discover(folder).unwrap().0.remove(0)
}

fn trimmed(clip: &Clip) -> Plan {
    let request =
        serde_json::json!([{"id":clip.id,"exclusions":[{"start":0.0,"end":0.2,"kind":"manual"}]}]);
    Plan::for_export(
        std::slice::from_ref(clip),
        serde_json::from_value(request).unwrap(),
        &[],
    )
    .unwrap()
}

#[test]
#[ignore = "requires FFmpeg, libx264, libx265 and AAC; hardware optional"]
fn normal_export_selects_decoder_after_diagnosis() {
    let required = std::env::var_os("VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND").is_some()
        && std::env::var_os("VIDEO_TRIM_TEST_REQUIRE_GPU").is_some();
    for codec in ["libx264", "libx265"] {
        let input = tempfile::tempdir().unwrap();
        let clip = color_fixture(input.path(), codec, required, codec == "libx265");
        if codec == "libx265" {
            assert_eq!(clip.video()["color_range"], "pc");
            assert_eq!(clip.video()["pix_fmt"], "yuvj420p");
        }
        let op = Operation::default();
        let mut plan = trimmed(&clip);
        let stage = tempfile::tempdir().unwrap();
        let trace = timing::Log::new(Some(stage.path()));
        let (settings, video) = trace.record(|| {
            exclude_bad_video(&mut plan, &op, &mut |_| {}).unwrap();
            let settings = Encode::new(&plan, "test".into(), Some(&op), &mut |_| {}).unwrap();
            assert!(!plan.edits[0].verified_video_pts.is_empty());
            let mode = if required {
                GpuMode::Enabled
            } else {
                GpuMode::Off
            };
            let video = Video::select(mode, Some(settings.target()), &op, &mut |_| {}).unwrap();
            assert_eq!(required, matches!(video, Video::Gpu(_)), "{video:?}");
            encode(&plan, stage.path(), &settings, &video, Some(&op), |_| {}).unwrap();
            (settings, video)
        });
        let log = fs::read_to_string(stage.path().join("export-timing.log")).unwrap();
        eprintln!("{codec} {log}");
        let encoder = video.encoder_name();
        let name = match encoder {
            "h264_videotoolbox" => "videotoolbox",
            "h264_nvenc" => "cuda",
            "h264_qsv" if cfg!(windows) => "qsv",
            "h264_amf" if cfg!(windows) => "amf",
            "h264_mf" if cfg!(windows) => "d3d11va",
            "libx264" if !required => "cpu",
            _ => panic!("unsupported hardware decoder for {encoder}"),
        };
        for (stage, decoder) in [
            ("diagnosis", "cpu"),
            ("full_encode", name),
            ("final_decode", "cpu"),
        ] {
            assert!(
                log.lines()
                    .any(|s| s.starts_with(&format!("stage={stage} "))
                        && s.ends_with(&format!("decoder={decoder} complete=true")))
            );
        }
        if required {
            let edit = &plan.edits[0];
            let selected = settings.decoder_for(edit, edit.kept[0], &video);
            qualify(&clip, &baseline(&clip).unwrap(), selected).unwrap();
            // Simulate an extra decoded frame. Even a valid MOV of exactly
            // the requested duration must be discarded and regenerated.
            plan.edits[0].verified_video_pts.remove(20);
            let retry = tempfile::tempdir().unwrap();
            let log = timing::Log::new(Some(retry.path()));
            log.record(|| {
                encode(&plan, retry.path(), &settings, &video, Some(&op), |_| {}).unwrap();
            });
            let log = fs::read_to_string(retry.path().join("export-timing.log")).unwrap();
            let attempts: Vec<_> = log
                .lines()
                .filter(|line| line.starts_with("stage=full_encode "))
                .collect();
            assert_eq!(attempts.len(), 2);
            assert!(
                attempts
                    .iter()
                    .all(|line| line.contains(&format!("method={encoder} ")))
            );
            assert!(attempts[0].ends_with(&format!("decoder={name} complete=false")));
            assert!(attempts[1].ends_with("decoder=cpu complete=true"));
        }
    }
}

// Keep the encoder, audio, clock, edit and final verification identical.
// Compare every packet after measuring, including AAC priming and payloads.
fn export(clip: &Clip, decoder: Decoder, encoder: &Video) -> Vec<(f64, f64, u32, String)> {
    let op = Operation::default();
    let mut plan = trimmed(clip);
    let stage = tempfile::tempdir().unwrap();
    let trace = timing::Log::new(Some(stage.path()));
    let start = Instant::now();
    let output = trace.record(|| {
        exclude_bad_video(&mut plan, &op, &mut |_| {}).unwrap();
        assert!(plan.edits[0].video_damage.is_empty());
        let mut settings = Encode::new(&plan, "test".into(), Some(&op), &mut |_| {}).unwrap();
        settings.decoder = Some(decoder);
        encode(&plan, stage.path(), &settings, encoder, Some(&op), |_| {}).unwrap()
    });
    let total = start.elapsed();
    let log = fs::read_to_string(stage.path().join("export-timing.log")).unwrap();
    let line = |stage: &str| log.lines().find(|s| s.starts_with(stage)).unwrap();
    let normalized = line("stage=full_encode ");
    assert!(normalized.ends_with(&format!("decoder={} complete=true", decoder.name)));
    let verified = line("stage=final_decode ");
    assert!(verified.ends_with("decoder=cpu complete=true"));
    eprintln!(
        "{} total={total:?} {normalized} {verified}",
        clip.video()["codec_name"]
    );
    let [mut video, audio] = packets(&output.path, None, true, None, |_| {}).unwrap();
    assert!(!video.is_empty() && !audio.is_empty());
    assert!(
        video
            .iter()
            .chain(&audio)
            .all(|p| p.hash.starts_with("SHA256:"))
    );
    // Hardware rate control and B-frame order can vary between sessions.
    if matches!(encoder, Video::Gpu(_)) {
        video.sort_by(|a, b| a.pts.total_cmp(&b.pts));
        for p in &mut video {
            p.hash.clear();
        }
    }
    video
        .into_iter()
        .chain(audio)
        .map(|p| (p.pts, p.length, p.skip_samples, p.hash))
        .collect()
}

#[test]
#[ignore = "requires FFmpeg, libx264, libx265 and AAC; hardware optional"]
fn compare_hardware_decode() {
    let required = std::env::var_os("VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND").is_some();
    if cfg!(target_os = "macos") {
        eprintln!(
            "decoder=videotoolbox identifies the FFmpeg backend only. Check HEVC hardware use separately."
        );
    }
    for codec in ["libx264", "libx265"] {
        let input = tempfile::tempdir().unwrap();
        let clip = fixture(input.path(), codec, required);
        assert!(eligible(&clip), "{}", clip.video());
        let encoder = if required && std::env::var_os("VIDEO_TRIM_TEST_REQUIRE_GPU").is_some() {
            let settings = Encode::new(&trimmed(&clip), "test".into(), None, &mut |_| {}).unwrap();
            let video = Video::select(
                GpuMode::Enabled,
                Some(settings.target()),
                &Operation::default(),
                &mut |_| {},
            )
            .unwrap();
            assert!(matches!(video, Video::Gpu(_)), "{video:?}");
            video
        } else {
            Video::Cpu
        };
        // A named requirement can exercise a specific Windows decoder
        // even on a multi-GPU system. Never accept a fallback as that device.
        let device = if cfg!(windows) {
            let requested =
                std::env::var("VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND").unwrap_or_default();
            let paired = match requested.as_str() {
                "qsv" => "h264_qsv",
                "amf" => "h264_amf",
                "d3d11va" => "h264_mf",
                "cuda" => "h264_nvenc",
                _ if matches!(encoder, Video::Gpu(_)) => encoder.encoder_name(),
                _ => "h264_nvenc",
            };
            Some(decoder::backend("windows", paired))
        } else {
            candidate(std::env::consts::OS)
        };
        let start = Instant::now();
        let cpu = baseline(&clip).unwrap();
        let trial = device
            .ok_or_else(|| "unsupported OS".to_owned())
            .and_then(|d| qualify(&clip, &cpu, d));
        eprintln!("{codec} comparison={:?}", start.elapsed());
        let decoder = match trial {
            Ok(decoder) => decoder,
            Err(reason) => {
                assert!(!required, "{reason}");
                eprintln!("CPU fallback: {reason}");
                CPU
            }
        };
        for i in 0..if required { 4 } else { 1 } {
            let mut order = [CPU, decoder];
            if i % 2 == 1 {
                order.reverse();
            }
            let [a, b] = order.map(|d| export(&clip, d, &encoder));
            assert_eq!(a, b);
        }
    }
}

#[test]
#[ignore = "requires FFmpeg, libx264, libx265, mpeg4 and AAC"]
fn rejects_unsupported_damaged_and_unavailable_decoders() {
    let device = candidate(std::env::consts::OS).unwrap_or_else(|| candidate("linux").unwrap());
    let missing = Decoder {
        name: "unavailable_device",
        options: &["-hwaccel", "unavailable_device"],
    };
    let input = tempfile::tempdir().unwrap();
    let unsupported = fixture(input.path(), "mpeg4", false);
    assert!(baseline(&unsupported).is_err());
    export(&unsupported, CPU, &Video::Cpu);
    for codec in ["libx264", "libx265"] {
        let input = tempfile::tempdir().unwrap();
        let clip = fixture(input.path(), codec, false);
        assert!(eligible(&clip));
        let cpu = baseline(&clip).unwrap();
        assert!(qualify(&clip, &cpu, missing).is_err());
        let op = Operation::default();
        let mut plan = trimmed(&clip);
        let stage = tempfile::tempdir().unwrap();
        let trace = timing::Log::new(Some(stage.path()));
        trace.record(|| {
            let mut settings = Encode::new(&plan, "test".into(), Some(&op), &mut |_| {}).unwrap();
            settings.decoder = Some(missing);
            let edit = &plan.edits[0];
            assert!(
                !settings
                    .decoder_for(edit, edit.kept[0], &Video::Cpu)
                    .hardware()
            );
            exclude_bad_video(&mut plan, &op, &mut |_| {}).unwrap();
            encode(
                &plan,
                stage.path(),
                &settings,
                &Video::Cpu,
                Some(&op),
                |_| {},
            )
            .unwrap();
        });
        let log = fs::read_to_string(stage.path().join("export-timing.log")).unwrap();
        let mut attempts = log
            .lines()
            .filter(|line| line.starts_with("stage=full_encode "));
        assert!(
            attempts
                .next()
                .unwrap()
                .ends_with("decoder=unavailable_device complete=false")
        );
        assert!(
            attempts
                .next()
                .unwrap()
                .ends_with("decoder=cpu complete=true")
        );
        assert!(attempts.next().is_none());
        let mut protected = clip.clone();
        protected.probe.streams[0]["color_transfer"] = "smpte2084".into();
        assert!(!eligible(&protected));
        assert!(Encode::new(&trimmed(&protected), "hdr".into(), None, &mut |_| {}).is_err());
        let mut rotated = clip.clone();
        rotated.probe.streams[0]["side_data_list"] =
            serde_json::json!([{"side_data_type":"Display Matrix","rotation":90}]);
        assert!(!eligible(&rotated));
        let mut reordered = clip.clone();
        reordered.probe.streams[0]["has_b_frames"] = 1.into();
        assert!(!eligible(&reordered));

        let tracks = packet_tracks(&clip.path, &[Some(0)], false, None).unwrap();
        let (pos, size) = tracks[0][19].location.unwrap();
        let mut bytes = fs::read(&clip.path).unwrap();
        bytes[pos as usize + 4..pos as usize + size].fill(0xff);
        fs::write(&clip.path, bytes).unwrap();
        let broken = media::discover(input.path()).unwrap().0.remove(0);
        assert!(baseline(&broken).is_err());
        eprintln!(
            "{codec} corrupted input: CPU accepted={}, {} accepted={}",
            hashes(&broken, CPU).is_ok(),
            device.name,
            hashes(&broken, device).is_ok()
        );
        let mut plan = trimmed(&broken);
        exclude_bad_video(&mut plan, &Operation::default(), &mut |_| {}).unwrap();
        assert!(!plan.edits[0].video_damage.is_empty());
        assert!(plan.edits[0].verified_video_pts.is_empty());
    }
}
