use super::*;
use crate::destination::Destination;
use crate::operation::CANCELLED;
use crate::render::tests::fixture;
use crate::{ExportAttempt, ExportMethod, Pending};

impl Video {
    pub(in crate::render) fn broken_hevc_encoder() -> Self {
        Self::Gpu(Hardware {
            options: &["-missing_nvenc_option", "1"],
            ..HEVC_NVENC
        })
    }

    pub(in crate::render) fn lossy_hevc_encoder() -> Self {
        Self::Gpu(Hardware {
            options: &[
                "-preset",
                "p5",
                "-tune",
                "hq",
                "-rc",
                "constqp",
                "-qp",
                "18",
                "-bf",
                "0",
                "-flags:v",
                "+cgop",
                "-bsf:v",
                "dump_extra",
            ],
            ..HEVC_NVENC
        })
    }
}

#[test]
fn hevc_never_retries_storage_or_copy_errors_or_probes_when_disabled() {
    let stream = serde_json::json!({"codec_name":"hevc"});
    for mode in [GpuMode::Off, GpuMode::Unavailable, GpuMode::Checking] {
        let target = Target {
            partial: Some(&stream),
            in_band: true,
            hevc_cuts: true,
            ..PROBE_TARGET
        };
        let video = Video::select(mode, Some(target), &Operation::default(), &mut |_| {
            panic!("unexpected probe")
        })
        .unwrap();
        assert!(matches!(video, Video::Hevc));
    }
    let gpu = Video::Gpu(HEVC_NVENC);
    let error = |s: &str| RenderError::process("ffmpeg", s.as_bytes(), Some(&gpu));
    for log in [
        "Unknown encoder 'hevc_nvenc'",
        "[hevc_nvenc @ 1] OpenEncodeSessionEx failed",
    ] {
        assert!(HEVC_NVENC.fallback_reason(&error(log)).is_some());
    }
    for log in [
        "No space left on device\n[hevc_nvenc @ 1] Error",
        "Permission denied\nUnrecognized option 'tune'",
        "[aac @ 1] Error",
    ] {
        assert!(matches!(error(log), RenderError::Stop(_)));
    }
    assert!(
        HEVC_NVENC
            .fallback_reason(&RenderError::Incompatible("copy".into()))
            .is_none()
    );
}

#[test]
fn settings_show_the_specific_driver_error_or_timeout() {
    let diagnostic = media::command_error(
        "ffmpeg",
        b"[h264_nvenc @ 0x100] Cannot load nvcuda.dll\nError opening encoder",
    );
    assert_eq!(probe_failure(diagnostic), "Cannot load nvcuda.dll");
    let timeout = "FFmpeg の動作確認がタイムアウトしました。";
    assert_eq!(probe_failure(timeout.into()), timeout);
}

#[test]
#[ignore = "requires local FFmpeg and libx264"]
fn settings_probe_each_encoder_and_report_actual_encoding_failures() {
    let reports = Video::probe_encoders();
    let encoders = candidates(std::env::consts::OS);
    assert_eq!(reports.len(), encoders.len());
    for ((name, result), encoder) in reports.iter().zip(encoders) {
        assert_eq!(*name, encoder.name);
        if let Err(reason) = result {
            assert!(!reason.is_empty());
        }
    }

    // Exercise both outcomes even on hosts with no hardware encoder.
    let probe = |name| {
        Hardware {
            name,
            options: &[],
            ..NVENC
        }
        .probe(output_command().unwrap(), &PROBE_TARGET, None)
        .map_err(probe_failure)
    };
    probe("libx264").unwrap();
    let reason = probe("missing_h264_encoder").unwrap_err();
    assert!(reason.contains("missing_h264_encoder"), "{reason}");
}

#[test]
fn only_decoder_failures_retry_the_current_part() {
    let classify =
        |message: &str| RenderError::decoding("ffmpeg", message.as_bytes(), &Video::Gpu(NVENC));
    for message in [
        "[aac @ 0] Error encoding a frame",
        "Invalid data found when processing input",
        "Error opening output file part.mov.",
        "[Parsed_hwdownload_0] Failed\nNo space left on device",
    ] {
        assert!(
            matches!(classify(message), RenderError::Stop(_)),
            "{message}"
        );
    }
    for message in [
        "Device setup failed for decoder: Operation not permitted",
        "Unrecognized hwaccel: unavailable_device.",
        "[Parsed_hwdownload_0] Failed to download frame",
        "Unrecognized option 'stats_enc_pre:v'",
        "[dec:hevc @ 0] Error submitting packet to decoder",
    ] {
        assert!(
            matches!(classify(message), RenderError::Decoder(_)),
            "{message}"
        );
    }
    assert!(matches!(
        classify("Non-monotonic DTS\nError submitting a packet to the muxer"),
        RenderError::Invalid(_)
    ));
    assert!(matches!(
        classify("[h264_nvenc @ 0] Error encoding a frame"),
        RenderError::Hardware(_)
    ));
}

#[test]
fn distinguish_decoder_and_encoder_failures_with_the_same_vendor_codec() {
    for hw in [AMF, QSV] {
        let classify =
            |log: String| RenderError::decoding("ffmpeg", log.as_bytes(), &Video::Gpu(hw));
        for codec in [hw.name.to_owned(), hw.name.replace("h264", "hevc")] {
            assert!(matches!(
                classify(format!(
                    "[dec:{codec} @ 0] Hardware device setup failed for decoder: Unknown error occurred"
                )),
                RenderError::Decoder(_)
            ));
            assert!(matches!(
                classify(format!(
                    "[dec:{codec} @ 0] Error submitting packet to decoder"
                )),
                RenderError::Decoder(_)
            ));
            assert!(matches!(
                classify(format!("[dec:{codec} @ 0] Error\nNo space left on device")),
                RenderError::Stop(_)
            ));
        }
        assert!(matches!(
            classify(format!("[enc:{} @ 0] Error encoding a frame", hw.name)),
            RenderError::Hardware(_)
        ));
    }
}

#[test]
fn qsv_device_loss_is_not_a_disk_error_but_storage_failures_still_stop() {
    let classify = |s: &str| RenderError::decoding("ffmpeg", s.as_bytes(), &Video::Gpu(QSV));
    for failure in ["device lost", "device failed", "GPU Hang"] {
        let log = format!(
            "[hevc_qsv @ 0] Error during QSV decoding.: {failure} (-13)\n\
             [dec:hevc_qsv @ 0] Decoding error: Input/output error\n\
             [dec:hevc_qsv @ 0] Task finished with error code: -5 (Input/output error)"
        );
        assert!(matches!(classify(&log), RenderError::Decoder(_)));
        for io in [
            "No space left on device",
            "Error writing trailer",
            "[in#0 @ 0] Input/output error",
        ] {
            assert!(matches!(
                classify(&format!("{log}\n{io}")),
                RenderError::Stop(_)
            ));
        }
    }
    assert!(matches!(
        classify("[dec:h264_qsv @ 0] Decoding error: Input/output error"),
        RenderError::Stop(_)
    ));
}

#[test]
fn only_hardware_failures_are_retried_during_encoding() {
    let video = Video::Gpu(VIDEOTOOLBOX);
    let classify = |line: &str| RenderError::process("ffmpeg", line.as_bytes(), Some(&video));
    let failure = "[h264_videotoolbox @ 0x100] Cannot create compression session: -12908";
    assert!(matches!(classify(failure), RenderError::Hardware(_)));
    assert!(matches!(
        classify(
            "[vost#0:0/h264_videotoolbox @ 0x1] [enc:h264_videotoolbox @ 0x2] Error encoding a frame"
        ),
        RenderError::Hardware(_)
    ));
    for message in [
        "No space left on device",
        "Error opening output file part.mov.",
        "Permission denied",
        "Error writing trailer",
        "Input/output error",
    ] {
        let log = format!("{failure}{}{message}", "\nother diagnostic".repeat(10));
        assert!(matches!(classify(&log), RenderError::Stop(_)), "{log}");
        assert!(matches!(
            RenderError::process("ffmpeg", message.as_bytes(), None),
            RenderError::Stop(_)
        ));
    }
    assert!(matches!(
        classify("[aac @ 0] Error encoding a frame"),
        RenderError::Stop(_)
    ));
    assert!(matches!(
        classify("Invalid data found when processing input"),
        RenderError::Stop(_)
    ));
}

fn trimmed(folder: &Path, gpu_mode: GpuMode) -> Pending {
    let source = tempfile::tempdir().unwrap();
    let portrait = source.path().join("portrait.mp4");
    fixture(&portrait, "", "360x640", "2025-11-19T12:00:00Z");
    media::run(
        output_command()
            .unwrap()
            .args(["-display_rotation", "90", "-i"])
            .arg(&portrait)
            .args([
                "-c",
                "copy",
                "-metadata",
                "creation_time=2025-11-19T12:00:00Z",
            ])
            .arg(folder.join("first.mp4")),
    )
    .unwrap();
    fixture(
        &folder.join("second.mp4"),
        ",negate",
        "320x240",
        "2025-11-20T12:00:00Z",
    );
    let (clips, warnings) = media::discover(folder).unwrap();
    assert_eq!(rotation(clips[0].video()).unwrap(), 90);
    let edits = serde_json::from_value(serde_json::json!([
        { "id": clips[0].id, "exclusions": [{ "start": 0.67, "end": 1.26, "kind": "manual" }] },
        { "id": clips[1].id, "exclusions": [] },
    ]))
    .unwrap();
    let mut plan = Plan::for_export(&clips, edits, &warnings).unwrap();
    let operation = Operation::default();
    let render = ExportMethod::prepare(&mut plan, &operation, &mut |_| {}).unwrap();
    assert!(matches!(render, ExportMethod::Encode(_)));
    let video = render
        .select_video(gpu_mode, &operation, &mut |_| {})
        .unwrap();
    let destination = Destination::confirmed(&folder.join("result.mp4"), None).unwrap();
    Pending {
        plan,
        destination,
        render,
        gpu_mode,
        video,
    }
}

fn verified_export(pending: &mut Pending) -> Value {
    let stage = tempfile::tempdir_in(pending.destination.parent()).unwrap();
    let ExportAttempt::Rendered(output) = pending
        .render(stage.path(), &Operation::default(), |_| {})
        .unwrap()
    else {
        panic!("unexpected change to the approved scope")
    };
    let probe = media::probe(&output.path).unwrap();
    let record = edit_record(&probe.format).unwrap();
    assert_eq!(record["mode"], "reencode");
    assert_eq!(record["adopted"][0]["sourceRange"]["end"], 0.67);
    assert_eq!(record["adopted"][1]["sourceRange"]["start"], 1.26);
    assert_eq!(record["adopted"][2]["source"], "second.mp4");
    assert_eq!(record["adopted"][2]["outputRange"]["end"], 3.4);
    let video = &probe.streams[0];
    assert_eq!(number(video, "nb_frames"), Some(85.0));
    assert_eq!(video["width"], 640);
    assert_eq!(video["height"], 360);
    assert_eq!(rotation(video).unwrap(), 0);
    for field in ["color_space", "color_transfer", "color_primaries"] {
        assert_eq!(video[field], "bt709");
    }
    assert_eq!(video["color_range"], "tv");
    assert!(probe.protected_features(video).is_empty());
    assert_eq!(probe.streams[1]["codec_name"], "aac");
    assert_eq!(
        record["outputSettings"].as_array().unwrap().last().unwrap(),
        &pending.video.description()
    );
    pending.plan.verify(|_, _| {}).unwrap();
    assert!(!pending.destination.path.exists());
    if matches!(pending.video, Video::Gpu(_)) {
        compare_with_cpu(pending, &output.path);
    } else if matches!(pending.video, Video::Fallback(_)) {
        assert_eq!(output.path.parent(), Some(stage.path()));
        assert!(
            fs::read_dir(stage.path())
                .unwrap()
                .all(|entry| !entry.unwrap().path().is_dir())
        );
    }
    record
}

fn compare_with_cpu(pending: &Pending, gpu: &Path) {
    let stage = tempfile::tempdir().unwrap();
    let cpu = pending
        .render
        .render(
            &pending.plan,
            stage.path(),
            &Video::Cpu,
            &Operation::default(),
            |_| {},
        )
        .unwrap();
    let timeline = |path: &Path| {
        let [mut video, audio] = packets(path, None, true, None, |_| {}).unwrap();
        // Encoders can reorder B-frames differently; compare presentation order.
        video.sort_by(|a, b| a.pts.total_cmp(&b.pts));
        let frames: Vec<_> = video.iter().map(|p| (p.pts, p.length)).collect();
        assert!(audio.iter().any(|p| p.hash.starts_with("SHA256:")));
        let samples: Vec<_> = audio
            .into_iter()
            .map(|p| (p.pts, p.length, p.skip_samples, p.hash))
            .collect();
        (frames, samples)
    };
    let baseline = timeline(&cpu.path);
    assert_eq!(timeline(gpu), baseline);

    // Compare every decoded frame without prescribing a device-specific threshold.
    let stats = media::run(
        output_command()
            .unwrap()
            .arg("-i")
            .arg(gpu)
            .arg("-i")
            .arg(&cpu.path)
            .args(["-lavfi", "ssim=stats_file=-", "-an", "-f", "null", "-"]),
    )
    .unwrap();
    let scores: Vec<f64> = String::from_utf8_lossy(&stats)
        .split_whitespace()
        .filter_map(|value| value.strip_prefix("All:"))
        .map(|score| score.parse().unwrap())
        .collect();
    assert_eq!(scores.len(), baseline.0.len());
    let mean = scores.iter().sum::<f64>() / scores.len() as f64;
    let worst = scores.iter().copied().reduce(f64::min).unwrap();
    eprintln!("GPU vs CPU SSIM: mean={mean:.6}, min={worst:.6}");
}

#[test]
#[ignore = "requires local FFmpeg; GPU is optional unless explicitly required"]
fn gpu_export_preserves_approved_timeline_and_audio() {
    let input = tempfile::tempdir().unwrap();
    let available = Video::available_encoder();
    eprintln!("GPU availability: {available:?}");
    let mut pending = trimmed(input.path(), GpuMode::Enabled);
    let approval = pending.approval().unwrap();
    assert!(approval.changes.iter().any(|text| text.contains("CRF 18")));
    assert!(!matches!(pending.video, Video::Copy | Video::Cpu));
    eprintln!("selected: {:?}", pending.video);
    verified_export(&mut pending);
    eprintln!("verified: {}", pending.video.description());
    if std::env::var_os("VIDEO_TRIM_TEST_REQUIRE_GPU").is_some() {
        assert!(available.is_ok());
        assert!(matches!(pending.video, Video::Gpu(_)));
    }
}

#[test]
#[ignore = "requires local FFmpeg and libx264"]
fn retries_unavailable_and_unverified_encoders_with_the_same_cpu_plan() {
    let input = tempfile::tempdir().unwrap();
    let mut pending = trimmed(input.path(), GpuMode::Off);
    assert!(matches!(pending.video, Video::Cpu));
    let baseline = verified_export(&mut pending);
    pending.gpu_mode = GpuMode::Enabled;
    for hardware in [
        Hardware {
            name: "missing_h264_encoder",
            options: &[],
            ..NVENC
        },
        // Produce a decodable file with the wrong pixel format.
        Hardware {
            name: "libx264",
            options: &["-pix_fmt", "yuv444p"],
            ..NVENC
        },
    ] {
        pending.video = Video::Gpu(hardware);
        let record = verified_export(&mut pending);
        assert!(matches!(pending.video, Video::Fallback(_)));
        assert!(pending.video.description().contains(hardware.name));
        for key in ["adopted", "excluded", "unprocessed"] {
            assert_eq!(record[key], baseline[key]);
        }
    }
}

#[test]
#[ignore = "requires local FFmpeg and libx264"]
fn cancellation_or_replaced_destination_stops_before_cpu_retry() {
    let input = tempfile::tempdir().unwrap();
    let mut pending = trimmed(input.path(), GpuMode::Off);
    pending.video = Video::Gpu(Hardware {
        name: "missing_h264_encoder",
        options: &[],
        ..NVENC
    });
    let stage = tempfile::tempdir().unwrap();
    for cancel in [true, false] {
        let operation = Operation::default();
        let error = pending
            .render(stage.path(), &operation, |event| {
                if let Progress::Encode {
                    processed: None, ..
                } = event
                {
                    if cancel {
                        operation.cancel();
                    } else {
                        fs::write(input.path().join("result.mp4"), "do not overwrite").unwrap();
                    }
                }
            })
            .err()
            .unwrap();
        assert_eq!(
            error,
            if cancel {
                CANCELLED
            } else {
                crate::destination::RESELECT_DESTINATION
            }
        );
        assert!(matches!(pending.video, Video::Gpu(_)));
        assert_eq!(fs::read_dir(stage.path()).unwrap().count(), 0);
    }
    assert_eq!(
        fs::read_to_string(&pending.destination.path).unwrap(),
        "do not overwrite"
    );
    pending.plan.verify(|_, _| {}).unwrap();
}

#[test]
#[ignore = "requires local FFmpeg and libx264"]
fn incompatible_gpu_headers_retry_partial_without_converting_the_copy() {
    let input = tempfile::tempdir().unwrap();
    let first = input.path().join("small.mp4");
    let second = input.path().join("large.mp4");
    partial::tests::video_fixture(&first, "color=blue:size=320x180:rate=25:duration=2");
    partial::tests::video_fixture(&second, "color=red:size=640x360:rate=25:duration=2");
    let (clips, warnings) = media::discover(input.path()).unwrap();
    let edits = serde_json::from_value(serde_json::json!([
        { "id": clips.iter().find(|clip| clip.name == "small.mp4").unwrap().id, "exclusions": [] },
        { "id": clips.iter().find(|clip| clip.name == "large.mp4").unwrap().id, "exclusions": [] },
    ]))
    .unwrap();
    let mut plan = Plan::for_export(&clips, edits, &warnings).unwrap();
    let operation = Operation::default();
    let render = ExportMethod::prepare(&mut plan, &operation, &mut |_| {}).unwrap();
    assert!(matches!(render, ExportMethod::Partial(_)));
    assert!(matches!(
        render
            .select_video(GpuMode::Off, &operation, &mut |_| {})
            .unwrap(),
        Video::Cpu
    ));
    let mut pending = Pending {
        plan,
        destination: Destination::confirmed(&input.path().join("result.mp4"), None).unwrap(),
        render,
        gpu_mode: GpuMode::Enabled,
        // Different reference frame counts give the two sections incompatible SPS.
        video: Video::Gpu(Hardware {
            name: "libx264",
            options: &["-refs", "1", "-pix_fmt", "yuv420p"],
            ..NVENC
        }),
    };
    let approval = pending.approval().unwrap();
    assert_eq!(approval.kind, "partial");
    assert!(
        approval
            .changes
            .iter()
            .any(|text| text.contains("small.mp4"))
    );
    assert!(
        !approval
            .changes
            .iter()
            .any(|text| text.contains("large.mp4"))
    );
    let stage = tempfile::tempdir().unwrap();
    let reported = std::cell::RefCell::new(Vec::new());
    let result = pending
        .render(stage.path(), &operation, |event| {
            if let Progress::GpuUnavailable {
                reason,
                retry: true,
            } = event
            {
                reported.borrow_mut().push(reason);
            }
        })
        .unwrap();
    assert_eq!(
        reported.into_inner(),
        [pending.video.unavailable_reason().unwrap()]
    );
    let ExportAttempt::Rendered(output) = result else {
        panic!("CPU should keep the original partial plan")
    };
    assert!(matches!(pending.video, Video::Fallback(_)));
    let record: Value = serde_json::from_str(&output.record).unwrap();
    assert_eq!(record["mode"], "partialReencode");
    let original = packets(&second, None, true, None, |_| {}).unwrap();
    let actual = packets(&output.path, None, true, None, |_| {}).unwrap();
    assert_eq!(actual[0].len(), 100);
    for (source, output) in original[0].iter().zip(&actual[0][50..]) {
        assert_eq!(source.hash, output.hash);
    }
    pending.plan.verify(|_, _| {}).unwrap();
}

#[test]
#[ignore = "requires local ffprobe"]
fn missing_staged_file_is_not_a_timing_mismatch() {
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("verified.mp4");
    let result = verify_join_clock(&missing, &[1.0], false, (25, 1), None, &mut |_| {});
    assert!(matches!(result, Err(RenderError::Stop(_))));
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn copied_part_mismatch_stops_after_approved_reencode_and_cleans_up() {
    let input = tempfile::tempdir().unwrap();
    for (name, size) in [("large.mp4", "640x360"), ("small.mp4", "320x180")] {
        crate::render::tests::fixture_with_duration(
            &input.path().join(name),
            "",
            size,
            "2025-11-19T12:00:00Z",
            1.92,
        );
    }
    let (mut clips, warnings) = media::discover(input.path()).unwrap();
    // Simulate a language tag present at inspection but missing from the remuxed audio.
    for clip in &mut clips {
        clip.probe.streams[1]["tags"]["language"] = "jpn".into();
    }
    let id = |name| clips.iter().find(|clip| clip.name == name).unwrap().id;
    let edits = serde_json::from_value(serde_json::json!([
        { "id": id("large.mp4"), "exclusions": [] },
        { "id": id("small.mp4"), "exclusions": [] },
    ]))
    .unwrap();
    let mut plan = Plan::for_export(&clips, edits, &warnings).unwrap();
    let operation = Operation::default();
    let render = ExportMethod::prepare(&mut plan, &operation, &mut |_| {}).unwrap();
    let pending = Pending {
        plan,
        destination: Destination::confirmed(&input.path().join("result.mp4"), None).unwrap(),
        render,
        gpu_mode: GpuMode::Enabled,
        video: Video::Gpu(NVENC),
    };
    let approval = pending.approval().unwrap();
    assert_eq!(approval.kind, "partial");
    assert!(
        approval
            .changes
            .iter()
            .any(|line| line.contains("small.mp4 の映像"))
    );
    assert!(
        !approval
            .changes
            .iter()
            .any(|line| line.contains("large.mp4 の映像"))
    );
    let read_sources =
        || ["large.mp4", "small.mp4"].map(|name| std::fs::read(input.path().join(name)).unwrap());
    let originals = read_sources();
    let mut state = crate::AppState {
        pending: Some((pending, Default::default(), Default::default())),
        ..Default::default()
    };
    let result = state
        .export_video(&operation, false, true, |event| {
            assert!(!matches!(event, Progress::GpuUnavailable { .. }));
        })
        .unwrap();
    let crate::ExportResult::VerificationFailed {
        verification_failure,
    } = &result
    else {
        panic!("a failed partial re-encode must not offer a full conversion")
    };
    assert!(
        verification_failure.contains("音声"),
        "{verification_failure}"
    );
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        serde_json::json!({ "verificationFailure": verification_failure })
    );
    assert!(state.pending.is_none() && state.saved.is_none());
    assert_eq!(std::fs::read_dir(input.path()).unwrap().count(), 2);
    assert_eq!(originals, read_sources());
}

#[test]
fn pending_or_failed_probes_only_affect_video_conversion() {
    let operation = Operation::default();
    for (mode, reason) in [("checking", "確認中"), ("unavailable", "利用できません")] {
        let mode: GpuMode = serde_json::from_value(Value::from(mode)).unwrap();
        assert!(matches!(
            Video::select(mode, None, &operation, &mut |_| {}).unwrap(),
            Video::Copy
        ));
        let target = Target {
            width: 1920,
            height: 1080,
            fps: (30000, 1001),
            partial: None,
            in_band: false,
            hevc_cuts: false,
        };
        let video = Video::select(mode, Some(target), &operation, &mut |_| {}).unwrap();
        assert!(matches!(video, Video::Fallback(_)));
        assert!(video.description().contains(reason));
        assert!(video.description().contains("libx264"));
        let approval = video.approval(&Approval {
            kind: "partial",
            reason: String::new(),
            changes: vec![],
            excluded_ranges: 0,
            silenced_ranges: 0,
            unverified_audio_sources: vec![],
        });
        assert!(approval.changes[0].contains(reason));
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 encoder"]
fn late_encoder_failure_keeps_both_checked_edges_for_the_cpu_retry() {
    let input = tempfile::tempdir().unwrap();
    let small = input.path().join("small.mp4");
    let large = input.path().join("large.mp4");
    partial::tests::video_fixture(&small, "testsrc2=size=160x96:rate=25:duration=6");
    partial::tests::video_fixture(&large, "color=green:size=320x192:rate=25:duration=2");
    let (clips, _) = media::discover(input.path()).unwrap();
    let id = |name| clips.iter().find(|clip| clip.name == name).unwrap().id;
    let requests = serde_json::from_value(serde_json::json!([
        {"id":id("small.mp4"),"exclusions":[]},
        {"id":id("large.mp4"),"exclusions":[]}
    ]))
    .unwrap();
    let mut plan = Plan::for_export(&clips, requests, &[]).unwrap();
    let op = Operation::default();
    let render = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
    let mut pending = Pending {
        plan,
        destination: Destination::confirmed(&input.path().join("result.mp4"), None).unwrap(),
        render,
        gpu_mode: GpuMode::Enabled,
        // A hardware stand-in with the right headers, but unable to render
        // more than the first 13 pictures. Only the middle piece will fail.
        video: Video::Gpu(Hardware {
            name: "libx264",
            options: &["-pix_fmt", "yuv420p", "-crf", "18", "-frames:v", "13"],
            ..NVENC
        }),
    };
    let stage = tempfile::tempdir().unwrap();
    let mut retained = Vec::new();
    let mut events = Vec::new();
    let result = pending
        .render(stage.path(), &op, |event| {
            if let Progress::GpuUnavailable {
                reason,
                retry: true,
            } = &event
            {
                assert!(reason.contains("再利用"), "{reason}");
                assert!(!stage.path().join("part-1.mp4").exists());
                for i in [0, 2, 3] {
                    let input = stage.path().join(format!("part-{i}.mp4"));
                    retained.push(packets(&input, None, true, None, |_| {}).unwrap()[0].clone());
                }
            }
            events.push(event);
        })
        .unwrap();
    let ExportAttempt::Rendered(out) = result else {
        panic!("expected verified CPU retry")
    };
    let retry = events
        .iter()
        .position(|event| matches!(event, Progress::GpuUnavailable { .. }))
        .unwrap();
    let cpu = &events[retry + 1..];
    assert!(cpu.iter().any(|event| matches!(
        event,
        Progress::Timed {
            label: "再利用する区間を検証中",
            processed: Some(_),
            ..
        }
    )));
    // Only the middle 124 frames have to be re-encoded. Reusing the
    // checked edges and the other video is not CPU encoding progress.
    assert!(cpu.iter().any(|event| matches!(event, Progress::Encode { processed: None, duration, .. } if (*duration - 124. / 25.).abs() < TICK)));
    assert!(cpu.iter().any(|event| matches!(event, Progress::Encode { processed: Some(time), duration, .. } if *time > 0. && time <= duration)));
    assert!(cpu.iter().any(|event| matches!(
        event,
        Progress::Counted {
            label: "出力のシークを検証中",
            completed: 1,
            ..
        }
    )));
    assert_eq!(retained.len(), 3);
    let final_packets = packets(&out.path, None, true, None, |_| {}).unwrap();
    assert_eq!(final_packets[0].len(), 200);
    for (original, at) in retained.iter().zip([0, 137, 150]) {
        for (left, right) in original.iter().zip(&final_packets[0][at..]) {
            assert_eq!(left.hash, right.hash);
        }
    }
    let record: Value = serde_json::from_str(&out.record).unwrap();
    assert_eq!(record["adopted"].as_array().unwrap().len(), 2);
    assert_eq!(record["adopted"][0]["sourceRange"]["end"], 6.);
    assert!(out.record.contains("再利用"));
}

#[test]
#[ignore = "requires local FFmpeg with H.264 encoder"]
fn failed_cpu_retry_stops_after_reusing_verified_parts() {
    let input = tempfile::tempdir().unwrap();
    // The first part can be copied. Neither the unavailable device nor
    // the normal CPU encoder can match its reference-frame configuration.
    media::run(
        output_command()
            .unwrap()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x192:rate=25:d=1",
                "-c:v",
                "libx264",
                "-crf",
                "18",
                "-bf",
                "0",
                "-refs",
                "1",
            ])
            .arg(input.path().join("large.mp4")),
    )
    .unwrap();
    partial::tests::video_fixture(
        &input.path().join("small.mp4"),
        "testsrc2=size=160x96:rate=25:d=1",
    );
    let (clips, _) = media::discover(input.path()).unwrap();
    let id = |name| clips.iter().find(|clip| clip.name == name).unwrap().id;
    let requests = serde_json::from_value(serde_json::json!([
        {"id":id("large.mp4"),"exclusions":[]},
        {"id":id("small.mp4"),"exclusions":[]}
    ]))
    .unwrap();
    let mut plan = Plan::for_export(&clips, requests, &[]).unwrap();
    let op = Operation::default();
    let render = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
    let mut pending = Pending {
        plan,
        destination: Destination::confirmed(&input.path().join("out.mp4"), None).unwrap(),
        render,
        gpu_mode: GpuMode::Enabled,
        video: Video::Gpu(Hardware {
            name: "missing_h264_encoder",
            options: &[],
            ..NVENC
        }),
    };
    let events = std::cell::RefCell::new(Vec::new());
    let stage = tempfile::tempdir().unwrap();
    let result = pending
        .render(stage.path(), &op, |event| {
            if let Progress::GpuUnavailable {
                reason,
                retry: true,
            } = event
            {
                events.borrow_mut().push(reason);
            }
        })
        .unwrap();
    assert!(events.borrow().iter().any(|msg| msg.contains("再利用")));
    let ExportAttempt::VerificationFailed(reason) = result else {
        panic!("a CPU fallback must not reset approval")
    };
    assert!(!reason.is_empty());
    assert!(matches!(pending.render, ExportMethod::Partial(_)));
    assert!(pending.video.description().contains("missing_h264_encoder"));
}

#[test]
fn losing_the_selected_probe_during_verification_stops_without_a_cpu_retry() {
    let folder = tempfile::tempdir().unwrap();
    let probe = folder.path().join("lost ffprobe.exe");
    let tools: media::tools::ToolPaths = serde_json::from_value(serde_json::json!({
        "ffmpeg": "", "ffprobe": probe,
    }))
    .unwrap();
    tools.run(|| {
        for missing in [true, false] {
            if !missing {
                fs::write(&probe, b"").unwrap();
            }
            let error = verify_output(
                &folder.path().join("out.mp4"),
                1.,
                0,
                0.,
                "{}",
                None,
                &mut |_| {},
            )
            .err()
            .unwrap();
            assert!(NVENC.fallback_reason(&error).is_none(), "{error:?}");
            assert!(matches!(error, RenderError::Stop(_)));
        }
    });
}
