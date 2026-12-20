use super::*;

fn fixture(path: &Path, color: &str, tone: u32, rate: u32, audio_duration: f64) {
    media::run(
        output_command()
            .unwrap()
            .args([
                "-f",
                "lavfi",
                "-i",
                &format!("color=c={color}:s=160x90:r=30:d=1.6"),
                "-f",
                "lavfi",
                "-i",
                &format!("sine=f={tone}:r={rate}:d={audio_duration}"),
                "-f",
                "lavfi",
                "-i",
                &format!("sine=f={}:r=48000:d=1.6", tone * 2),
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "libx264",
                "-c:a",
                "aac",
            ])
            .arg(path),
    )
    .unwrap();
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn full_approval_counts_padding_at_the_edges_of_an_unrepaired_track() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("short.mp4");
    media::run(
        output_command()
            .unwrap()
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=s=160x90:r=25:d=2",
                "-itsoffset",
                "0.25",
                "-f",
                "lavfi",
                "-i",
                "sine=r=44100:d=1",
                "-c:v",
                "libx264",
                "-c:a",
                "aac",
            ])
            .arg(&path),
    )
    .unwrap();
    let (clips, _) = media::discover(folder.path()).unwrap();
    for (start, end, count) in [(0., 2., 2), (0.5, 2., 1), (0.5, 1., 0)] {
        let mut exclusions = Vec::new();
        if start > 0. {
            exclusions.push(serde_json::json!({"start":0.,"end":start,"kind":"manual"}));
        }
        if end < 2. {
            exclusions.push(serde_json::json!({"start":end,"end":2.,"kind":"manual"}));
        }
        let edits = serde_json::from_value(serde_json::json!([
            {"id":clips[0].id,"exclusions":exclusions}
        ]))
        .unwrap();
        let plan = Plan::new(&clips, edits, &[]).unwrap();
        let full = Encode::new(&plan, "test".into(), None, &mut |_| {}).unwrap();
        assert!(!full.approval.blocked());
        assert_eq!(full.approval.silenced_ranges, count);
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn partial_audio_converts_one_track_and_pads_only_its_short_tail() {
    let input = tempfile::tempdir().unwrap();
    let first = input.path().join("z-short-audio.mp4");
    let second = input.path().join("a-full-audio.mp4");
    // 1.6 seconds at 48 kHz ends on an AAC boundary (75 frames).
    fixture(&first, "blue", 440, 44_100, 1.54);
    fixture(&second, "red", 660, 48_000, 1.6);
    let (clips, warnings) = media::discover(input.path()).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let id = |path: &Path| clips.iter().find(|clip| clip.path == path).unwrap().id;
    let edits = serde_json::from_value(serde_json::json!([
        { "id": id(&first), "exclusions": [] },
        { "id": id(&second), "exclusions": [] },
    ]))
    .unwrap();
    let mut plan = Plan::new(&clips, edits, &warnings).unwrap();
    let partial =
        Partial::new(&mut plan, "音声の部分変換テスト".into(), None, &mut |_| {}).unwrap();
    let approval = partial.approval.as_ref().unwrap();
    assert_eq!(approval.kind, "partial");
    assert_eq!(approval.silenced_ranges, 1);
    assert_eq!(approval.changes.len(), 3);
    assert!(approval.changes[0].contains("z-short-audio.mp4 の音声トラック 1"));
    assert!(approval.changes[0].contains("48000 Hz"));
    assert!(approval.changes[1].contains("z-short-audio.mp4 の音声トラック 1"));
    assert!(approval.changes[1].contains("末尾を無音"));

    let stage = tempfile::tempdir().unwrap();
    let video = Video::select(
        GpuMode::Enabled,
        partial.target(),
        &Operation::default(),
        &mut |_| {},
    )
    .unwrap();
    assert!(matches!(video, Video::Copy));
    let result = partial
        .render(&plan, stage.path(), &video, None, |_| {})
        .unwrap();
    let record: Value = serde_json::from_str(&result.record).unwrap();
    assert_eq!(record["mode"], "partialReencode");
    assert_eq!(record["adopted"][0]["source"], "z-short-audio.mp4");
    assert_eq!(record["adopted"][1]["source"], "a-full-audio.mp4");
    assert_eq!(record["adopted"][1]["outputRange"]["start"], 1.6);

    let indexes = [Some(0), Some(1), Some(2)];
    let original_first = packet_tracks(&first, &indexes, true, None).unwrap();
    let original_second = packet_tracks(&second, &indexes, true, None).unwrap();
    let output = packet_tracks(&result.path, &indexes, true, None).unwrap();
    for track in [0, 2] {
        let expected = original_first[track]
            .iter()
            .filter(|packet| !packet.discard)
            .chain(
                original_second[track]
                    .iter()
                    .filter(|packet| !packet.discard),
            )
            .map(|packet| packet.hash.as_str())
            .collect::<Vec<_>>();
        let actual = output[track]
            .iter()
            .filter(|packet| !packet.discard)
            .map(|packet| packet.hash.as_str())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "track {track}");
    }
    let second_audio = original_second[1]
        .iter()
        .filter(|packet| !packet.discard)
        .collect::<Vec<_>>();
    let output_tail = &output[1][output[1].len() - second_audio.len()..];
    for (original, actual) in second_audio.into_iter().zip(output_tail) {
        assert_eq!(actual.hash, original.hash);
        assert!((actual.pts - original.pts - 1.6).abs() <= TICK);
    }

    let decoded = media::run(
        output_command()
            .unwrap()
            .arg("-i")
            .arg(&result.path)
            .args(["-map", "0:a:0", "-f", "s16le", "-"]),
    )
    .unwrap();
    let peak = |start_ms: usize, end_ms: usize| {
        decoded[start_ms * 96..end_ms * 96]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs())
            .max()
            .unwrap()
    };
    assert!(peak(1510, 1525) > 1_000);
    assert!(peak(1570, 1590) < 64);
    assert!(peak(1610, 1630) > 1_000);
    assert!(clips.iter().all(|clip| clip.verify().is_ok()));
}

#[test]
#[ignore = "requires local FFmpeg with H.264, ALAC and AAC encoders"]
fn normalizes_incompatible_alac_without_encoding_video() {
    let input = tempfile::tempdir().unwrap();
    for (name, rate) in [("first.mp4", 44100), ("second.mp4", 48000)] {
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "color=red:s=160x90:r=25:d=1",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=f=400:r={rate}:d=1"),
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "alac",
                    "-f",
                    "mp4",
                ])
                .arg(input.path().join(name)),
        )
        .unwrap();
    }
    let (clips, warnings) = media::discover(input.path()).unwrap();
    let requests = serde_json::from_value(serde_json::json!([
        { "id": clips[0].id, "exclusions": [] },
        { "id": clips[1].id, "exclusions": [] },
    ]))
    .unwrap();
    let mut plan = Plan::new(&clips, requests, &warnings).unwrap();
    let reason = needs_encoding(&plan).unwrap();
    let partial = Partial::new(&mut plan, reason, None, &mut |_| {}).unwrap();
    assert!(
        partial
            .parts
            .iter()
            .all(|part| matches!(part.video, Track::Copy(_)))
    );
    assert!(
        partial
            .parts
            .iter()
            .all(|part| matches!(part.audio[0], Track::Encode { .. }))
    );
    let stage = tempfile::tempdir().unwrap();
    let video = Video::select(
        GpuMode::Enabled,
        partial.target(),
        &Operation::default(),
        &mut |_| {},
    )
    .unwrap();
    assert!(matches!(video, Video::Copy));
    let result = partial
        .render(&plan, stage.path(), &video, None, |_| {})
        .unwrap();

    let output = media::probe(&result.path).unwrap();
    assert_eq!(output.streams[1]["codec_name"], "aac");
    assert_eq!(output.streams[1]["sample_rate"], "48000");
    let output = packet_tracks(&result.path, &[Some(0)], true, None).unwrap();
    let mut cursor = 0;
    for (index, clip) in clips.iter().enumerate() {
        let original = packet_tracks(&clip.path, &[Some(clip.video_index())], true, None).unwrap();
        let end = cursor + original[0].len();
        verify_packets(&original[0], &output[0][cursor..end], index as f64).unwrap();
        cursor = end;
    }
}
