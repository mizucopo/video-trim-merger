use super::*;
use crate::ExportMethod;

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
    let plan = cut(input.path(), &[(1.2, 1.7)]);
    let op = Operation::default();
    let partial = Partial::new(&plan, "cut".into(), Some(&op)).unwrap();
    let approval = partial.approval.as_ref().unwrap();
    assert!(
        approval
            .changes
            .iter()
            .any(|line| line.contains("1.700000 ～ 1.920000"))
    );
    assert!(approval.changes.iter().any(|line| line.contains("回収")));
    let video = Video::select(GpuMode::Enabled, partial.target(), &op).unwrap();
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
    plan.verify().unwrap();
}

#[test]
#[ignore = "requires local FFmpeg with HEVC and AAC encoders"]
fn excluded_damage_does_not_force_video_conversion_and_ambiguous_audio_requires_approval() {
    let input = tempfile::tempdir().unwrap();
    fixture(&input.path().join("source.mp4"), &[140, 160]);
    let plan = cut(input.path(), &[(2.34, 4.48)]);
    let partial = Partial::new(&plan, "cut".into(), None).unwrap();
    assert!(partial.target().is_none());
    assert!(partial.inputs[0].suffix.is_none());
    let folder = tempfile::tempdir().unwrap();
    partial
        .render(&plan, folder.path(), &Video::Copy, None, |_| {})
        .unwrap();
    let plan = cut(input.path(), &[(1.2, 1.7)]);
    let next = ExportMethod::after_copy(&plan, "cut".into(), &Operation::default()).unwrap();
    assert!(matches!(next, ExportMethod::Encode(_)));
    assert!(next.approval().unwrap().reason.contains("音声"));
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
}

#[test]
#[ignore = "requires local FFmpeg with HEVC, H.264 and AAC encoders"]
fn wider_conversion_keeps_verified_audio_when_a_cut_is_between_frames() {
    let input = tempfile::tempdir().unwrap();
    fixture(&input.path().join("source.mp4"), &[140]);
    let plan = cut(input.path(), &[(1.207, 1.707)]);
    let op = Operation::default();
    let method = ExportMethod::after_copy(&plan, "cut".into(), &op).unwrap();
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
    plan.verify().unwrap();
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
    let plan = cut(input.path(), &[(1.2, 1.92)]);
    let partial = Partial::new(&plan, "cut".into(), None).unwrap();
    assert!(partial.target().is_none());
    let folder = tempfile::tempdir().unwrap();
    let output = partial
        .render(&plan, folder.path(), &Video::Copy, None, |_| {})
        .unwrap();
    verify_audio(&output.path, 0.72, 188 * 960);
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn a_missing_aac_frame_cannot_be_hidden_by_extending_the_preceding_packet() {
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
            ])
            .arg(&path),
    )
    .unwrap();
    let plan = cut(input.path(), &[(0.4, 0.8)]);
    let audio = packet_tracks(&path, &[Some(1)], false, None).unwrap();
    assert!(audio[0].iter().any(|p| p.length > 0.04));
    let op = Operation::default();
    let method = ExportMethod::after_copy(&plan, "cut".into(), &op).unwrap();
    assert!(
        method
            .approval()
            .unwrap()
            .changes
            .iter()
            .any(|s| s.contains("中止"))
    );
    let trimmed = cut(input.path(), &[(2.0, 4.0)]);
    let result = Partial::new(&trimmed, "cut".into(), None).unwrap();
    assert!(result.target().is_none());
}
