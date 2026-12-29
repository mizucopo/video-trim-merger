use super::*;

#[test]
fn reuse_requires_complete_clean_sha256_packets_and_summaries() {
    let hash = "ab".repeat(32);
    let probe = format!(
        "program_version|version=9.1\npacket|stream_index=0|pts_time=0|dts_time=0|duration_time=1|pos=8|size=10|flags=K__|data_hash=SHA256:{hash}\nstream|index=0|codec_name=h264|start_time=0|duration=1|nb_read_packets=1\n"
    );
    let parse = |s: &str| {
        parse_packets(s.as_bytes(), &[Some(0)], |_| {})
            .unwrap()
            .verified_version
    };
    assert_eq!(parse(&probe).as_deref(), Some("9.1"));
    let aac = probe.replace("h264", "aac|sample_rate=48000");
    assert_eq!(parse(&aac).as_deref(), Some("9.1"));
    for summary in [&aac, &probe] {
        assert!(parse(&summary.replace("start_time=0", "start_time=NaN")).is_none());
        assert!(parse(&summary.replace("duration=1", "duration=inf")).is_none());
        assert!(parse(&summary.replace("duration=1|", "")).is_none());
    }
    for (from, to) in [
        ("program_version|version=9.1\n", ""),
        ("stream_index=0", "stream_index=N/A"),
        ("dts_time=0", "dts_time=N/A"),
        ("pts_time=0", "pts_time=NaN"),
        ("duration_time=1", "duration_time=0"),
        ("flags=K__", "flags=K_C"),
        ("SHA256:", "MD5:"),
        (&hash, "ab"),
        ("nb_read_packets=1", "nb_read_packets=2"),
        ("nb_read_packets=1", ""),
        ("size=10", "size=N/A"),
    ] {
        assert_eq!(parse(&probe.replace(from, to)), None, "{from}");
    }
    assert!(parse(probe.split("stream|").next().unwrap()).is_none());
    assert!(
        parse_packets(probe.as_bytes(), &[Some(0), Some(1)], |_| {})
            .unwrap()
            .verified_version
            .is_none()
    );
}

fn fixture(dir: &Path, count: usize) -> Plan {
    for (index, color) in ["red", "green"].into_iter().take(count).enumerate() {
        partial::tests::video_fixture(
            &dir.join(format!("{index}.mp4")),
            &format!("color={color}:size=160x90:rate=25:duration=0.64"),
        );
    }
    let (clips, warnings) = media::discover(dir).unwrap();
    let edits: Vec<_> = clips
        .iter()
        .rev()
        .map(|c| serde_json::json!({"id": c.id, "exclusions": []}))
        .collect();
    Plan::new(
        &clips,
        serde_json::from_value(edits.into()).unwrap(),
        &warnings,
    )
    .unwrap()
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn changes_to_ranges_streams_probe_and_hash_settings_force_a_new_scan() {
    let dir = tempfile::tempdir().unwrap();
    let mut plan = fixture(dir.path(), 1);
    for change in [
        "none", "range", "damage", "version", "hash", "indexes", "stream", "option",
    ] {
        let edit = &mut plan.edits[0];
        let mut cache = SourcePackets::default();
        let expected = cache.for_copy(edit, None, |_| {}).unwrap()[0][0]
            .hash
            .clone();
        let saved = cache.saved.get_mut(&edit.clip.id).unwrap();
        match change {
            "range" => edit.kept[0].start += 0.04,
            "damage" => edit.video_damage.push(Span {
                start: 0.1,
                end: 0.2,
            }),
            "version" => saved.version.push_str("-other"),
            "hash" => saved
                .key
                .args
                .iter_mut()
                .find(|arg| *arg == "sha256")
                .unwrap()
                .clone_from(&OsString::from("md5")),
            "indexes" => saved.key.indexes.push(Some(1)),
            "stream" => saved.key.streams[0]["codec_name"] = "other".into(),
            "option" => saved.key.args.push("-read_intervals".into()),
            _ => {}
        }
        let mut rescanned = false;
        let actual = cache
            .for_partial(&plan, None, &mut |_| rescanned = true)
            .unwrap();
        assert_eq!(rescanned, change != "none", "{change}");
        assert_eq!(actual[0][0][0].hash, expected);
        plan.edits[0].video_damage.clear();
    }
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn rejects_a_changed_source_during_or_after_copy_even_with_restored_mtime() {
    use std::io::Write;
    for during in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let plan = fixture(dir.path(), 1);
        let edit = &plan.edits[0];
        let path = &edit.clip.path;
        let mtime = fs::metadata(path).unwrap().modified().unwrap();
        let corrupt = || {
            let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
            file.write_all(&[0xff]).unwrap();
            file.set_modified(mtime).unwrap();
        };
        let mut cache = SourcePackets::default();
        let result = cache.for_copy(edit, None, |_| {
            if during {
                corrupt();
            }
        });
        if during {
            assert!(result.is_err());
            assert!(cache.saved.is_empty());
        } else {
            result.unwrap();
            corrupt();
            assert!(cache.for_partial(&plan, None, &mut |_| {}).is_err());
        }
    }
}

#[test]
#[ignore = "requires local FFmpeg and its H.264 encoder"]
fn parallel_scans_match_serial_hashes_times_and_input_order_and_honor_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let plan = fixture(dir.path(), 2);
    let job = |i: usize| Job::new(&plan.edits[i].clip, i, 2).unwrap();
    let mut labels = Vec::new();
    let pair = scan_pair(job(0), job(1), None, &mut |p| {
        if let Progress::Timed {
            detail,
            processed: None,
            ..
        } = p
        {
            labels.push(detail);
        }
    })
    .unwrap();
    assert_eq!(labels, [job(0).detail, job(1).detail]);
    assert_ne!(pair[0][0][0].hash, pair[1][0][0].hash);
    for (i, tracks) in pair.iter().enumerate() {
        let serial = job(i).with_progress(None, &mut |_| {}).unwrap();
        assert_eq!(tracks[0].len(), serial[0].len());
        for (a, b) in tracks[0].iter().zip(&serial[0]) {
            assert_eq!((&a.hash, a.pts, a.length), (&b.hash, b.pts, b.length));
        }
    }
    let op = Operation::default();
    let result = scan_pair(job(0), job(1), Some(&op), &mut |_| {
        op.cancel();
    });
    assert_eq!(result.err().as_deref(), Some(crate::operation::CANCELLED));
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn reuses_the_original_video_and_audio_tracks_including_priming() {
    let dir = tempfile::tempdir().unwrap();
    crate::render::tests::fixture(
        &dir.path().join("av.mp4"),
        "",
        "160x90",
        "2025-11-19T12:00:00Z",
    );
    let (clips, warnings) = media::discover(dir.path()).unwrap();
    let edits =
        serde_json::from_value(serde_json::json!([{"id":clips[0].id,"exclusions":[]}])).unwrap();
    let plan = Plan::new(&clips, edits, &warnings).unwrap();
    let mut cache = SourcePackets::default();
    let before = cache
        .for_copy(&plan.edits[0], None, |_| {})
        .unwrap()
        .into_owned();
    assert_eq!(before.len(), 2);
    assert!(before[1][0].skip_samples > 0);
    let after = cache
        .for_partial(&plan, None, &mut |_| panic!("unexpected rescan"))
        .unwrap();
    for (source, actual) in before.iter().zip(&after[0]) {
        assert_eq!(source.len(), actual.len());
        for (a, b) in source.iter().zip(actual) {
            assert_eq!(
                (&a.hash, a.pts, a.length, a.skip_samples, a.discard),
                (&b.hash, b.pts, b.length, b.skip_samples, b.discard)
            );
        }
    }
}
