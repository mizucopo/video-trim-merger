//! Localize unreadable pictures before planning audio repairs. Packet times
//! alone cannot tell us whether a dependent picture can still be decoded.
use super::*;
use std::collections::HashSet;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

#[cfg(test)]
mod decode_trial;

fn inspection_windows(edit: &Edit) -> Vec<Span> {
    let clip = &edit.clip;
    // ffconcat cuts on DTS. Reordered pictures can require packets
    // outside the presentation interval and need the existing fallback.
    if clip.video()["has_b_frames"] != 0
        || !matches!(clip.video()["codec_name"].as_str(), Some("h264" | "hevc"))
        || !clip.probe.is_mp4_family()
    {
        return Vec::new();
    }
    let mut windows = Vec::<Span>::new();
    // Include preroll for decoding and lookahead for cuts near damaged
    // pictures. Avoid decoding a long recording between distant cuts.
    for span in &edit.kept {
        let start = (span.start - 2.).max(0.);
        let end = (span.end + 2.).min(clip.duration);
        if let Some(prev) = windows.last_mut().filter(|w| w.end >= start) {
            prev.end = end;
        } else {
            windows.push(Span { start, end });
        }
    }
    windows
}

#[derive(Clone, Copy)]
struct Window<'a> {
    source: usize,
    index: usize,
    offset: f64,
    clip: &'a Clip,
    span: Span,
}

impl Window<'_> {
    // Limit simultaneous decoder surfaces, packet tables and sustained input
    // bandwidth. For unknown sizes and very large recordings keep a single reader.
    fn can_pair(self) -> bool {
        self.span.length() >= 4.
            && (1..=3840 * 2160)
                .contains(&(u64::from(self.clip.width) * u64::from(self.clip.height)))
            && number(self.clip.video(), "nb_frames").is_some_and(|n| n > 0. && n <= 1_000_000.)
            && number(&self.clip.probe.format, "bit_rate")
                .is_some_and(|rate| rate > 0. && rate <= 64_000_000.)
    }
}

pub(crate) fn exclude_bad_video(
    plan: &mut Plan,
    operation: &Operation,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), String> {
    let parallel = thread::available_parallelism().is_ok_and(|n| n.get() >= 4);
    diagnose(plan, operation, progress, parallel)
}

fn diagnose(
    plan: &mut Plan,
    operation: &Operation,
    progress: &mut dyn FnMut(Progress),
    parallel: bool,
) -> Result<(), String> {
    let mut damage = Vec::new();
    let mut windows = Vec::new();
    let mut duration = 0.;
    for (source, edit) in plan.adopted_edits().enumerate() {
        damage.push(Vec::<Span>::new());
        for span in inspection_windows(edit) {
            windows.push(Window {
                source,
                index: windows.len(),
                offset: duration,
                clip: &edit.clip,
                span,
            });
            duration += span.length();
        }
    }
    let total = windows.len();
    let mut verified = vec![Some(Vec::<i64>::new()); damage.len()];
    let mut clock = ProgressClock::default();
    let mut emit = |clip: &Clip, completed, processed| {
        progress(Progress::Timed {
            label: "映像を検査中",
            detail: format!("{total}区間のうち{completed}区間完了（{}）", clip.name),
            processed,
            duration,
        });
    };
    let mut report = |job: Window<'_>, time: Option<f64>| {
        let processed = match time {
            Some(time) if time > job.span.start && time < job.span.end => {
                let seconds = job.offset + (time - job.span.start);
                if !clock.advance(seconds) {
                    return;
                }
                Some(seconds)
            }
            Some(_) => return,
            None => (job.index > 0).then_some(job.offset),
        };
        emit(job.clip, job.index, processed);
    };
    let mut finish = |job: Window<'_>, result: Inspection| {
        let pts = &mut verified[job.source];
        if let (Some(previous), Some(current)) = (pts.as_mut(), result.verified) {
            // Seeking for a later window may return an earlier key frame.
            let skip = previous
                .last()
                .map_or(0, |last| current.partition_point(|p| p <= last));
            previous.extend_from_slice(&current[skip..]);
        } else {
            *pts = None;
        }
        let damage = &mut damage[job.source];
        for gap in result.gaps {
            if let Some(prev) = damage.last_mut().filter(|d| d.end >= gap.start) {
                prev.end = prev.end.max(gap.end);
            } else {
                damage.push(gap);
            }
        }
    };
    let mut remaining = windows.as_slice();
    while let Some((&first, rest)) = remaining.split_first() {
        operation.check_cancelled()?;
        if parallel
            && first.can_pair()
            && let Some(&second) = rest.first().filter(|w| w.can_pair())
        {
            let timer = Timer::new("diagnosis", "ffprobe_pair").decoder("cpu");
            inspect_pair([first, second], operation, &mut report, &mut finish)?;
            timer.finish();
            remaining = &rest[1..];
        } else {
            let timer = Timer::new("diagnosis", "ffprobe").decoder("cpu");
            report(first, None);
            let result = inspect(media::ffprobe()?, first, operation, |time| {
                report(first, Some(time))
            })?;
            finish(first, result);
            timer.finish();
            remaining = rest;
        }
    }
    operation.check_cancelled()?;
    if let Some(last) = windows.last() {
        emit(last.clip, total, Some(duration));
    }
    for (edit, pts) in plan
        .edits
        .iter_mut()
        .filter(|e| !e.kept.is_empty())
        .zip(verified)
    {
        edit.verified_video_pts = pts.unwrap_or_default();
    }
    plan.exclude_bad_video(damage)
}

// Keep ffprobe's decoder settings unchanged. Frame threading can change the
// decoded PTS set for a damaged GOP. Only overlap independent invocations.
fn inspect_pair(
    pair: [Window<'_>; 2],
    operation: &Operation,
    report: &mut impl FnMut(Window<'_>, Option<f64>),
    finish: &mut impl FnMut(Window<'_>, Inspection),
) -> Result<(), String> {
    let batch = &Operation::default();
    thread::scope(|scope| {
        let workers = pair.map(|job| {
            // Tool paths are task-local to the export thread.
            let command = media::ffprobe();
            let (tx, rx) = mpsc::sync_channel(1);
            let worker = scope.spawn(move || {
                let mut clock = ProgressClock::default();
                inspect(command?, job, batch, |time| {
                    if clock.advance(time - job.span.start) {
                        let _ = tx.try_send(time);
                    }
                })
            });
            (job, rx, worker)
        });
        // Drain in timeline order, even when the second process finishes first.
        // A blocked stdout reader is interrupted by its existing child watcher.
        let result = workers.into_iter().try_for_each(|(job, rx, worker)| {
            report(job, None);
            loop {
                operation.check_cancelled()?;
                match rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(time) => report(job, Some(time)),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            let result = worker.join();
            operation.check_cancelled()?;
            finish(
                job,
                result.map_err(|_| "映像の検査結果を取得できませんでした。")??,
            );
            Ok(())
        });
        if result.is_err() {
            batch.cancel();
        }
        result
    })
}

struct Picture {
    pts: i64,
    duration: i64,
    key: bool,
}

#[derive(Default)]
struct Scan {
    packets: Vec<Picture>,
    decoded: HashSet<i64>,
    ambiguous: bool,
    corrupt_packet: bool,
}

fn scan(reader: impl BufRead, mut progress: impl FnMut(i64)) -> io::Result<Scan> {
    let mut scan = Scan::default();
    for line in reader.lines() {
        let line = line?;
        let field = |key| line.split('|').find_map(|f| f.strip_prefix(key));
        let number = |key| field(key).and_then(|s| s.parse::<i64>().ok());
        if line.starts_with("packet|") {
            let flags = field("flags=").unwrap_or_default();
            scan.corrupt_packet |= flags.contains('C');
            if flags.contains('D') {
                continue;
            }
            if let (Some(pts), Some(duration)) = (number("pts="), number("duration=")) {
                scan.ambiguous |= number("dts=") != Some(pts);
                progress(pts);
                scan.packets.push(Picture {
                    pts,
                    duration,
                    key: flags.contains('K'),
                });
            } else {
                scan.ambiguous = true;
            }
        } else if line.starts_with("frame|") {
            if let Some(pts) = number("pts=") {
                scan.ambiguous |= !scan.decoded.insert(pts);
            } else {
                scan.ambiguous = true;
            }
        }
    }
    Ok(scan)
}

fn inspection_input(command: &mut Command, clip: &Clip) {
    media::input_options(command.args([
        "-v",
        "error",
        "-err_detect",
        "explode",
        "-ec",
        "0",
        "-select_streams",
        &clip.video_index().to_string(),
        "-show_packets",
        "-show_frames",
        "-show_entries",
        "packet=pts,dts,duration,flags:frame=pts",
        "-of",
        "compact=p=1:nk=0",
    ]))
    .arg("-i")
    .arg(&clip.path);
}

struct Inspection {
    gaps: Vec<Span>,
    verified: Option<Vec<i64>>,
}

fn inspect(
    mut command: Command,
    job: Window<'_>,
    operation: &Operation,
    mut progress: impl FnMut(f64),
) -> Result<Inspection, String> {
    let Window {
        clip, span: window, ..
    } = job;
    let origin = clip.video_start();
    let start = if window.start == 0. {
        String::new()
    } else {
        format!("{:.6}", origin + window.start)
    };
    let end = if window.end == clip.duration {
        String::new()
    } else {
        format!("{:.6}", origin + window.end)
    };
    if !start.is_empty() || !end.is_empty() {
        command.args(["-read_intervals", &format!("{start}%{end}")]);
    }
    inspection_input(&mut command, clip);
    let time_base = clip.video()["time_base"]
        .as_str()
        .and_then(|s| ratio(s, '/'));
    // ffprobe can silently skip a picture, even with -err_detect explode.
    // Compare decoded PTS against independently demuxed samples.
    let (mut scan, diagnostics) = media::read_with_diagnostics(
        &mut command,
        Some(operation),
        None,
        |reader| {
            scan(reader, |pts| {
                if let Some((num, den)) = time_base {
                    progress(pts as f64 * f64::from(num) / f64::from(den) - origin);
                }
            })
        },
        media::command_error,
    )?;
    let errors = String::from_utf8_lossy(&diagnostics);
    if !scan.ambiguous && scan.packets.iter().all(|p| scan.decoded.contains(&p.pts)) {
        // Absence of a gap alone does not qualify a source for HW decoding.
        // Do not change the existing CPU damage/recovery decision.
        let clean = !scan.corrupt_packet
            && diagnostics.is_empty()
            && decoder::eligible(clip)
            && time_base.is_some()
            && scan.packets.first().is_some_and(|p| p.key)
            && scan.packets.len() == scan.decoded.len()
            && (window.start != 0.
                || window.end != clip.duration
                || number(clip.video(), "nb_frames") == Some(scan.packets.len() as f64))
            && scan.packets.iter().all(|p| p.duration > 0)
            && scan
                .packets
                .windows(2)
                .all(|p| p[0].pts.checked_add(p[0].duration) == Some(p[1].pts));
        return Ok(Inspection {
            gaps: Vec::new(),
            verified: clean.then(|| scan.packets.into_iter().map(|p| p.pts).collect()),
        });
    }
    let invalid = || {
        format!(
            "{} の破損した映像の範囲を特定できないため、書き出しを中止します。",
            clip.name
        )
    };
    let (num, den) = time_base.ok_or_else(invalid)?;
    // Clip duration/start are reported to microseconds. At 30000/1001
    // the exact last tick can otherwise leave a fraction of a frame.
    let time = |pts: i64| {
        let seconds = pts as f64 * f64::from(num) / f64::from(den) - origin;
        (seconds * 1_000_000.).round() / 1_000_000.
    };
    scan.packets.sort_by_key(|p| p.pts);
    if scan.ambiguous
        || scan.packets.is_empty()
        || errors.to_ascii_lowercase().contains("input/output error")
        // With no decoder diagnostics require a working decoder and an
        // independently decodable start, not just the absence of output.
        || ((scan.decoded.is_empty() || !scan.packets[0].key || !errors.is_empty())
        && !errors.lines().any(|line| {
            let lower = line.to_ascii_lowercase();
            (line.starts_with("[hevc @") || line.starts_with("[h264 @"))
                && [
                    "nal unit",
                    "reference",
                    "ref with poc",
                    "decode_slice",
                    "error while decoding",
                    "missing picture",
                    "invalid data",
                    "no frame!",
                    "slice header",
                ]
                .iter()
                .any(|e| lower.contains(e))
        }))
        || scan
            .packets
            .windows(2)
            .any(|p| p[0].pts.checked_add(p[0].duration) != Some(p[1].pts))
    {
        return Err(invalid());
    }
    let mut gaps = Vec::<Span>::new();
    let mut lost_reference = false;
    for packet in scan.packets {
        let end = packet
            .pts
            .checked_add(packet.duration)
            .ok_or_else(invalid)?;
        if packet.duration <= 0 {
            return Err(invalid());
        }
        let decoded = scan.decoded.remove(&packet.pts);
        if !decoded {
            lost_reference = true;
        } else if packet.key {
            lost_reference = false;
        }
        // Concealment can emit an apparently valid picture with missing
        // references. Resume at an independently decoded sync sample.
        if lost_reference {
            let start = time(packet.pts).max(0.);
            let end = time(end).min(clip.duration);
            if let Some(last) = gaps.last_mut().filter(|g| g.end == start) {
                last.end = end;
            } else if start < end {
                gaps.push(Span { start, end });
            }
        }
    }
    if !scan.decoded.is_empty() {
        return Err(invalid());
    }
    Ok(Inspection {
        gaps,
        verified: None,
    })
}

// A trim filter runs *after* the decoder. Bound its input too, so that
// decoder preroll or read-ahead cannot cross a known bad reference. The
// original input still supplies audio, including samples across cut points.
pub(super) fn bounded_input(
    command: &mut Command,
    edit: &Edit,
    span: Span,
    offset: f64,
    folder: &Path,
) -> Result<tempfile::TempDir, String> {
    let root = tempfile::tempdir_in(folder).map_err(|e| e.to_string())?;
    let file = concat_source(&edit.clip.path, root.path(), 0)?;
    let origin = edit.clip.video_start();
    let start = edit
        .video_damage
        .iter()
        .rev()
        .find(|d| d.end <= span.start)
        .map_or(0., |d| d.end)
        .max(span.start - 2.);
    let end = edit
        .video_damage
        .iter()
        .find(|d| d.start >= span.end)
        .map_or(edit.clip.duration, |d| d.start);
    let manifest = root.path().join("window.ffconcat");
    // Seeking one microsecond before the first usable key would select
    // the damaged GOP instead. Trim still uses the exact requested start.
    let seek = origin + start + if start > 0. { 0.000_001 } else { 0. };
    fs::write(
        &manifest,
        format!(
            "ffconcat version 1.0\nfile {file}\ninpoint {seek:.6}\noutpoint {:.6}\n",
            origin + end
        ),
    )
    .map_err(|e| e.to_string())?;
    command.args(["-itsoffset", &format!("{:.6}", seek - offset)]);
    concat_input(command, &manifest, cfg!(unix));
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_packet_disqualifies_device_even_with_matching_pts() {
        let data = b"packet|pts=0|dts=0|duration=1|flags=K_C\nframe|pts=0\n";
        let scan = scan(&data[..], |_| {}).unwrap();
        assert!(!scan.ambiguous && scan.decoded.contains(&scan.packets[0].pts));
        assert!(scan.corrupt_packet);
    }

    #[test]
    fn reports_only_packet_times_used_by_the_inspection() {
        let mut times = Vec::new();
        let output = b"packet|pts=0|dts=0|duration=10|flags=D\n\
                       packet|pts=10|dts=10|duration=10|flags=K\n\
                       frame|pts=10\n\
                       packet|pts=20|dts=20|duration=10\n\
                       packet|pts=N/A|dts=30|duration=10\n";
        let scan = scan(&output[..], |pts| times.push(pts)).unwrap();
        assert_eq!(times, [10, 20]);
        assert!(scan.ambiguous);
        assert_eq!(scan.decoded.len(), 1);
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn paired_inspection_matches_serial_damage_errors_and_cancellation() {
        let input = tempfile::tempdir().unwrap();
        let first = input.path().join("private-first.mp4");
        let second = input.path().join("private-second.mp4");
        partial::tests::video_fixture(&first, "testsrc2=size=160x96:rate=8:duration=8");
        fs::copy(&first, &second).unwrap();
        let packets = packet_tracks(&second, &[Some(0)], false, None).unwrap();
        let mut bytes = fs::read(&second).unwrap();
        // A broken reference in the middle and an unreadable tail.
        for index in [10, 62, 63] {
            let (pos, size) = packets[0][index].location.unwrap();
            bytes[pos as usize..pos as usize + size].fill(0xff);
        }
        fs::write(&second, bytes).unwrap();
        let (clips, warnings) = media::discover(input.path()).unwrap();
        let make_plan = || {
            let request = [first.as_path(), second.as_path()].map(|path| {
                let id = clips.iter().find(|clip| clip.path == path).unwrap().id;
                serde_json::json!({"id":id,"exclusions":[]})
            });
            Plan::new(
                &clips,
                serde_json::from_value(Value::Array(request.into())).unwrap(),
                &warnings,
            )
            .unwrap()
        };
        let op = Operation::default();
        let mut serial = make_plan();
        diagnose(&mut serial, &op, &mut |_| {}, false).unwrap();
        let mut paired = make_plan();
        let trace = tempfile::tempdir().unwrap();
        let log = timing::Log::new(Some(trace.path()));
        log.record(|| diagnose(&mut paired, &op, &mut |_| {}, true))
            .unwrap();
        let text = fs::read_to_string(trace.path().join("export-timing.log")).unwrap();
        assert!(text.contains("method=ffprobe_pair"));
        assert!(!text.contains("private"));
        assert_eq!(serial.duration, paired.duration);
        assert!(paired.edits[0].video_damage.is_empty());
        assert_eq!(paired.edits[1].video_damage.len(), 2);
        for (before, after) in serial.edits.iter().zip(&paired.edits) {
            assert_eq!(before.video_damage, after.video_damage);
            assert_eq!(before.kept, after.kept);
        }

        let mut plan = make_plan();
        plan.edits[1].clip.probe.format["bit_rate"] = 65_000_000.into();
        let serial_log = timing::Log::new(Some(input.path()));
        serial_log
            .record(|| diagnose(&mut plan, &op, &mut |_| {}, true))
            .unwrap();
        let text = fs::read_to_string(input.path().join("export-timing.log")).unwrap();
        assert_eq!(text.matches("method=ffprobe ").count(), 2);

        let mut plan = make_plan();
        let cancel = Operation::default();
        let result = diagnose(
            &mut plan,
            &cancel,
            &mut |event| {
                if matches!(
                    event,
                    Progress::Timed {
                        processed: Some(_),
                        ..
                    }
                ) {
                    cancel.cancel();
                }
            },
            true,
        );
        assert_eq!(result.unwrap_err(), crate::operation::CANCELLED);
        assert!(plan.edits.iter().all(|edit| edit.video_damage.is_empty()));

        let paths: media::tools::ToolPaths = serde_json::from_value(serde_json::json!({
            "ffmpeg": "", "ffprobe": "relative.exe"
        }))
        .unwrap();
        let error = paths
            .run(|| diagnose(&mut plan, &op, &mut |_| {}, true))
            .unwrap_err();
        assert!(error.contains("絶対パス"));
        assert!(!op.is_cancelled());

        // A truncated file may fail at demux time. Preserve the original result.
        let mut truncated = make_plan();
        let mut baseline = make_plan();
        let bytes = fs::read(&second).unwrap();
        fs::write(&second, &bytes[..bytes.len() / 2]).unwrap();
        let expected = diagnose(&mut baseline, &op, &mut |_| {}, false);
        let actual = diagnose(&mut truncated, &op, &mut |_| {}, true);
        assert_eq!(actual.is_ok(), expected.is_ok());
        assert_eq!(baseline.edits[1].kept, truncated.edits[1].kept);

        // Simulate a source disappearing after the plan was validated.
        plan.edits[0].clip.path = input.path().join("missing-first.mp4");
        plan.edits[1].clip.path = input.path().join("missing-second.mp4");
        let original = diagnose(&mut plan, &op, &mut |_| {}, false).unwrap_err();
        assert_eq!(
            diagnose(&mut plan, &op, &mut |_| {}, true).unwrap_err(),
            original
        );
        assert!(!op.is_cancelled());
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn measures_the_inspected_windows_across_one_or_more_clips() {
        let input = tempfile::tempdir().unwrap();
        for (name, duration) in [("long.mp4", 600), ("next.mp4", 12)] {
            partial::tests::video_fixture(
                &input.path().join(name),
                &format!("color=red:size=64x48:rate=2:duration={duration}"),
            );
        }
        let (clips, warnings) = media::discover(input.path()).unwrap();
        let id = |name| clips.iter().find(|clip| clip.name == name).unwrap().id;
        let edits = [
            serde_json::json!({"id": id("long.mp4"), "exclusions": [
                {"kind":"manual","start":1,"end":2},
                {"kind":"manual","start":300,"end":500}
            ]}),
            serde_json::json!({"id": id("next.mp4"), "exclusions": []}),
        ];
        // Preroll and lookahead merge the first cut. Only [0,302) and
        // [498,600) contribute time for the long clip.
        for (count, expected) in [(1, 404.), (2, 416.)] {
            let requests = serde_json::from_value(Value::Array(edits[..count].to_vec())).unwrap();
            let mut plan = Plan::new(&clips, requests, &warnings).unwrap();
            let kept = plan.duration;
            let mut reports = Vec::new();
            exclude_bad_video(&mut plan, &Operation::default(), &mut |event| {
                let Progress::Timed {
                    detail,
                    processed,
                    duration,
                    ..
                } = event
                else {
                    panic!("expected timed inspection progress");
                };
                assert_eq!(duration, expected);
                reports.push((detail, processed));
            })
            .unwrap();
            assert_eq!(plan.duration, kept);
            assert_eq!(reports[0].1, None);
            assert!(reports.iter().any(|(name, time)| {
                name.contains("long.mp4") && time.is_some_and(|t| t > 0. && t < 302.)
            }));
            assert!(
                reports
                    .iter()
                    .any(|(name, time)| name.contains("1区間完了") && *time == Some(302.))
            );
            if count == 2 {
                assert!(
                    reports
                        .iter()
                        .any(|(name, time)| name.contains("next.mp4") && *time == Some(404.))
                );
            }
            assert!(reports.windows(2).all(|pair| pair[0].1 <= pair[1].1));
            assert_eq!(reports.last().unwrap().1, Some(expected));
        }
    }
}
