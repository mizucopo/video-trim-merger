use super::*;
use crate::destination::Destination;
use crate::operation::CANCELLED;
use crate::render::tests::fixture;
use crate::{ExportAttempt, ExportMethod, Pending};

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

fn trimmed(folder: &Path, enabled: bool) -> Pending {
    fixture(
        &folder.join("first.mp4"),
        "",
        "640x360",
        "2025-11-19T12:00:00Z",
    );
    fixture(
        &folder.join("second.mp4"),
        ",negate",
        "320x240",
        "2025-11-20T12:00:00Z",
    );
    let (clips, warnings) = media::discover(folder).unwrap();
    let edits = serde_json::from_value(serde_json::json!([
        { "id": clips[0].id, "exclusions": [{ "start": 0.67, "end": 1.26, "kind": "manual" }] },
        { "id": clips[1].id, "exclusions": [] },
    ]))
    .unwrap();
    let plan = Plan::for_export(&clips, edits, &warnings).unwrap();
    let operation = Operation::default();
    let render = ExportMethod::prepare(&plan, &operation).unwrap();
    assert!(matches!(render, ExportMethod::Encode(_)));
    let video = render.select_video(enabled, &operation).unwrap();
    let destination = Destination::confirmed(&folder.join("result.mp4"), None).unwrap();
    Pending {
        plan,
        destination,
        render,
        use_gpu: enabled,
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
    assert_eq!(number(&probe.streams[0], "nb_frames"), Some(85.0));
    assert_eq!(probe.streams[1]["codec_name"], "aac");
    assert_eq!(
        record["outputSettings"].as_array().unwrap().last().unwrap(),
        &pending.video.description()
    );
    pending.plan.verify().unwrap();
    assert!(!pending.destination.path.exists());
    if matches!(pending.video, Video::Fallback(_)) {
        assert_eq!(output.path.parent(), Some(stage.path()));
        assert!(
            fs::read_dir(stage.path())
                .unwrap()
                .all(|entry| !entry.unwrap().path().is_dir())
        );
    }
    record
}

#[test]
#[ignore = "requires local FFmpeg; GPU is optional unless explicitly required"]
fn gpu_export_preserves_approved_timeline_and_audio() {
    let input = tempfile::tempdir().unwrap();
    let available = Video::available_encoder();
    eprintln!("GPU availability: {available:?}");
    let mut pending = trimmed(input.path(), true);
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
    let mut pending = trimmed(input.path(), false);
    assert!(matches!(pending.video, Video::Cpu));
    let baseline = verified_export(&mut pending);
    pending.use_gpu = true;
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
    let mut pending = trimmed(input.path(), false);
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
    pending.plan.verify().unwrap();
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
    let plan = Plan::for_export(&clips, edits, &warnings).unwrap();
    let operation = Operation::default();
    let render = ExportMethod::prepare(&plan, &operation).unwrap();
    assert!(matches!(render, ExportMethod::Partial(_)));
    assert!(matches!(
        render.select_video(false, &operation).unwrap(),
        Video::Cpu
    ));
    let mut pending = Pending {
        plan,
        destination: Destination::confirmed(&input.path().join("result.mp4"), None).unwrap(),
        render,
        use_gpu: true,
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
            if let Progress::GpuUnavailable { reason } = event {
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
    let original = packets(&second, None, true, None).unwrap();
    let actual = packets(&output.path, None, true, None).unwrap();
    assert_eq!(actual[0].len(), 100);
    for (source, output) in original[0].iter().zip(&actual[0][50..]) {
        assert_eq!(source.hash, output.hash);
    }
    pending.plan.verify().unwrap();
}

#[test]
#[ignore = "requires local ffprobe"]
fn missing_staged_file_is_not_a_timing_mismatch() {
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("verified.mp4");
    let result = verify_join_clock(&missing, &[1.0], false, (25, 1), None);
    assert!(matches!(result, Err(RenderError::Stop(_))));
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn copied_part_mismatch_requests_approval_without_disabling_gpu() {
    let input = tempfile::tempdir().unwrap();
    for (name, size) in [("large.mp4", "640x360"), ("small.mp4", "320x180")] {
        fixture(&input.path().join(name), "", size, "2025-11-19T12:00:00Z");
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
    let plan = Plan::for_export(&clips, edits, &warnings).unwrap();
    let operation = Operation::default();
    let render = ExportMethod::prepare(&plan, &operation).unwrap();
    let mut pending = Pending {
        plan,
        destination: Destination::confirmed(&input.path().join("result.mp4"), None).unwrap(),
        render,
        use_gpu: true,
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
    let stage = tempfile::tempdir().unwrap();
    let result = pending
        .render(stage.path(), &operation, |event| {
            assert!(!matches!(event, Progress::GpuUnavailable { .. }));
        })
        .unwrap();
    assert!(matches!(result, ExportAttempt::Retry(_)));
    assert!(matches!(pending.render, ExportMethod::Encode(_)));
}
