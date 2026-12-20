//! Localize unreadable pictures before planning audio repairs. Packet times
//! alone cannot tell us whether a dependent picture can still be decoded.
use super::*;
use std::collections::HashSet;

pub(crate) fn exclude_bad_video(plan: &mut Plan, operation: &Operation) -> Result<(), String> {
    plan.exclude_bad_video(|edit| {
        let clip = &edit.clip;
        // ffconcat cuts on DTS. Reordered pictures can require packets
        // outside the presentation interval and need the existing fallback.
        if clip.video()["has_b_frames"] != 0
            || !matches!(clip.video()["codec_name"].as_str(), Some("h264" | "hevc"))
            || !clip.probe.is_mp4_family()
        {
            return Ok(Vec::new());
        }
        let mut damage = Vec::<Span>::new();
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
        for window in windows {
            for gap in inspect(clip, window, operation)? {
                if let Some(prev) = damage.last_mut().filter(|d| d.end >= gap.start) {
                    prev.end = prev.end.max(gap.end);
                } else {
                    damage.push(gap);
                }
            }
        }
        Ok(damage)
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
}

fn scan(reader: impl BufRead) -> io::Result<Scan> {
    let mut scan = Scan::default();
    for line in reader.lines() {
        let line = line?;
        let field = |key| line.split('|').find_map(|f| f.strip_prefix(key));
        let number = |key| field(key).and_then(|s| s.parse::<i64>().ok());
        if line.starts_with("packet|") {
            let flags = field("flags=").unwrap_or_default();
            if flags.contains('D') {
                continue;
            }
            if let (Some(pts), Some(duration)) = (number("pts="), number("duration=")) {
                scan.ambiguous |= number("dts=") != Some(pts);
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

fn inspect(clip: &Clip, window: Span, operation: &Operation) -> Result<Vec<Span>, String> {
    let mut command = media::ffprobe()?;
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
    // ffprobe can silently skip a picture, even with -err_detect explode.
    // Compare decoded PTS against independently demuxed samples.
    let (mut scan, diagnostics) = media::read_with_diagnostics(
        &mut command,
        Some(operation),
        None,
        scan,
        media::command_error,
    )?;
    let errors = String::from_utf8_lossy(&diagnostics);
    if !scan.ambiguous && scan.packets.iter().all(|p| scan.decoded.contains(&p.pts)) {
        return Ok(Vec::new());
    }
    let invalid = || {
        format!(
            "{} の破損した映像の範囲を特定できないため、書き出しを中止します。",
            clip.name
        )
    };
    let (num, den) = clip.video()["time_base"]
        .as_str()
        .and_then(|s| ratio(s, '/'))
        .ok_or_else(invalid)?;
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
    Ok(gaps)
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
