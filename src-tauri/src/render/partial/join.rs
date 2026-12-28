//! Check a real decoder transition using only the last GOP on the left and
//! the first pictures on the right. The staged files remain the final inputs.
use super::*;
use std::io::Write;

fn invalid() -> RenderError {
    RenderError::Invalid("結合位置の映像時刻、復号またはシークを確認できません。".into())
}

fn last_gop(
    left: &Path,
    count: usize,
    step: f64,
    operation: Option<&Operation>,
) -> Result<(f64, usize), RenderError> {
    // MP4 seeks backwards to a keyframe. Request a single packet at the
    // last picture rather than reading the whole staged file again.
    let mut probe = media::ffprobe()?;
    media::input_options(probe.args(["-v", "error"]))
        .args([
            "-select_streams",
            "v:0",
            "-read_intervals",
            &format!("{:.6}%+#1", (count as f64 - 0.5) * step),
            "-show_entries",
            "packet=pts_time,flags",
            "-of",
            "json",
            "-i",
        ])
        .arg(left);
    let data = read_verification(&mut probe, operation, media::read_bytes)?;
    let summary: Value = serde_json::from_slice(&data).map_err(|_| invalid())?;
    let key = &summary["packets"][0];
    let start = number(key, "pts_time").ok_or_else(invalid)?;
    let first = (start / step).round() as usize;
    if first >= count
        || (first as f64 * step - start).abs() > TICK
        || !key["flags"].as_str().is_some_and(|f| f.contains('K'))
    {
        return Err(invalid());
    }
    let tail = count - first;
    let seek = if first == 0 { 0. } else { start + 0.000_001 };
    Ok((seek, tail))
}

pub(super) fn verify(
    left: &Path,
    right: &Path,
    target: &Value,
    in_band: bool,
    operation: Option<&Operation>,
    progress: &mut dyn FnMut(Progress),
    detail: &str,
) -> Result<(), RenderError> {
    check_cancelled(operation)?;
    progress(Progress::step("つなぎ目の映像設定を確認中", detail));
    let parent = left.parent().ok_or_else(invalid)?;
    let name = |path: &Path| {
        path.file_name()
            .and_then(|s| s.to_str())
            .filter(|s| {
                path.parent() == Some(parent)
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
            })
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    let (num, den) = target_fps(target).ok_or_else(invalid)?;
    let step = f64::from(den) / f64::from(num);
    let frames = |path: &Path| {
        let probe = probe_output(path, operation)?;
        let stream = probe.streams.first().ok_or_else(invalid)?;
        if stream["has_b_frames"] != 0
            || !equal_stream(target, stream, &["codec_name", "width", "height"])
            || number(stream, "start_time").is_none_or(|s| s.abs() > TICK)
        {
            return Err(invalid());
        }
        number(stream, "nb_frames")
            .filter(|n| *n >= 1.)
            .map(|n| n as usize)
            .ok_or_else(invalid)
    };
    let count = frames(left)?;
    let head = frames(right)?.min(3);
    let (seek, tail) = last_gop(left, count, step, operation)?;
    let join = tail as f64 * step;
    let mut list = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    writeln!(
        list,
        "ffconcat version 1.0\nfile {}\ninpoint {seek:.6}\nduration {join:.6}\nfile {}",
        name(left)?,
        name(right)?
    )
    .map_err(|e| e.to_string())?;
    let manifest = list.into_temp_path();
    let folder = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let path = folder.path().join("join.mp4");
    let mut command = output_command()?;
    // Keep the video clock even when an AAC packet precedes the seek.
    command.arg("-copyts");
    concat_input(&mut command, &manifest, true);
    command.args([
        "-map",
        "0:v:0",
        "-c:v",
        "copy",
        "-frames:v",
        &(tail + head).to_string(),
        "-movie_timescale",
        "1000000",
        "-avoid_negative_ts",
        "disabled",
    ]);
    if let Some(tag @ ("avc1" | "avc3" | "hvc1" | "hev1")) = target["codec_tag_string"].as_str() {
        command.args(["-tag:v", tag]);
    }
    if let Some((1, scale)) = target["time_base"].as_str().and_then(|v| ratio(v, '/')) {
        command.args(["-video_track_timescale", &scale.to_string()]);
    }
    let duration = (tail + head) as f64 * step;
    let timer = Timer::new("mux", "preflight_copy");
    run_with_progress(
        command.arg(&path),
        operation,
        None,
        timed_progress(
            progress,
            "つなぎ目の検証用映像を連結中",
            detail,
            0.,
            duration,
        ),
    )?;
    timer.finish();
    let staged = packet_tracks_with_progress(
        &path,
        &[Some(0)],
        false,
        operation,
        timed_progress(progress, "つなぎ目の時刻を検証中", detail, 0., duration),
    )?;
    if staged[0].len() != tail + head
        || !staged[0][0].key
        || !staged[0][tail].key
        || staged[0].iter().enumerate().any(|(i, p)| {
            p.discard || (p.pts - i as f64 * step).abs() > TICK || (p.length - step).abs() > TICK
        })
    {
        return Err(invalid());
    }
    if in_band {
        splice::verify_encoded(&path, target, &staged[0], operation)
            .map_err(RenderError::Incompatible)?;
    }
    // A decoder can skip pictures and still exit successfully. Count frames
    // both in continuous playback and on a direct seek to the new GOP.
    for (position, expected) in [(None, tail + head), (Some(join + step / 2.), head)] {
        let label = if position.is_none() {
            "つなぎ目の再生を検証中"
        } else {
            "つなぎ目のシークを検証中"
        };
        let timer = if position.is_some() {
            Timer::new("boundary_seek", "preflight")
        } else {
            Timer::new("preflight_decode", "continuous")
        };
        verify_decode(
            &path,
            position,
            expected,
            operation,
            counted_progress(progress, label, detail, expected, "フレーム"),
        )?;
        timer.finish();
    }
    Ok(())
}

fn verify_decode(
    path: &Path,
    position: Option<f64>,
    expected: usize,
    operation: Option<&Operation>,
    mut report: impl FnMut(usize),
) -> Result<(), RenderError> {
    let mut decode = output_command()?;
    decode.args([
        "-err_detect",
        "explode",
        "-ec",
        "0",
        "-abort_on",
        "empty_output",
    ]);
    if let Some(at) = position {
        decode.args(["-noaccurate_seek", "-ss", &format!("{at:.6}")]);
    }
    media::input_options(&mut decode).arg("-i").arg(path).args([
        "-map",
        "0:v:0",
        "-fps_mode:v",
        "passthrough",
        "-progress",
        "pipe:1",
        "-f",
        "null",
        "-",
    ]);
    let decoded = read_verification(&mut decode, operation, |reader| {
        let mut decoded = None;
        for line in reader.split(b'\n') {
            if let Some(count) = String::from_utf8_lossy(&line?)
                .strip_prefix("frame=")
                .and_then(|value| value.trim().parse::<usize>().ok())
            {
                decoded = Some(count);
                report(count);
            }
        }
        Ok(decoded)
    })?;
    if decoded != Some(expected) {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(path: &Path, frames: usize) {
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=160x96:rate=30000/1001",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=sample_rate=48000",
                    "-frames:v",
                    &frames.to_string(),
                    "-c:v",
                    "libx264",
                    "-bf",
                    "0",
                    "-g",
                    "8",
                    "-c:a",
                    "aac",
                    "-movie_timescale",
                    "1000000",
                ])
                .arg(path),
        )
        .unwrap();
    }

    #[test]
    #[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
    fn verifies_single_picture_joins_and_fractional_clocks_without_rewriting_parts() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("part-0.mp4");
        let right = dir.path().join("part-1.mp4");
        fixture(&left, 50);
        fixture(&right, 1);
        let before = fs::read(&left).unwrap();
        let target = &media::probe(&left).unwrap().streams[0];
        verify(&left, &right, target, false, None, &mut |_| {}, "").unwrap();
        verify(&right, &left, target, false, None, &mut |_| {}, "").unwrap();
        // An avc1 track without in-band parameter sets cannot be safely
        // relabelled as avc3 for a switch to a different encoder.
        let mut switched = target.clone();
        switched["codec_tag_string"] = "avc3".into();
        assert!(matches!(
            verify(&left, &right, &switched, true, None, &mut |_| {}, ""),
            Err(RenderError::Incompatible(_))
        ));
        assert_eq!(fs::read(&left).unwrap(), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    #[ignore = "requires local FFmpeg with H.264 and AAC encoders"]
    fn detects_skipped_picture_at_a_join_and_checks_only_the_last_gop() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("part-0.mp4");
        let right = dir.path().join("part-1.mp4");
        fixture(&left, 50);
        fixture(&right, 50);
        let target = &media::probe(&left).unwrap().streams[0];
        let packets = packet_tracks(&left, &[Some(0)], false, None).unwrap();
        let mut data = fs::read(&left).unwrap();
        let wipe = |bytes: &mut [u8], idx: usize| {
            let (pos, size) = packets[0][idx].location.unwrap();
            bytes[pos as usize + 4..pos as usize + size].fill(0xff);
        };
        // Damage outside the sampled window remains the final verifier's job.
        wipe(&mut data, 12);
        fs::write(&left, &data).unwrap();
        verify(&left, &right, target, false, None, &mut |_| {}, "").unwrap();
        wipe(&mut data, 49);
        fs::write(&left, &data).unwrap();
        assert!(matches!(
            verify(&left, &right, target, false, None, &mut |_| {}, ""),
            Err(RenderError::Invalid(_))
        ));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
