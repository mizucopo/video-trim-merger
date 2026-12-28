use super::*;

fn audio_packet(start: i64, length: i64) -> Packet {
    Packet {
        pts: start as f64 / 48_000.,
        length: length as f64 / 48_000.,
        hash: String::new(),
        location: None,
        key: true,
        discard: false,
        skip_samples: 0,
    }
}

#[test]
fn checks_each_lossless_part_before_retiming_its_samples() {
    let mut part = [audio_packet(0, 4096), audio_packet(4096, 704)];
    let append =
        |packets: &[Packet], previous| continuous_audio::append(packets, 48000, previous, 0.1, 0.2);
    assert_eq!(append(&part, 4801), Ok(9601));
    assert!(append(&part, 4850).unwrap_err().contains("累積時刻差"));
    assert!(append(&part[..1], 4800).is_err());
    part[1] = audio_packet(4097, 703);
    assert!(append(&part, 4800).unwrap_err().contains("不連続"));
    part[1] = audio_packet(4095, 705);
    assert!(append(&part, 4800).is_err());
}

#[test]
fn keeps_the_sum_of_individually_rounded_samples_for_a_long_recording() {
    // Reproduce a 30000/1001 fps join using only frame and sample counts.
    // The last two boundaries fall one sample before the end of the ALAC data
    // when the cumulative video duration is rounded to the audio clock.
    let mut video_end = 0.;
    let mut total = 0;
    for (frames, samples) in [
        (48_621, 77_871_394),
        (46_313, 74_174_901),
        (45_603, 73_037_765),
    ] {
        let duration = f64::from(frames) * 1001. / 30000.;
        video_end += duration;
        let packets = (0..samples)
            .step_by(4096)
            .map(|pts| audio_packet(pts, (samples - pts).min(4096)))
            .collect::<Vec<_>>();
        total = continuous_audio::append(&packets, 48000, total, duration, video_end).unwrap();
    }
    assert_eq!((video_end * 48000.).round() as i64, 225_084_059);
    assert_eq!(total, 225_084_060);
    let aac = (0..total)
        .step_by(1024)
        .map(|pts| audio_packet(pts, (total - pts).min(1024)))
        .collect::<Vec<_>>();
    continuous_audio::verify(&aac, 48000, total).unwrap();
    assert!(continuous_audio::verify(&aac, 48000, total - 1).is_err());
}

#[test]
fn distinguishes_aac_delay_and_tail_padding_from_missing_or_retimed_samples() {
    let mut output = [
        Packet {
            discard: true,
            skip_samples: 1024,
            ..audio_packet(-1024, 1024)
        },
        audio_packet(0, 1024),
        audio_packet(1024, 1024),
        audio_packet(2048, 400),
    ];
    let verify = |packets: &[Packet]| continuous_audio::verify(packets, 48000, 2448);
    verify(&output).unwrap();
    assert!(verify(&output[..3]).is_err());
    output[0].skip_samples = 1023;
    assert!(verify(&output).unwrap_err().contains("破棄"));
    output[0].skip_samples = 1024;
    output[2] = audio_packet(1025, 1024);
    assert!(verify(&output).unwrap_err().contains("開始"));
    for length in [1023, 1025] {
        output[2] = audio_packet(1024, length);
        output[3] = audio_packet(1024 + length, 1424 - length);
        let error = verify(&output).unwrap_err();
        assert!(error.contains(&length.to_string()) && error.contains("1024"));
    }
    output[2] = audio_packet(1024, 1024);
    output[3] = audio_packet(2048, 399);
    assert!(verify(&output).is_err());
}

#[test]
#[ignore = "requires local FFmpeg with HEVC, AAC and ALAC encoders"]
fn fractional_joins_preserve_hevc_and_the_entire_audio_sample_sequence() {
    // 21 and 13 frames at 30000/1001 fps give 33633.6 and 20820.8 samples.
    // The third part starts at sample 54455, but ffconcat rounds the combined
    // video duration to 54454. Passing on that PTS made one AAC packet 1023.
    let input = tempfile::tempdir().unwrap();
    let tones = [440, 660, 880];
    for (i, frames) in [21, 13, 13].into_iter().enumerate() {
        let duration = f64::from(frames) * 1001. / 30000.;
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=s=160x96:r=30000/1001:d={:.6}", duration - 0.001),
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=f={}:r=48000:d={duration:.6}", tones[i]),
                    "-c:v",
                    "libx265",
                    "-x265-params",
                    "log-level=error:bframes=0:open-gop=0",
                    "-tag:v",
                    "hvc1",
                    "-c:a",
                    "aac",
                    "-movie_timescale",
                    "1000000",
                ])
                .arg(input.path().join(format!("{i}.mp4"))),
        )
        .unwrap();
        // Some cameras leave hvcC reserved bits and the completeness flags
        // for VPS/SPS/PPS clear. The MP4 muxer sets them on hvc1 copies.
        let path = input.path().join(format!("{i}.mp4"));
        let mut file = fs::read(&path).unwrap();
        let start = file.windows(4).position(|b| b == b"hvcC").unwrap() + 4;
        let config = &mut file[start..];
        config[13] &= 0x0f;
        config[15] &= 0x03;
        config[16] &= 0x03;
        config[17] &= 0x07;
        config[18] &= 0x07;
        let mut pos = 23;
        for kind in 32..=34 {
            assert_eq!(config[pos] & 0x3f, kind);
            config[pos] = kind;
            assert_eq!(&config[pos + 1..pos + 3], &[0, 1]);
            pos += 5 + usize::from(u16::from_be_bytes([config[pos + 3], config[pos + 4]]));
        }
        fs::write(path, file).unwrap();
    }
    let (clips, warnings) = media::discover(input.path()).unwrap();
    assert!(warnings.is_empty());
    let requests = (0..3)
        .map(|i| {
            let clip = clips.iter().find(|c| c.name == format!("{i}.mp4")).unwrap();
            serde_json::json!({"id": clip.id, "exclusions": []})
        })
        .collect::<Vec<_>>();
    let mut plan = Plan::for_export(
        &clips,
        serde_json::from_value(requests.into()).unwrap(),
        &[],
    )
    .unwrap();
    let partial = Partial::new(&mut plan, "join".into(), None, &mut |_| {}).unwrap();
    assert!(partial.continuous(0));
    assert!(partial.target().is_none());
    let stage = tempfile::tempdir().unwrap();
    let result = partial
        .render(&plan, stage.path(), &Video::Copy, None, |_| {})
        .unwrap();
    let streams = media::probe(&result.path).unwrap().streams;
    assert_eq!(streams[0]["codec_name"], "hevc");
    assert_eq!(streams[1]["duration_ts"], 75276);
    let packets = packet_tracks(&result.path, &[Some(0), Some(1)], true, None).unwrap();
    let mut pos = 0;
    for (part, source) in partial.inputs.iter().enumerate() {
        let end = pos + source.packets[0].len();
        verify_packets(
            &source.packets[0],
            &packets[0][pos..end],
            [0., 21., 34.][part] * 1001. / 30000.,
        )
        .unwrap();
        pos = end;
    }
    assert_eq!(pos, packets[0].len());
    let decoded = media::run(
        output_command()
            .unwrap()
            .arg("-i")
            .arg(&result.path)
            .args(["-map", "0:a:0", "-ac", "1", "-f", "s16le", "-"]),
    )
    .unwrap();
    let pcm = decoded.as_chunks::<2>().0;
    // Correlate with the original phases on both sides of each join.
    for ((start, end), hz) in [(0, 33634), (33634, 54455), (54455, 75276)]
        .into_iter()
        .zip(tones)
    {
        let phase = pcm[start..end]
            .iter()
            .enumerate()
            .map(|(i, s)| {
                f64::from(i16::from_le_bytes(*s))
                    * (std::f64::consts::TAU * f64::from(hz) * i as f64 / 48000.).sin()
            })
            .sum::<f64>()
            / (end - start) as f64;
        assert!(phase > 1200., "{hz} Hz: {phase}");
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264, AAC and ALAC encoders"]
fn rounds_the_audio_trim_on_the_input_clock_before_resampling() {
    // 31 frames at 30 fps give 8267 input samples. At 50 fps the trim
    // lands on 12568.5 samples and must round up before resampling.
    for (fps, frames, source_rate, expected) in [(30, 31, 8000, 49602), (50, 57, 11025, 54723)] {
        let input = tempfile::tempdir().unwrap();
        for (name, rate, count) in [("first", 48000, 100), ("second", source_rate, frames)] {
            let duration = f64::from(count) / f64::from(fps);
            media::run(
                output_command()
                    .unwrap()
                    .args([
                        "-f",
                        "lavfi",
                        "-i",
                        &format!("color=s=160x96:r={fps}:d={:.6}", duration - 0.001),
                        "-f",
                        "lavfi",
                        "-i",
                        &format!("sine=r={rate}:d={duration:.6}"),
                        "-c:v",
                        "libx264",
                        "-bf",
                        "0",
                        "-c:a",
                        "aac",
                        "-movie_timescale",
                        "1000000",
                    ])
                    .arg(input.path().join(format!("{name}.mp4"))),
            )
            .unwrap();
        }
        let (clips, warnings) = media::discover(input.path()).unwrap();
        let id = |name| clips.iter().find(|clip| clip.name == name).unwrap().id;
        let requests = serde_json::from_value(serde_json::json!([
            {"id":id("first.mp4"),"exclusions":[]},
            {"id":id("second.mp4"),"exclusions":[]}
        ]))
        .unwrap();
        let mut plan = Plan::for_export(&clips, requests, &warnings).unwrap();
        let partial = Partial::new(&mut plan, "join".into(), None, &mut |_| {}).unwrap();
        assert!(partial.continuous(0));
        let stage = tempfile::tempdir().unwrap();
        let result = partial
            .render(&plan, stage.path(), &Video::Copy, None, |_| {})
            .unwrap();
        let probe = media::probe(&result.path).unwrap();
        assert_eq!(probe.streams[1]["sample_rate"], "48000");
        assert_eq!(
            probe.streams[1]["duration_ts"],
            100 * 48_000 / fps + expected
        );
    }
}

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
    let log = timing::Log::new(Some(stage.path()));
    let result = log
        .record(|| partial.render(&plan, stage.path(), &video, None, |_| {}))
        .unwrap();
    let trace = fs::read_to_string(stage.path().join("export-timing.log")).unwrap();
    for expected in [
        "stage=partial method=copy audio=mixed",
        "stage=packet_scan method=sha256",
        "stage=mux method=concat_staged",
        "stage=final_verify method=partialReencode",
        "stage=boundary_seek method=output",
    ] {
        assert!(trace.contains(expected), "{trace}");
    }
    assert!(!trace.contains(".mp4"));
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
