use super::*;

#[test]
fn distinguishes_packet_loss_from_missing_frames_and_invalid_decoder_output() {
    let input =
        "packet|pos=3|size=4\nframe|pkt_pos=3|nb_samples=1024|channels=2\npacket|pos=8|size=5\n";
    let parse = |text: &str| {
        match_frames(
            text.as_bytes(),
            [Some((3, 4)), Some((8, 5))].into_iter(),
            2,
            |_| {},
        )
    };
    assert_eq!(parse(input).unwrap(), [1024, 0]);
    for value in [
        input.replace("packet|pos=8|size=5\n", ""),
        input.replace("size=5", "size=6"),
        input.replace("pkt_pos=3", "pkt_pos=4"),
        input.replace("channels=2", "channels=1"),
        input.replace("nb_samples=1024", "nb_samples=2048"),
        format!(
            "{input}frame|pkt_pos=8|nb_samples=1024|channels=2\nframe|pkt_pos=8|nb_samples=1024|channels=2"
        ),
    ] {
        assert!(parse(&value).is_err());
    }
}

#[test]
fn audio_progress_counts_only_inspected_packets_before_a_bad_frame() {
    let input = "packet|pos=3|size=4\nframe|pkt_pos=3|nb_samples=1024|channels=2\n\
         packet|pos=8|size=5\npacket|pos=13|size=4\nframe|pkt_pos=13|nb_samples=0|channels=2\n";
    let mut counts = Vec::new();
    let decoded = match_frames(
        input.as_bytes(),
        [Some((3, 4)), Some((8, 5)), Some((13, 4))].into_iter(),
        2,
        |completed| counts.push(completed),
    );
    assert!(decoded.is_err());
    assert_eq!(counts, [1, 2]);
}

fn fixture(path: &Path, audio_duration: &str, no_edit_list: bool) {
    let mut command = output_command().unwrap();
    let video = if no_edit_list { "2.56" } else { "2" };
    command.args([
        "-f",
        "lavfi",
        "-i",
        &format!("color=s=96x64:r=50:d={video}"),
    ]);
    if no_edit_list {
        command.args(["-itsoffset", "0.021333"]);
    }
    command.args([
        "-f",
        "lavfi",
        "-i",
        &format!("sine=f=530:r=48000:d={audio_duration}"),
        "-c:v",
        "libx264",
        "-bf",
        "0",
        "-c:a",
        "aac",
        "-movie_timescale",
        "48000",
    ]);
    if no_edit_list {
        command.args(["-use_editlist", "0", "-ac", "2"]);
    }
    media::run(command.arg(path)).unwrap();
}

fn damaged(path: &Path, broken_table: bool, damage: impl Fn(usize) -> bool) -> Vec<u8> {
    fixture(path, if broken_table { "2.56" } else { "2" }, broken_table);
    let packets = packet_tracks(path, &[Some(1)], false, None).unwrap();
    let mut data = fs::read(path).unwrap();
    for (i, packet) in packets[0].iter().enumerate() {
        if damage(i) {
            let (pos, len) = packet.location.unwrap();
            data[pos as usize..pos as usize + len].fill(255);
        }
    }
    if broken_table {
        let bad = data.windows(4).rposition(|v| v == b"stsz").unwrap() + 16 + 4 * 40;
        data[bad..bad + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    }
    fs::write(path, &data).unwrap();
    data
}

fn plan(path: &Path) -> Plan {
    let (clips, warnings) = media::discover(path.parent().unwrap()).unwrap();
    let edits = serde_json::from_value(serde_json::json!([
        {"id": clips[0].id,"exclusions":[]}
    ]))
    .unwrap();
    Plan::new(&clips, edits, &warnings).unwrap()
}

fn read_repaired(edit: &Edit, suffix: &Suffix) -> Vec<i16> {
    let mut command = output_command().unwrap();
    command.args(["-copyts", "-i"]).arg(&edit.clip.path);
    suffix.input(&mut command);
    let graph = suffix.filter(edit.kept[0], 1, "mono", 0.);
    let pcm = media::run(command.args([
        "-filter_complex",
        &format!("{graph}[out]"),
        "-map",
        "[out]",
        "-ac",
        "1",
        "-f",
        "s16le",
        "-",
    ]))
    .unwrap();
    assert_eq!(pcm.len(), round_to_samples(edit.clip.duration) as usize * 2);
    pcm.as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect()
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn fills_only_proven_missing_samples_including_sub_millisecond_and_long_tails() {
    for (duration, start) in [("1.9995", 95_976), ("1.25", 60_000)] {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("tail.mp4");
        fixture(&path, duration, false);
        let plan = plan(&path);
        let edit = &plan.edits[0];
        let suffix = super::super::for_full(edit, None, &mut |_| {}, &edit.clip.name)
            .unwrap()
            .unwrap();
        assert_eq!(suffix.gaps.len(), 1);
        assert_eq!(suffix.gaps[0], start..96_000);
        let pcm = read_repaired(edit, &suffix);
        let start = start as usize;
        assert!(
            pcm[start - 1000..start]
                .iter()
                .any(|s| s.unsigned_abs() > 1000)
        );
        assert!(pcm[start..].iter().all(|&s| s == 0));
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn full_approval_counts_kept_gaps_beyond_the_detail_limit() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("damaged.mp4");
    damaged(&path, false, |i| {
        (5..=60).contains(&i) && i.is_multiple_of(5)
    });
    let mut plan = plan(&path);
    // The first two of twelve damaged packets are outside the retained interval.
    plan.edits[0].kept[0].start = 0.25;
    let full = Encode::new(&plan, "test".into(), None, &mut |_| {}).unwrap();
    assert!(!full.approval.blocked());
    assert_eq!(full.approval.silenced_ranges, 10);
    assert!(
        full.approval
            .changes
            .iter()
            .any(|line| line.contains("ほか 2 区間"))
    );
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn preserves_timing_after_unreadable_mp4_and_recovered_adts_packets() {
    for broken_table in [false, true] {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("damaged.mp4");
        let priming = usize::from(!broken_table);
        let data = damaged(&path, broken_table, |i| {
            matches!(i.checked_sub(priming), Some(52..=55 | 78))
        });
        let plan = plan(&path);
        let edit = &plan.edits[0];
        let mut events = Vec::new();
        let suffix =
            super::super::for_full(edit, None, &mut |event| events.push(event), &edit.clip.name)
                .unwrap()
                .unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            Progress::Counted { label: "音声を確認中", detail, completed, total, unit: "パケット" }
                if detail == "damaged.mp4" && *completed > 0 && completed < total
        )));
        assert_eq!(
            events.iter().any(|event| matches!(
                event,
                Progress::Counted { label: "後続の音声を回収中", completed, total, .. }
                    if *completed > 0 && completed < total
            )),
            broken_table
        );
        assert_eq!(suffix.gaps, [52 * 1024..56 * 1024, 78 * 1024..79 * 1024]);
        assert!(!suffix.affects(Span {
            start: 0.,
            end: 0.6
        }));
        assert!(suffix.affects(Span {
            start: 1.1,
            end: 1.3
        }));
        let (description, count) = suffix.description(edit);
        assert_eq!(count, 2);
        assert!(description.contains("1.109333 ～ 1.194667"));
        let pcm = read_repaired(edit, &suffix);
        assert!(pcm[52 * 1024..56 * 1024].iter().all(|&s| s == 0));
        assert!(pcm[78 * 1024..79 * 1024].iter().all(|&s| s == 0));
        for range in [
            46 * 1024..51 * 1024,
            59 * 1024..76 * 1024,
            82 * 1024..91 * 1024,
        ] {
            let correlation = range
                .clone()
                .map(|i| {
                    let time = (i - usize::from(broken_table) * 1024) as f64 / 48000.;
                    f64::from(pcm[i]) * (std::f64::consts::TAU * 530. * time).sin()
                })
                .sum::<f64>()
                / range.len() as f64;
            assert!(correlation > 900., "correlation={correlation}");
        }
        assert_eq!(fs::read(&path).unwrap(), data);
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn handles_loss_at_both_edges_all_frames_and_the_entire_recovered_suffix() {
    for (whole, broken_table) in [(false, false), (true, false), (false, true)] {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("edges.mp4");
        damaged(&path, broken_table, |i| {
            whole
                || if broken_table {
                    i >= 40
                } else {
                    !(4..90).contains(&i)
                }
        });
        let plan = plan(&path);
        let edit = &plan.edits[0];
        let suffix = super::super::for_full(edit, None, &mut |_| {}, &edit.clip.name)
            .unwrap()
            .unwrap();
        let pcm = read_repaired(edit, &suffix);
        let original = |samples: &[i16]| samples.iter().any(|s| s.unsigned_abs() > 1000);
        if whole {
            assert!(pcm.iter().all(|&s| s == 0));
        } else if broken_table {
            assert!(original(&pcm[32 * 1024..40 * 1024]));
            assert!(pcm[40 * 1024..].iter().all(|&s| s == 0));
        } else {
            assert!(pcm[..3 * 1024].iter().all(|&s| s == 0));
            assert!(original(&pcm[4 * 1024..89 * 1024]));
            assert!(pcm[89 * 1024..].iter().all(|&s| s == 0));
        }
    }
}

#[test]
#[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
fn a_bad_first_sample_size_can_still_have_a_verified_payload_and_clock() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("first.mp4");
    fixture(&path, "2.56", true);
    let mut data = fs::read(&path).unwrap();
    let bad = data.windows(4).rposition(|v| v == b"stsz").unwrap() + 16;
    data[bad..bad + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    fs::write(&path, &data).unwrap();
    let plan = plan(&path);
    let edit = &plan.edits[0];
    let suffix = super::super::for_full(edit, None, &mut |_| {}, &edit.clip.name)
        .unwrap()
        .unwrap();
    assert!(suffix.gaps.is_empty());
    let pcm = read_repaired(edit, &suffix);
    assert!(pcm[1024..2048].iter().any(|s| s.unsigned_abs() > 1000));
    assert!(pcm[90000..91000].iter().any(|s| s.unsigned_abs() > 1000));
}
