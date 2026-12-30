use super::*;
use crate::ExportMethod;

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn hevc_driver_failure_retries_only_the_original_cuts() {
    let input = tempfile::tempdir().unwrap();
    fixture(&input.path().join("source.mp4"), &[]);
    let mut plan = cut(input.path(), &[(1.2, 1.7)]);
    let op = Operation::default();
    let render = ExportMethod::after_copy(&mut plan, "cut".into(), &op, &mut |_| {}).unwrap();
    assert!(matches!(
        render
            .select_video(GpuMode::Enabled, &op, &mut |_| {})
            .unwrap(),
        Video::Hevc
    ));
    let pending = crate::Pending {
        plan,
        destination: crate::Destination::confirmed(&input.path().join("result.mp4"), None).unwrap(),
        render,
        gpu_mode: GpuMode::Enabled,
        video: Video::broken_hevc_encoder(),
    };
    let mut state = crate::AppState {
        pending: Some((pending, Default::default(), Default::default())),
        ..Default::default()
    };
    let mut retries = 0;
    let result = state
        .export_video(&op, false, true, |p| {
            if matches!(
                p,
                Progress::Step {
                    label: "CPUへの切り替えを準備中",
                    ..
                }
            ) {
                retries += 1;
            }
        })
        .unwrap();
    let crate::ExportResult::Saved {
        path,
        record,
        video_processing,
        ..
    } = result
    else {
        panic!("the CPU retry must keep the HEVC plan");
    };
    assert_eq!(retries, 1);
    assert!(video_processing.contains("libx265") && !video_processing.contains("libx264"));
    assert_eq!(
        serde_json::from_str::<Value>(&record).unwrap()["mode"],
        "partialReencode"
    );
    assert_eq!(
        media::probe(&path).unwrap().streams[0]["codec_name"],
        "hevc"
    );
    verify_audio(&path, 0.5, 199 * 960);
}

#[test]
#[ignore = "set VIDEO_TRIM_TEST_REQUIRE_HEVC_NVENC=1 on a Windows NVENC host"]
fn hevc_nvenc_export_matches_source_pixels_and_cpu_audio() {
    if std::env::var("VIDEO_TRIM_TEST_REQUIRE_HEVC_NVENC").as_deref() != Ok("1") {
        return;
    }
    let input = tempfile::tempdir().unwrap();
    let source = input.path().join("source.mp4");
    media::run(output_command().unwrap().args([
        "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=25:duration=4.48",
        "-itsoffset", "0.021333", "-f", "lavfi", "-i", "sine=frequency=530:sample_rate=48000:duration=4.48",
        "-c:v", "libx265", "-preset", "ultrafast", "-x265-params",
        "pools=3:frame-threads=2:log-level=error:open-gop=0:bframes=0:scenecut=0:keyint=80:colorprim=bt709:transfer=bt709:colormatrix=bt709",
        "-c:a", "aac", "-ac", "2", "-tag:v", "hvc1", "-use_editlist", "0",
    ]).arg(&source)).unwrap();
    let original = fs::read(&source).unwrap();
    let packets = packet_tracks(&source, &[Some(0)], true, None).unwrap();
    assert!(packets[0][80].key);
    let save = |mode: GpuMode, name: &str, inject_loss: bool| {
        let output = tempfile::tempdir().unwrap();
        let mut plan = cut(input.path(), &[(0.32, 0.64)]);
        let op = Operation::default();
        let timer = std::time::Instant::now();
        let render = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
        let video = render.select_video(mode, &op, &mut |_| {}).unwrap();
        assert!(matches!(video, Video::Copy));
        let pending = crate::Pending {
            plan,
            destination: crate::Destination::confirmed(&output.path().join("result.mp4"), None)
                .unwrap(),
            render,
            gpu_mode: mode,
            video,
        };
        let log = timing::Log::new(Some(output.path()));
        let mut state = crate::AppState {
            pending: Some((pending, Default::default(), log)),
            ..Default::default()
        };
        let crate::ExportResult::Retry { retry, .. } =
            state.export_video(&op, false, false, |_| {}).unwrap()
        else {
            panic!("expected a partial approval")
        };
        assert!(retry.is_partial_reencode(), "{}", retry.reason);
        let selected = &mut state.pending.as_mut().unwrap().0.video;
        assert_eq!(selected.encoder_name(), name, "{selected:?}");
        assert!(retry.changes.iter().any(|line| line.contains(name)));
        if inject_loss {
            *selected = Video::lossy_hevc_encoder();
        }
        let mut compared = false;
        let result = state
            .export_video(&Operation::default(), false, true, |p| {
                compared |= matches!(
                    p,
                    Progress::Step {
                        label: "切り口の画素を照合中",
                        ..
                    }
                );
            })
            .unwrap();
        eprintln!(
            "{name} (loss injected: {inject_loss}) prepare + export: {:?}",
            timer.elapsed()
        );
        let trace = fs::read_to_string(output.path().join("export-timing.log")).unwrap();
        for line in trace.lines().filter(|s| s.starts_with("stage=splice ")) {
            eprintln!("{line}");
        }
        let crate::ExportResult::Saved {
            path,
            record,
            video_processing,
            ..
        } = result
        else {
            panic!("save failed")
        };
        assert_eq!(compared, name == "hevc_nvenc");
        let saved = if inject_loss { "libx265" } else { name };
        assert!(video_processing.contains(saved), "{video_processing}");
        assert!(trace.contains(&format!("stage=splice method={name}")));
        assert!(trace.contains(&format!("stage=splice method={saved}")));
        assert_eq!(
            trace.matches("stage=render_attempt").count(),
            if inject_loss { 3 } else { 2 }
        );
        assert_eq!(
            serde_json::from_str::<Value>(&record).unwrap()["mode"],
            "partialReencode"
        );
        let probe = media::probe(&path).unwrap();
        assert!(splice::matches(
            &media::probe(&source).unwrap().streams[0],
            &probe.streams[0]
        ));
        let actual = packet_tracks(&path, &[Some(0), Some(1)], true, None).unwrap();
        assert_eq!(actual[0].len(), 104);
        for (i, frame) in actual[0].iter().enumerate() {
            assert!((frame.pts - i as f64 / 25.).abs() < TICK);
            if !(8..72).contains(&i) && !frame.key {
                assert_eq!(frame.hash, packets[0][if i < 8 { i } else { i + 8 }].hash);
            }
        }
        if saved == "hevc_nvenc" {
            let digest = |path: &Path, filter: &str| {
                media::run(output_command().unwrap().arg("-i").arg(path).args([
                    "-map",
                    "0:v:0",
                    "-vf",
                    filter,
                    "-fps_mode",
                    "passthrough",
                    "-f",
                    "hash",
                    "-hash",
                    "sha256",
                    "-",
                ]))
                .unwrap()
            };
            let hash = digest(&path, "null");
            eprintln!("kept pixels: {}", String::from_utf8_lossy(&hash));
            assert_eq!(hash, digest(&source, "select='not(between(n,8,15))'"));
        }
        assert_eq!(fs::read(&source).unwrap(), original);
        (verify_audio(&path, 0.32, 104 * 1920), actual)
    };
    let (cpu, a) = save(GpuMode::Off, "libx265", false);
    let (gpu, b) = save(GpuMode::Enabled, "hevc_nvenc", false);
    assert!(cpu == gpu);
    verify_packets(&a[1], &b[1], 0.).unwrap();
    verify_packets(&a[0][..8], &b[0][..8], 0.).unwrap();
    verify_packets(&a[0][72..], &b[0][72..], 0.).unwrap();
    let (retry, c) = save(GpuMode::Enabled, "hevc_nvenc", true);
    assert!(cpu == retry);
    verify_packets(&a[0][..8], &c[0][..8], 0.).unwrap();
    verify_packets(&a[0][72..], &c[0][72..], 0.).unwrap();
}

fn fixture(path: &Path, broken: &[usize]) {
    media::run(
        output_command()
            .unwrap()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x96:rate=50:duration=4.48",
                // Account for AAC encoder delay without an edit list.
                "-itsoffset",
                "0.021333",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=530:sample_rate=48000:duration=4.48",
                "-c:v",
                "libx265",
                "-x265-params",
                "log-level=error:open-gop=0:bframes=0:keyint=16:scenecut=0",
                "-c:a",
                "aac",
                "-ac",
                "2",
                "-tag:v",
                "hvc1",
                "-use_editlist",
                "0",
            ])
            .arg(path),
    )
    .unwrap();
    let mut bytes = fs::read(path).unwrap();
    let table = bytes.windows(4).rposition(|w| w == b"stsz").unwrap() + 16;
    for index in broken {
        bytes[table + 4 * index..table + 4 * index + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    }
    fs::write(path, bytes).unwrap();
}

fn cut(folder: &Path, exclusions: &[(f64, f64)]) -> Plan {
    let (clips, warnings) = media::discover(folder).unwrap();
    assert!(warnings.is_empty());
    let ranges = exclusions
        .iter()
        .map(|&(start, end)| serde_json::json!({"start":start,"end":end,"kind":"manual"}))
        .collect::<Vec<_>>();
    let requests =
        serde_json::from_value(serde_json::json!([{"id":clips[0].id,"exclusions":ranges}]))
            .unwrap();
    Plan::for_export(&clips, requests, &[]).unwrap()
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn preserves_hevc_and_recovers_original_aac_after_a_bad_size() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mp4");
    fixture(&path, &[140]);
    let original = fs::read(&path).unwrap();
    let mut plan = cut(input.path(), &[(1.2, 1.7)]);
    let op = Operation::default();
    let partial = Partial::new(&mut plan, "cut".into(), Some(&op), &mut |_| {}).unwrap();
    let approval = partial.approval.as_ref().unwrap();
    assert_eq!(approval.silenced_ranges, 0);
    assert!(
        approval
            .changes
            .iter()
            .any(|line| line.contains("1.700000 ～ 1.920000"))
    );
    assert!(approval.changes.iter().any(|line| line.contains("回収")));
    let video = Video::select(GpuMode::Enabled, partial.target(), &op, &mut |_| {}).unwrap();
    assert!(matches!(video, Video::Hevc));
    let folder = tempfile::tempdir().unwrap();
    let rendered = partial
        .render(&plan, folder.path(), &video, None, |_| {})
        .unwrap();
    let output = media::probe(&rendered.path).unwrap();
    let stream = &output.streams[0];
    assert_eq!(stream["codec_name"], "hevc");
    assert_eq!(stream["avg_frame_rate"], "50/1");
    assert_eq!(stream["width"], 160);
    assert_eq!(stream["height"], 96);
    let packets = packet_tracks(&rendered.path, &[Some(0), Some(1)], true, None).unwrap();
    let source = &partial.inputs[0].packets[0];
    assert_eq!(packets[0].len(), 199);
    for (index, p) in packets[0].iter().enumerate() {
        assert!((p.pts - index as f64 / 50.0).abs() < TICK);
        let orig = if index < 60 { index } else { index + 25 };
        if !(60..71).contains(&index) && !p.key {
            assert_eq!(p.hash, source[orig].hash);
        }
    }
    let pcm = verify_audio(&rendered.path, 0.5, 199 * 960);
    // The first recovered frame needs overlap from the preceding AAC frame.
    let start = 140 * 1024 - 24000;
    let frame = &pcm.as_chunks::<2>().0[start..start + 1024];
    let error = frame
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let t = (139 * 1024 + i) as f64 / 48000.;
            let original = 2895. * (std::f64::consts::TAU * 530. * t).sin();
            (original - f64::from(i16::from_le_bytes(*s))).powi(2)
        })
        .sum::<f64>();
    let rms = (error / 1024.).sqrt();
    assert!(rms < 400., "recovery boundary RMS error {rms}");
    assert_eq!(fs::read(path).unwrap(), original);
    plan.verify(|_, _| {}).unwrap();
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn excluded_damage_allows_copy_but_ambiguous_retained_audio_blocks_approval() {
    let input = tempfile::tempdir().unwrap();
    fixture(&input.path().join("source.mp4"), &[140, 160]);
    let mut plan = cut(input.path(), &[(2.34, 4.48)]);
    let partial = Partial::new(&mut plan, "cut".into(), None, &mut |_| {}).unwrap();
    assert!(partial.target().is_none());
    assert!(partial.inputs[0].suffix.is_none());
    let folder = tempfile::tempdir().unwrap();
    partial
        .render(&plan, folder.path(), &Video::Copy, None, |_| {})
        .unwrap();
    let mut plan = cut(input.path(), &[(1.2, 1.7)]);
    let next =
        ExportMethod::after_copy(&mut plan, "cut".into(), &Operation::default(), &mut |_| {})
            .unwrap();
    assert!(matches!(next, ExportMethod::Encode(_)));
    assert!(next.approval().unwrap().reason.contains("音声"));
    let approval = serde_json::to_value(next.approval().unwrap()).unwrap();
    assert_eq!(approval["unverifiedAudioSources"], serde_json::json!([1]));
    let stage = tempfile::tempdir().unwrap();
    assert!(matches!(
        next.render(
            &plan,
            stage.path(),
            &Video::Cpu,
            &Operation::default(),
            |_| {}
        ),
        Err(RenderError::Stop(_))
    ));
    assert!(stage.path().read_dir().unwrap().next().is_none());

    // The blocked source keeps its on-screen number even after skipping an entire clip.
    let source = input.path().join("source.mp4");
    fs::copy(&source, input.path().join("skipped.mp4")).unwrap();
    let (clips, _) = media::discover(input.path()).unwrap();
    let skipped = clips.iter().find(|c| c.path != source).unwrap();
    let damaged = clips.iter().find(|c| c.path == source).unwrap();
    let edits = serde_json::from_value(serde_json::json!([
        {"id":skipped.id,"exclusions":[{"start":0.0,"end":skipped.duration,"kind":"manual"}]},
        {"id":damaged.id,"exclusions":[{"start":1.2,"end":1.7,"kind":"manual"}]}
    ]))
    .unwrap();
    let plan = Plan::for_export(&clips, edits, &[]).unwrap();
    let full = Encode::new(&plan, "cut".into(), None, &mut |_| {}).unwrap();
    assert!(full.approval.blocked());
    assert_eq!(full.approval.unverified_audio_sources, [2]);
}

#[test]
#[ignore = "requires local FFmpeg with HEVC, H.264 and AAC encoders"]
fn wider_conversion_keeps_verified_audio_when_a_cut_is_between_frames() {
    let input = tempfile::tempdir().unwrap();
    fixture(&input.path().join("source.mp4"), &[140]);
    let mut plan = cut(input.path(), &[(1.207, 1.707)]);
    let op = Operation::default();
    exclude_bad_video(&mut plan, &op, &mut |_| {}).unwrap();
    let method = ExportMethod::full(&plan, "HEVC の全体変換".into(), &op, &mut |_| {}).unwrap();
    let approval = method.approval().unwrap();
    assert_eq!(approval.kind, "full");
    assert!(approval.reason.contains("HEVC"));
    assert!(approval.changes.iter().any(|s| s.contains("回収")));
    let stage = tempfile::tempdir().unwrap();
    let rendered = method
        .render(&plan, stage.path(), &Video::Cpu, &op, |_| {})
        .unwrap();
    let audio = media::run(
        output_command()
            .unwrap()
            .args(["-ss", "3.3", "-i"])
            .arg(rendered.path)
            .args(["-map", "0:a:0", "-ac", "1", "-f", "s16le", "-"]),
    )
    .unwrap();
    assert!(
        audio
            .as_chunks::<2>()
            .0
            .iter()
            .any(|s| i16::from_le_bytes(*s).unsigned_abs() > 1000)
    );
    plan.verify(|_, _| {}).unwrap();
}

fn verify_audio(path: &Path, removed: f64, expected_samples: usize) -> Vec<u8> {
    let output = media::probe(path).unwrap();
    let packets = packet_tracks(path, &[Some(0), Some(1)], false, None).unwrap();
    let audio = media::run(
        output_command()
            .unwrap()
            .arg("-i")
            .arg(path)
            .args(["-map", "0:a:0", "-ac", "1", "-f", "s16le", "-"]),
    )
    .unwrap();
    // 8.1 can return the complete final AAC frame when decoding to raw PCM.
    // Only the tail may carry padding, never an interior packet.
    assert_eq!(
        number(&output.streams[1], "duration_ts"),
        Some(expected_samples as f64)
    );
    assert!(
        packets[1]
            .iter()
            .rev()
            .skip(1)
            .all(|packet| (packet.length * 48000.).round() == 1024.)
    );
    // Check the phase on the original clock after the cut and the damaged packet.
    let samples = &audio.as_chunks::<2>().0[3 * 48000..3 * 48000 + 24000];
    let score = samples
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let time = 3.0 + removed + (i as f64 - 1024.0) / 48000.;
            f64::from(i16::from_le_bytes(*s)) * (std::f64::consts::TAU * 530. * time).sin()
        })
        .sum::<f64>()
        / samples.len() as f64;
    assert!(score > 900., "tone correlation {score}");
    audio
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn never_inserts_aac_padding_before_a_copyable_section() {
    let input = tempfile::tempdir().unwrap();
    fixture(&input.path().join("source.mp4"), &[]);
    // The second section starts on both a video key and an AAC boundary.
    // The first one ends 256 samples into an AAC frame.
    let mut plan = cut(input.path(), &[(1.2, 1.92)]);
    let partial = Partial::new(&mut plan, "cut".into(), None, &mut |_| {}).unwrap();
    assert!(partial.target().is_none());
    let folder = tempfile::tempdir().unwrap();
    let output = partial
        .render(&plan, folder.path(), &Video::Copy, None, |_| {})
        .unwrap();
    verify_audio(&output.path, 0.72, 188 * 960);
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn a_missing_aac_frame_is_silent_without_shifting_later_audio() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("gap.mp4");
    media::run(
        output_command()
            .unwrap()
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=s=160x96:r=25:d=4",
                "-f",
                "lavfi",
                "-i",
                "sine=r=48000:d=4",
                "-af",
                r"aselect=not(eq(n\,140))",
                "-c:a",
                "aac",
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-g",
                "10",
            ])
            .arg(&path),
    )
    .unwrap();
    let mut plan = cut(input.path(), &[(0.4, 0.8)]);
    let audio = packet_tracks(&path, &[Some(1)], false, None).unwrap();
    assert!(audio[0].iter().any(|p| p.length > 0.04));
    let op = Operation::default();
    let method = ExportMethod::after_copy(&mut plan, "cut".into(), &op, &mut |_| {}).unwrap();
    assert_eq!(method.approval().unwrap().silenced_ranges, 1);
    assert!(
        method
            .approval()
            .unwrap()
            .changes
            .iter()
            .any(|s| s.contains("無音"))
    );
    let stage = tempfile::tempdir().unwrap();
    let video = method.select_video(GpuMode::Off, &op, &mut |_| {}).unwrap();
    let rendered = method
        .render(&plan, stage.path(), &video, &op, |_| {})
        .unwrap();
    let pcm = media::run(
        output_command()
            .unwrap()
            .arg("-i")
            .arg(&rendered.path)
            .args(["-map", "0:a:0", "-ac", "1", "-f", "s16le", "-"]),
    )
    .unwrap();
    let samples = pcm.as_chunks::<2>().0;
    let missing = audio[0].iter().find(|p| p.length > 0.04).unwrap();
    let start = round_to_samples(missing.pts - 0.4) as usize + 1024;
    let peak = |range: std::ops::Range<usize>| {
        samples[range]
            .iter()
            .map(|s| i16::from_le_bytes(*s).unsigned_abs())
            .max()
            .unwrap()
    };
    assert!(peak(start - 2048..start - 1024) > 2000);
    assert!(peak(start + 256..start + 768) < 300);
    assert!(peak(start + 2048..start + 3072) > 2000);
    assert_eq!(
        packet_tracks(&rendered.path, &[Some(0)], false, None).unwrap()[0].len(),
        90
    );
    let mut trimmed = cut(input.path(), &[(2.0, 4.0)]);
    let result = Partial::new(&mut trimmed, "cut".into(), None, &mut |_| {}).unwrap();
    assert!(result.target().is_none());
}

fn break_packet(path: &Path, track: usize, indices: std::ops::Range<usize>) {
    let packets = packet_tracks(path, &[Some(track)], false, None).unwrap();
    let mut bytes = fs::read(path).unwrap();
    for packet in &packets[0][indices] {
        let (pos, size) = packet.location.unwrap();
        bytes[pos as usize..pos as usize + size].fill(0xff);
    }
    fs::write(path, bytes).unwrap();
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn preserves_good_frames_and_removes_unreadable_video_with_or_without_audio() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mp4");
    fixture(&path, &[]);
    // Lose one reference and its dependants, then a tail with both streams damaged.
    break_packet(&path, 0, 60..61);
    break_packet(&path, 0, 218..224);
    break_packet(&path, 1, 205..210);
    let original = fs::read(&path).unwrap();
    let mut plan = cut(input.path(), &[(0.32, 0.64)]);
    let op = Operation::default();
    let method = ExportMethod::after_copy(&mut plan, "cut".into(), &op, &mut |_| {}).unwrap();
    let expected = [
        Span {
            start: 0.,
            end: 0.32,
        },
        Span {
            start: 0.64,
            end: 1.2,
        },
        Span {
            start: 1.28,
            end: 4.36,
        },
    ];
    assert_eq!(plan.edits[0].kept, expected);
    assert!((plan.duration - 3.96).abs() < 1e-6);
    let summary = serde_json::to_value(method.approval().unwrap()).unwrap();
    assert_eq!(summary["excludedRanges"], 2);
    assert_eq!(summary["silencedRanges"], 0);
    assert_eq!(summary["unverifiedAudioSources"], serde_json::json!([]));
    let changes = &method.approval().unwrap().changes;
    assert_eq!(
        changes
            .iter()
            .filter(|line| line.contains("自動除外"))
            .count(),
        2
    );
    let stage = tempfile::tempdir().unwrap();
    let output = method
        .render(&plan, stage.path(), &Video::Copy, &op, |_| {})
        .unwrap();
    let record: Value = serde_json::from_str(&output.record).unwrap();
    assert_eq!(record["excluded"][0]["ranges"][1]["kind"], "corruptVideo");
    assert_eq!(record["adopted"][2]["sourceRange"]["start"], 1.28);
    let packets = packet_tracks(&output.path, &[Some(0)], true, None).unwrap();
    let source = packet_tracks(&path, &[Some(0)], true, None).unwrap();
    assert_eq!(packets[0].len(), 198);
    assert_eq!(packets[0][43].hash, source[0][59].hash);
    assert_eq!(packets[0][44].hash, source[0][64].hash);
    assert_eq!(packets[0][197].hash, source[0][217].hash);
    verify_audio(&output.path, 0.4, 198 * 960);
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
#[ignore = "requires local FFmpeg with HEVC, H.264 and AAC encoders"]
fn wider_conversion_does_not_decode_excluded_damage() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mp4");
    fixture(&path, &[]);
    break_packet(&path, 0, 60..64);
    break_packet(&path, 0, 218..224);
    let mut plan = cut(input.path(), &[(0.307, 0.627), (1.21, 1.24)]);
    let op = Operation::default();
    exclude_bad_video(&mut plan, &op, &mut |_| {}).unwrap();
    let method = ExportMethod::full(&plan, "HEVC の全体変換".into(), &op, &mut |_| {}).unwrap();
    assert_eq!(method.approval().unwrap().kind, "full");
    assert_eq!(method.approval().unwrap().excluded_ranges, 3);
    assert!((plan.duration - 3.96).abs() < 1e-6);
    let stage = tempfile::tempdir().unwrap();
    let output = method
        .render(&plan, stage.path(), &Video::Cpu, &op, |_| {})
        .unwrap();
    assert_eq!(
        packet_tracks(&output.path, &[Some(0)], false, None).unwrap()[0].len(),
        198
    );
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn refuses_to_export_if_all_retained_video_is_bad() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mp4");
    fixture(&path, &[]);
    break_packet(&path, 0, 218..224);
    let mut plan = cut(input.path(), &[(0., 4.36)]);
    assert!(
        ExportMethod::after_copy(&mut plan, "cut".into(), &Operation::default(), &mut |_| {})
            .is_err()
    );
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn automatic_exclusions_alone_do_not_require_reencoding() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mp4");
    fixture(&path, &[]);
    break_packet(&path, 0, 48..64);
    let mut plan = cut(input.path(), &[(0.32, 0.64)]);
    let op = Operation::default();
    let render = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
    assert!(matches!(render, ExportMethod::Copy));
    let mut pending = crate::Pending {
        plan,
        destination: crate::destination::Destination::confirmed(
            &input.path().join("output.mp4"),
            None,
        )
        .unwrap(),
        render,
        video: Video::Copy,
        gpu_mode: GpuMode::Off,
    };
    let attempt = tempfile::tempdir().unwrap();
    let crate::ExportAttempt::Retry(approval) =
        pending.render(attempt.path(), &op, |_| {}).unwrap()
    else {
        panic!("damaged frames require approval before exclusion");
    };
    assert_eq!(approval.kind, "exclude");
    assert_eq!(approval.excluded_ranges, 1);
    let stage = tempfile::tempdir().unwrap();
    let crate::ExportAttempt::Rendered(output) = pending
        .render(stage.path(), &Operation::default(), |_| {})
        .unwrap()
    else {
        panic!("remaining packets should be copyable");
    };
    let record: Value = serde_json::from_str(&output.record).unwrap();
    assert_eq!(record["mode"], "streamCopy");
    assert_eq!(record["excluded"][0]["ranges"][1]["start"], 0.96);
    assert_eq!(record["excluded"][0]["ranges"][1]["end"], 1.28);
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn fractional_rate_damaged_tail_does_not_leave_a_sub_frame_sliver() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mp4");
    media::run(
        output_command()
            .unwrap()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x96:r=30000/1001:d=2",
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-g",
                "10",
                "-frames:v",
                "58",
            ])
            .arg(&path),
    )
    .unwrap();
    break_packet(&path, 0, 56..58);
    let mut plan = cut(input.path(), &[(0., 10010. / 30000.)]);
    let op = Operation::default();
    let method = ExportMethod::after_copy(&mut plan, "cut".into(), &op, &mut |_| {}).unwrap();
    assert_eq!(plan.edits[0].kept.len(), 1);
    assert_eq!(method.approval().unwrap().kind, "exclude");
    let stage = tempfile::tempdir().unwrap();
    let output = method
        .render(&plan, stage.path(), &Video::Copy, &op, |_| {})
        .unwrap();
    assert_eq!(
        packet_tracks(&output.path, &[Some(0)], false, None).unwrap()[0].len(),
        46
    );
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn matroska_millisecond_rounding_does_not_block_an_ordinary_cut() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mkv");
    media::run(
        output_command()
            .unwrap()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x96:r=25:d=3",
                "-f",
                "lavfi",
                "-i",
                "sine=r=48000:d=3",
                "-c:v",
                "libx264",
                "-c:a",
                "aac",
            ])
            .arg(&path),
    )
    .unwrap();
    let mut plan = cut(input.path(), &[(0.612, 1.421)]);
    assert_eq!(plan.edits[0].clip.audio().unwrap()["time_base"], "1/1000");
    let op = Operation::default();
    let method = ExportMethod::after_copy(&mut plan, "cut".into(), &op, &mut |_| {}).unwrap();
    assert_eq!(method.approval().unwrap().kind, "full");
    let stage = tempfile::tempdir().unwrap();
    let output = method
        .render(&plan, stage.path(), &Video::Cpu, &op, |_| {})
        .unwrap();
    assert_eq!(
        media::probe(&output.path).unwrap().streams[1]["codec_name"],
        "aac"
    );
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn padding_at_a_cut_cannot_shift_a_different_source() {
    let input = tempfile::tempdir().unwrap();
    fixture(&input.path().join("a.mp4"), &[]);
    fixture(&input.path().join("b.mp4"), &[]);
    let (clips, _) = media::discover(input.path()).unwrap();
    let edits = serde_json::from_value(serde_json::json!([
        {"id":clips[0].id,"exclusions":[{"start":1.2,"end":4.48,"kind":"manual"}]},
        {"id":clips[1].id,"exclusions":[]}
    ]))
    .unwrap();
    let mut plan = Plan::for_export(&clips, edits, &[]).unwrap();
    let partial = Partial::new(&mut plan, "cut".into(), None, &mut |_| {}).unwrap();
    assert!(partial.continuous(0));
    let stage = tempfile::tempdir().unwrap();
    let result = partial
        .render(&plan, stage.path(), &Video::Copy, None, |_| {})
        .unwrap();
    verify_audio(&result.path, -1.2, 284 * 960);
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn copy_verification_catches_decoder_that_skips_pictures_without_failing() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mp4");
    fixture(&path, &[]);
    let packets = packet_tracks(&path, &[Some(0)], false, None).unwrap();
    let (pos, len) = packets[0][79].location.unwrap();
    let mut bytes = fs::read(&path).unwrap();
    // Keep the length prefix. The decoder can silently drop the rest of
    // the GOP and return status 0 even under -xerror.
    bytes[pos as usize + 4..pos as usize + len].fill(0xff);
    fs::write(&path, bytes).unwrap();
    let mut plan = cut(input.path(), &[(0.32, 0.64)]);
    let op = Operation::default();
    let method = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
    assert!(matches!(method, ExportMethod::Copy));
    let stage = tempfile::tempdir().unwrap();
    assert!(matches!(
        method.render(&plan, stage.path(), &Video::Copy, &op, |_| {}),
        Err(RenderError::Invalid(_))
    ));
    let next = ExportMethod::after_copy(&mut plan, "cut".into(), &op, &mut |_| {}).unwrap();
    assert!(
        next.approval()
            .unwrap()
            .changes
            .iter()
            .any(|change| change.contains("自動除外"))
    );
    assert_eq!(plan.edits[0].kept[1].end, 1.58);
    assert_eq!(plan.edits[0].kept[2].start, 1.60);
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn between_frame_trim_keeps_hevc_and_recovers_the_audio_on_the_actual_cut_clock() {
    let input = tempfile::tempdir().unwrap();
    let path = input.path().join("source.mp4");
    fixture(&path, &[140]);
    let mut plan = cut(input.path(), &[(1.207, 1.707)]);
    let op = Operation::default();
    let method = ExportMethod::after_copy(&mut plan, "cut".into(), &op, &mut |_| {}).unwrap();
    let approval = method.approval().unwrap();
    assert_eq!(approval.kind, "partial", "{}", approval.reason);
    assert!(
        approval
            .changes
            .iter()
            .any(|s| s.contains("1.720000 ～ 1.920000"))
    );
    assert!(approval.changes.iter().any(|s| s.contains("回収")));
    let video = method.select_video(GpuMode::Off, &op, &mut |_| {}).unwrap();
    assert!(matches!(video, Video::Hevc));
    let stage = tempfile::tempdir().unwrap();
    let rendered = method
        .render(&plan, stage.path(), &video, &op, |_| {})
        .unwrap();
    let record: Value = serde_json::from_str(&rendered.record).unwrap();
    assert_eq!(record["adopted"][0]["sourceRange"]["end"], 1.2);
    assert_eq!(record["adopted"][1]["sourceRange"]["start"], 1.72);
    assert_eq!(record["excluded"][0]["ranges"][1]["start"], 1.207);
    assert_eq!(record["excluded"][0]["ranges"][1]["end"], 1.707);
    verify_audio(&rendered.path, 0.52, 198 * 960);
    let source = packet_tracks(&path, &[Some(0)], true, None).unwrap();
    let out = packet_tracks(&rendered.path, &[Some(0)], true, None).unwrap();
    assert_eq!(out[0].len(), 198);
    for (i, p) in out[0].iter().enumerate() {
        if !(60..70).contains(&i) && !p.key {
            assert_eq!(p.hash, source[0][if i < 60 { i } else { i + 26 }].hash);
        }
    }
}

fn video_only(path: &Path, codec: &str, size: &str, fps: u32) {
    let mut command = output_command().unwrap();
    command.args([
        "-f",
        "lavfi",
        "-i",
        &format!("testsrc2=s={size}:r={fps}:d=4"),
        "-c:v",
        codec,
        "-bf",
        "0",
        "-g",
        "25",
    ]);
    if codec == "libx265" {
        command.args([
            "-x265-params",
            "log-level=error:open-gop=0:bframes=0:keyint=25:scenecut=0",
            "-tag:v",
            "hvc1",
        ]);
    }
    media::run(command.arg(path)).unwrap();
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and H.264 encoders"]
fn merge_preserves_larger_hevc_in_either_order_after_individual_trim_and_repair() {
    let input = tempfile::tempdir().unwrap();
    let small = input.path().join("small.mp4");
    let large = input.path().join("large.mp4");
    video_only(&small, "libx264", "160x96", 25);
    video_only(&large, "libx265", "320x192", 25);
    break_packet(&large, 0, 70..75);
    let source = packet_tracks(&large, &[Some(0)], true, None).unwrap();
    let (clips, _) = media::discover(input.path()).unwrap();
    let id = |name| clips.iter().find(|c| c.name == name).unwrap().id;
    for high_first in [false, true] {
        let mut edits = vec![
            serde_json::json!({"id":id("small.mp4"),"exclusions":[{"start":0.,"end":1.,"kind":"manual"}]}),
            serde_json::json!({"id":id("large.mp4"),"exclusions":[{"start":0.61,"end":1.39,"kind":"manual"}]}),
        ];
        if high_first {
            edits.reverse();
        }
        let mut plan = Plan::for_export(
            &clips,
            serde_json::from_value(Value::Array(edits)).unwrap(),
            &[],
        )
        .unwrap();
        let op = Operation::default();
        let method = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
        let approval = method.approval().unwrap();
        assert_eq!(approval.kind, "partial", "{}", approval.reason);
        assert!(
            approval
                .changes
                .iter()
                .any(|s| s.contains("small.mp4") && s.contains("320 × 192"))
        );
        assert!(
            approval
                .changes
                .iter()
                .any(|s| s.contains("large.mp4") && s.contains("1.400000 ～ 2.000000"))
        );
        assert!(approval.changes.iter().any(|s| s.contains("自動除外")));
        let video = method.select_video(GpuMode::Off, &op, &mut |_| {}).unwrap();
        let stage = tempfile::tempdir().unwrap();
        let output = method
            .render(&plan, stage.path(), &video, &op, |_| {})
            .unwrap();
        let probe = media::probe(&output.path).unwrap();
        assert_eq!(probe.streams[0]["width"], 320);
        assert_eq!(probe.streams[0]["codec_name"], "hevc");
        let packets = packet_tracks(&output.path, &[Some(0)], true, None).unwrap();
        let offset = if high_first { 0 } else { 75 };
        assert_eq!(packets[0].len(), 150);
        for (n, i) in (0..15).chain(35..70).chain(75..100).enumerate() {
            if !(35..50).contains(&i) && !source[0][i].key {
                assert_eq!(source[0][i].hash, packets[0][n + offset].hash);
            }
        }
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 encoder"]
fn h264_cuts_resume_copying_at_the_next_key() {
    let input = tempfile::tempdir().unwrap();
    let source = input.path().join("in.mp4");
    video_only(&source, "libx264", "160x96", 25);
    let mut plan = cut(input.path(), &[(0.61, 1.39)]);
    let op = Operation::default();
    let method = ExportMethod::after_copy(&mut plan, "cut".into(), &op, &mut |_| {}).unwrap();
    assert_eq!(method.approval().unwrap().kind, "partial");
    let video = method.select_video(GpuMode::Off, &op, &mut |_| {}).unwrap();
    let stage = tempfile::tempdir().unwrap();
    let output = method
        .render(&plan, stage.path(), &video, &op, |_| {})
        .unwrap();
    let before = packet_tracks(&source, &[Some(0)], true, None).unwrap();
    let after = packet_tracks(&output.path, &[Some(0)], true, None).unwrap();
    assert_eq!(after[0].len(), 80);
    for i in 50..100 {
        if !before[0][i].key {
            assert_eq!(before[0][i].hash, after[0][i - 20].hash);
        }
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn approval_omits_missing_samples_trimmed_by_the_output_frame_clock() {
    let input = tempfile::tempdir().unwrap();
    // 27 frames at 25 fps become 32 frames at 30 fps. The last 8 ms of
    // missing audio fall outside the 1.0667 s actually used for this part.
    mixed_fps_clips(input.path(), 1.072);
    let (clips, _) = media::discover(input.path()).unwrap();
    let id = |name| clips.iter().find(|c| c.name == name).unwrap().id;
    let edits = serde_json::from_value(serde_json::json!([
        {"id":id("slow.mp4"),"exclusions":[{"start":1.08,"end":2.0,"kind":"manual"}]},
        {"id":id("fast.mp4"),"exclusions":[]}
    ]))
    .unwrap();
    let mut plan = Plan::for_export(&clips, edits, &[]).unwrap();
    let partial = Partial::new(&mut plan, "test".into(), None, &mut |_| {}).unwrap();
    assert_eq!(partial.approval.unwrap().silenced_ranges, 0);
    let full = Encode::new(&plan, "test".into(), None, &mut |_| {}).unwrap();
    assert!(!full.approval.blocked());
    assert_eq!(full.approval.silenced_ranges, 0);
}

fn mixed_fps_clips(folder: &Path, slow_audio: f64) {
    for (name, fps, hz, duration) in [
        ("slow.mp4", 25, 500, slow_audio),
        ("fast.mp4", 30, 1000, 2.),
    ] {
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=size=160x96:rate={fps}:duration=2"),
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency={hz}:sample_rate=48000:duration={duration}"),
                    "-c:v",
                    "libx264",
                    "-bf",
                    "0",
                    "-g",
                    "25",
                    "-c:a",
                    "aac",
                ])
                .arg(folder.join(name)),
        )
        .unwrap();
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn faster_clip_sets_the_equal_resolution_merge_clock_without_shifting_its_audio() {
    let input = tempfile::tempdir().unwrap();
    mixed_fps_clips(input.path(), 2.);
    let (clips, _) = media::discover(input.path()).unwrap();
    let id = |name| clips.iter().find(|c| c.name == name).unwrap().id;
    let mut plan = Plan::for_export(
        &clips,
        serde_json::from_value(serde_json::json!([
            {"id":id("slow.mp4"),"exclusions":[{"start":1.12,"end":2.0,"kind":"manual"}]},
            {"id":id("fast.mp4"),"exclusions":[]}
        ]))
        .unwrap(),
        &[],
    )
    .unwrap();
    let op = Operation::default();
    let method = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
    let approval = method.approval().unwrap();
    assert_eq!(approval.kind, "partial", "{}", approval.reason);
    let stage = tempfile::tempdir().unwrap();
    let video = method.select_video(GpuMode::Off, &op, &mut |_| {}).unwrap();
    let out = method
        .render(&plan, stage.path(), &video, &op, |_| {})
        .unwrap();
    let probe = media::probe(&out.path).unwrap();
    assert_eq!(probe.streams[0]["avg_frame_rate"], "30/1");
    let after = packet_tracks(&out.path, &[Some(0)], true, None).unwrap();
    let before = packet_tracks(&input.path().join("fast.mp4"), &[Some(0)], true, None).unwrap();
    // The second tone must start on the rounded picture join, including
    // the silence that fills the last fraction of the previous frame.
    let audio = media::run(
        output_command()
            .unwrap()
            .arg("-i")
            .arg(&out.path)
            .args(["-map", "0:a:0", "-ac", "1", "-f", "s16le", "-"]),
    )
    .unwrap();
    let join = 34 * 48000 / 30;
    let samples = audio.as_chunks::<2>().0;
    let energy = |samples: &[[u8; 2]]| {
        samples
            .iter()
            .map(|s| f64::from(i16::from_le_bytes(*s)).abs())
            .sum::<f64>()
            / samples.len() as f64
    };
    assert!(energy(&samples[join - 480..join - 120]) < 150.);
    assert!(energy(&samples[join + 120..join + 480]) > 1000.);
    assert_eq!(after[0].len(), 94);
    for (a, b) in after[0][34..].iter().zip(&before[0]) {
        if !b.key {
            assert_eq!(a.hash, b.hash);
        }
    }
    let record: Value = serde_json::from_str(&out.record).unwrap();
    assert!(
        (record["adopted"][1]["outputRange"]["start"]
            .as_f64()
            .unwrap()
            - 34. / 30.)
            .abs()
            < 0.000001
    );
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn whole_clip_aac_padding_never_delays_the_next_tone() {
    let input = tempfile::tempdir().unwrap();
    for (name, length, hz) in [("a.mp4", 1.16, 400), ("b.mp4", 2.2, 530)] {
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=size=160x96:rate=25:duration={length}"),
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency={hz}:sample_rate=48000:duration={length}"),
                    "-c:v",
                    "libx264",
                    "-bf",
                    "0",
                    "-g",
                    "5",
                    "-c:a",
                    "aac",
                ])
                .arg(input.path().join(name)),
        )
        .unwrap();
    }
    let (clips, _) = media::discover(input.path()).unwrap();
    let id = |name| clips.iter().find(|c| c.name == name).unwrap().id;
    let op = Operation::default();
    for trim in [false, true] {
        let exclusions = if trim {
            serde_json::json!([{"start":0.,"end":0.2,"kind":"manual"}])
        } else {
            serde_json::json!([])
        };
        let mut plan = Plan::for_export(
            &clips,
            serde_json::from_value(serde_json::json!([
                {"id":id("a.mp4"),"exclusions":[]},
                {"id":id("b.mp4"),"exclusions":exclusions}
            ]))
            .unwrap(),
            &[],
        )
        .unwrap();
        let stage = tempfile::tempdir().unwrap();
        let method = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
        assert!(matches!(method, ExportMethod::Copy));
        assert!(matches!(
            method.render(&plan, stage.path(), &Video::Copy, &op, |_| {}),
            Err(RenderError::Invalid(_))
        ));
        let method = ExportMethod::after_copy(&mut plan, "join".into(), &op, &mut |_| {}).unwrap();
        let video = method.select_video(GpuMode::Off, &op, &mut |_| {}).unwrap();
        assert!(matches!(video, Video::Copy));
        let stage = tempfile::tempdir().unwrap();
        let rendered = method
            .render(&plan, stage.path(), &video, &op, |_| {})
            .unwrap();
        let audio = media::run(
            output_command()
                .unwrap()
                .arg("-i")
                .arg(&rendered.path)
                .args(["-map", "0:a:0", "-ac", "1", "-f", "s16le", "-"]),
        )
        .unwrap();
        let samples = audio.as_chunks::<2>().0;
        let expected = (plan.duration * 48000.).round() as usize;
        assert!((expected..expected + 1024).contains(&samples.len()));
        // 1.16s ends 384 samples into an AAC frame. A copied tail would
        // insert another 640 samples before the 530 Hz tone.
        let phase = samples[55680 + 2400..55680 + 26400]
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let time = (i + 2400) as f64 / 48000.;
                f64::from(i16::from_le_bytes(*s)) * (std::f64::consts::TAU * 530. * time).sin()
            })
            .sum::<f64>()
            / 24000.;
        assert!(phase > 1800., "{phase}");
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn staging_the_edges_first_preserves_the_picture_sequence_and_audio_clock() {
    // 301 pictures at 50 fps require 151 at 25 fps. The last half frame
    // must round the same way before and after splitting off the two edges.
    for (length, source_rate, fps) in [
        (6.02_f64, 50., 25.),
        (5.12, 25., 25.),
        (6., 25., 25.),
        (6.12, 25., 30.),
    ] {
        let input = tempfile::tempdir().unwrap();
        let small = input.path().join("a.mp4");
        let large = input.path().join("b.mp4");
        for (path, size, duration, rate) in [
            (&small, "160x96", length, source_rate),
            (&large, "320x192", 1.6, fps),
        ] {
            // Every other frame is bright. A single dropped or repeated
            // picture at either internal cut will invert the pattern.
            media::run(output_command().unwrap().args([
                "-f","lavfi","-i",&format!("color=black:size={size}:rate={rate}:d={duration},drawbox=c=white:t=fill:enable='mod(n,2)'"),
                "-f","lavfi","-i",&format!("sine=frequency=530:sample_rate=48000:duration={duration}"),
                "-c:v","libx264","-bf","0","-g","8","-crf","18","-sc_threshold","0","-c:a","aac",
            ]).arg(path)).unwrap();
        }
        let (clips, _) = media::discover(input.path()).unwrap();
        let id = |path: &Path| clips.iter().find(|clip| clip.path == path).unwrap().id;
        let requests = serde_json::from_value(serde_json::json!([
            {"id":id(&small),"exclusions":[]},
            {"id":id(&large),"exclusions":[]}
        ]))
        .unwrap();
        let mut plan = Plan::for_export(&clips, requests, &[]).unwrap();
        let op = Operation::default();
        let method = ExportMethod::prepare(&mut plan, &op, &mut |_| {}).unwrap();
        let ExportMethod::Partial(partial) = &method else {
            panic!("must preserve large pictures")
        };
        assert_eq!(partial.parts.len(), 4);
        assert_eq!(partial.continuous(0), length >= 6.);
        let stage = tempfile::tempdir().unwrap();
        let result = method
            .render(&plan, stage.path(), &Video::Cpu, &op, |_| {})
            .unwrap();
        let frames = media::run(output_command().unwrap().arg("-i").arg(&result.path).args([
            "-map",
            "0:v:0",
            "-vf",
            "scale=1:1",
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "-",
        ]))
        .unwrap();
        let cut = (fps * length).round() as usize;
        assert_eq!(frames.len(), cut + (fps * 1.6).round() as usize);
        let reference = media::run(output_command().unwrap().arg("-i").arg(&small).args([
            "-map",
            "0:v:0",
            "-vf",
            &format!("fps={fps},scale=1:1"),
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "-",
        ]))
        .unwrap();
        assert_eq!(reference.len(), cut);
        for (i, &luma) in frames.iter().enumerate() {
            let bright = if i < cut {
                reference[i] > 127
            } else {
                (i - cut) % 2 == 1
            };
            assert_eq!(luma > 127, bright, "frame {i}");
        }
        let samples = media::run(
            output_command()
                .unwrap()
                .arg("-i")
                .arg(&result.path)
                .args(["-map", "0:a:0", "-ac", "1", "-f", "s16le", "-"]),
        )
        .unwrap();
        let samples = samples.as_chunks::<2>().0;
        let join = (cut as f64 / fps * 48000.).round() as usize;
        for (start, origin) in [(join - 18000, 0), (join + 2400, join)] {
            let phase = samples[start..start + 12000]
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let time = (start - origin + i) as f64 / 48000.;
                    f64::from(i16::from_le_bytes(*s)) * (std::f64::consts::TAU * 530. * time).sin()
                })
                .sum::<f64>()
                / 12000.;
            assert!(phase > 1800., "{length} {start} {phase}");
        }
        if !partial.continuous(0) {
            let actual = packets(&result.path, None, true, None, |_| {}).unwrap();
            let original = packets(&small, None, true, None, |_| {}).unwrap();
            verify_packets(&original[1], &actual[1][..original[1].len()], 0.).unwrap();
        }
    }
}
