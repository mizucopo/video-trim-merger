use super::*;

// Video-only MP4 with closed GOPs at 0, 2 and 4 s. The 16 fps source lets
// us put damage between two samples of the normal 8 Hz cap detector.
fn fixture(path: &Path, encoder: &[&str], dark: &str) -> (Vec<u8>, Vec<usize>) {
    run(ffmpeg()
        .unwrap()
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=16:duration=6",
            "-vf",
            &format!("drawbox=color=black:t=fill:enable='{dark}'"),
            "-c:v",
        ])
        .args(encoder)
        .args(["-g", "32", "-bf", "0", "-movflags", "+faststart"])
        .arg(path))
    .unwrap();
    let packets = run(ffprobe()
        .unwrap()
        .args([
            "-v",
            "error",
            "-show_entries",
            "packet=pos",
            "-of",
            "csv=p=0",
        ])
        .arg(path))
    .unwrap();
    let offsets: Vec<usize> = std::str::from_utf8(&packets)
        .unwrap()
        .lines()
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(offsets.len(), 96);
    (fs::read(path).unwrap(), offsets)
}

fn detect(path: &Path, bytes: &[u8]) -> scan::CapScan {
    fs::write(path, bytes).unwrap();
    let (input, _) = clip(path.parent().unwrap(), path.to_owned(), 0).unwrap();
    let result = scan_caps(&input, Some(&Operation::default()), |_| {}, &mut |_| {}).unwrap();
    assert_eq!(fs::read(path).unwrap(), bytes);
    result
}

fn span(start: f64, end: f64) -> Span {
    Span { start, end }
}

#[test]
#[ignore = "requires local FFmpeg with libx264"]
fn resumes_at_the_next_keyframe_without_joining_caps_across_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.mp4");
    let (mut bytes, offsets) = fixture(
        &path,
        &["libx264", "-sc_threshold", "0"],
        "gte(t,1)*lt(t,5.5)",
    );
    bytes[offsets[45]..offsets[46]].fill(0);
    let result = detect(&path, &bytes);
    let lost = 45. / 16.;
    assert_eq!(result.unscanned, [span(lost, 4.)]);
    assert_eq!(result.ranges, [span(1., lost), span(4., 5.5)]);

    // Cancellation during the retry cannot turn partial results into edits.
    let (source, _) = clip(dir.path(), path.clone(), 0).unwrap();
    let op = Operation::default();
    let mut recovery = Vec::new();
    let cancelled = scan_caps(
        &source,
        Some(&op),
        |time| {
            if time >= 4. {
                op.cancel();
            }
        },
        &mut |event| recovery.push(event),
    );
    assert!(recovery.iter().any(|event| matches!(event, crate::Progress::Timed {processed:Some(time),duration, ..} if *time > 0. && time < duration)));
    assert_eq!(cancelled.unwrap_err(), crate::operation::CANCELLED);
    let edits = serde_json::from_value(serde_json::json!([{"id":0,"exclusions":[
        {"kind":"unscanned","start":lost,"end":4.},
        {"kind":"manual","start":3.5,"end":4.5}
    ]}]))
    .unwrap();
    let plan = crate::edit::Plan::new(&[source], edits, &[]).unwrap();
    assert_eq!(plan.edits[0].kept, [span(0., lost), span(4.5, 6.)]);

    // Keep the sample table intact but remove every decodable picture.
    bytes[offsets[0]..].fill(0);
    let result = detect(&path, &bytes);
    assert!(result.ranges.is_empty());
    assert_eq!(result.unscanned, [span(0., 6.)]);
}

#[test]
#[ignore = "requires local FFmpeg with libx265"]
fn recovers_shifted_hevc_and_excludes_only_missing_tail_frames() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shifted.mp4");
    let (bytes, offsets) = fixture(
        &path,
        &[
            "libx265",
            "-x265-params",
            "log-level=error:open-gop=0:scenecut=0",
            "-tag:v",
            "hvc1",
        ],
        "gte(t,4.5)",
    );
    // Move the last GOP without updating the index. In the second case
    // leave mdat at its original length so the last three samples are lost.
    let mdat = offsets[0] - 8;
    assert_eq!(&bytes[mdat + 4..offsets[0]], b"mdat");
    for (shift, kept, end) in [
        (733, bytes.len(), 6.),
        (bytes.len() - offsets[93], offsets[93], 93. / 16.),
    ] {
        let mut shifted = bytes[..kept].to_vec();
        shifted.splice(offsets[64]..offsets[64], std::iter::repeat_n(0, shift));
        let size = u32::try_from(shifted.len() - mdat).unwrap();
        shifted[mdat..mdat + 4].copy_from_slice(&size.to_be_bytes());
        let result = detect(&path, &shifted);
        assert_eq!(result.ranges, [span(4.5, end)]);
        if end == 6. {
            assert!(result.unscanned.is_empty());
        } else {
            assert_eq!(result.unscanned, [span(end, 6.)]);
        }
    }
}

#[test]
#[ignore = "requires local FFmpeg with libx264"]
fn preserves_nonzero_origin_and_fractional_frame_times() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("offset.mp4");
    run(ffmpeg()
        .unwrap()
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=30000/1001:duration=7",
            "-c:v",
            "libx264",
            "-bf",
            "0",
            "-g",
            "32",
            "-sc_threshold",
            "0",
            "-output_ts_offset",
            "1.25",
        ])
        .arg(&path))
    .unwrap();
    let mut bytes = fs::read(&path).unwrap();
    let sizes = bytes.windows(4).rposition(|w| w == b"stsz").unwrap() + 16;
    let mut pos = bytes.windows(4).position(|w| w == b"mdat").unwrap() + 4;
    for i in 0..=115 {
        let n = u32::from_be_bytes(bytes[sizes + 4 * i..sizes + 4 * i + 4].try_into().unwrap())
            as usize;
        if i == 115 || i == 3 {
            bytes[pos..pos + n].fill(0);
        }
        pos += n;
    }
    let result = detect(&path, &bytes);
    let t = |i: f64| (i * 1001. / 30000. * 1e6).round() / 1e6;
    assert_eq!(
        result.unscanned,
        [span(t(3.), t(32.)), span(t(115.), t(128.))]
    );
}
