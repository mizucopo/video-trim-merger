//! Keep the cheap fixed-rate scan for healthy inputs. After a decode failure
//! recheck the boundary at source frame resolution, then restart at sync samples.
use super::*;
use crate::progress::{Progress, timed_progress};
use std::io::BufRead;

mod hevc;

#[derive(Debug, Default)]
pub(crate) struct CapScan {
    pub(crate) ranges: Vec<Span>,
    pub(crate) unscanned: Vec<Span>,
}

// Never turn process, filter, filesystem or cancellation errors into edits.
fn damaged_input(stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if [
        "unrecognized option",
        "option not found",
        "no such filter",
        "error opening output",
        "decoder not found",
        "unknown decoder",
        "error applying option",
        "error initializing filter",
        "permission denied",
        "no space left",
        "cannot allocate memory",
    ]
    .iter()
    .any(|error| text.contains(error))
    {
        return false;
    }
    text.lines().any(|line| {
        (line.starts_with("[vist#")
            || line.starts_with("[in#")
            || line.starts_with("[hevc @")
            || line.starts_with("[h264 @")
            || line.starts_with("[mov,"))
            && [
                "invalid data found when processing input",
                "invalid nal unit",
                "error splitting the input",
                "error while decoding",
                "corrupt input packet",
                "partial file",
                "missing picture",
                "error parsing nal",
                "error submitting packet to decoder: invalid data",
                "decode_slice_header error",
                "could not find ref with poc",
            ]
            .iter()
            .any(|message| line.contains(message))
    })
}

enum Failure {
    Input,
    Other(String),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

const GRAY: &str = "scale=64:36:flags=area,format=gray";
const STRICT: [&str; 8] = [
    "-v",
    "error",
    "-nostdin",
    "-xerror",
    "-err_detect",
    "explode",
    "-ec",
    "0",
];

fn decode(
    command: &mut Command,
    operation: Option<&Operation>,
    mut on_frame: impl FnMut(Luma),
) -> Result<bool, String> {
    command.args([
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "-threads:v",
        "1",
        "pipe:1",
    ]);
    let result = read_with_diagnostics(
        command,
        operation,
        None,
        |mut stdout| {
            let mut pixels = [0; SAMPLE_BYTES];
            while stdout.read(&mut pixels[..1])? != 0 {
                stdout.read_exact(&mut pixels[1..])?;
                on_frame(Luma::sample(&pixels));
            }
            Ok(())
        },
        |tool, stderr| {
            if damaged_input(stderr) {
                Failure::Input
            } else {
                Failure::Other(command_error(tool, stderr))
            }
        },
    );
    match result {
        Ok(((), stderr)) => Ok(!damaged_input(&stderr)),
        Err(Failure::Input) => Ok(false),
        Err(Failure::Other(error)) => Err(error),
    }
}

pub(crate) fn scan_caps(
    clip: &Clip,
    operation: Option<&Operation>,
    mut on_progress: impl FnMut(f64),
    on_recovery: &mut dyn FnMut(Progress),
) -> Result<CapScan, String> {
    check_cancelled(operation)?;
    clip.verify()?;
    let mut command = ffmpeg()?;
    input_options(command.args(STRICT))
        .arg("-i")
        .arg(&clip.path)
        .args([
            "-map",
            &format!("0:{}", clip.video_index()),
            "-an",
            "-sn",
            "-dn",
            "-vf",
        ])
        .arg(format!(
            "setpts=PTS-STARTPTS,fps={SAMPLE_RATE}:start_time=0,{GRAY}"
        ));

    let mut last_progress: Option<(Instant, f64)> = None;
    let mut report = |seconds: f64| {
        let now = Instant::now();
        if last_progress.is_none_or(|(last, previous)| {
            seconds > previous
                && (seconds == clip.duration || now.duration_since(last) >= SCAN_PROGRESS_INTERVAL)
        }) {
            on_progress(seconds);
            last_progress = Some((now, seconds));
        }
    };
    let mut frames = Vec::new();
    let complete = decode(&mut command, operation, |frame| {
        frames.push(frame);
        report((frames.len() as f64 / SAMPLE_RATE as f64).min(clip.duration));
    })?;
    clip.verify()?;
    let result = if complete {
        if frames.is_empty() {
            return Err("スキャンに使える映像フレームがありません。".into());
        }
        CapScan {
            ranges: cap_ranges(&frames, clip.duration),
            unscanned: Vec::new(),
        }
    } else {
        recover(clip, operation, frames, &mut report, on_recovery)?
    };
    clip.verify()?;
    report(clip.duration);
    check_cancelled(operation)?;
    Ok(result)
}

const BAD_TIME: &str = "検査できなかった映像の時刻を特定できません。";

struct Picture {
    pts: i64,
    duration: i64,
    key: bool,
    location: Option<(u64, usize)>,
    luma: Option<Luma>,
}

fn pictures(
    clip: &Clip,
    start: f64,
    operation: Option<&Operation>,
    mut on_packet: impl FnMut(i64),
) -> Result<Vec<Picture>, String> {
    let mut command = ffprobe()?;
    input_options(command.args([
        "-v",
        "error",
        "-select_streams",
        &clip.video_index().to_string(),
    ]));
    if start > 0. {
        command.args([
            "-read_intervals",
            &format!("{:.6}%", clip.video_start() + start),
        ]);
    }
    command
        .args([
            "-show_packets",
            "-show_entries",
            "packet=pts,duration,flags,pos,size",
            "-of",
            "compact=p=1:nk=0",
            "-i",
        ])
        .arg(&clip.path);
    let mut pictures = run_streaming(&mut command, operation, |reader| {
        let mut packets = Vec::new();
        for line in reader.lines() {
            let line = line?;
            if !line.starts_with("packet|") {
                continue;
            }
            let field = |name: &str| line.split('|').find_map(|part| part.strip_prefix(name));
            let number = |name| {
                field(name)
                    .and_then(|s| s.parse::<i64>().ok())
                    .ok_or_else(|| io::Error::other(BAD_TIME))
            };
            let flags = field("flags=").unwrap_or_default();
            if flags.contains('D') {
                continue;
            }
            let location = field("pos=")
                .and_then(|s| s.parse().ok())
                .zip(field("size=").and_then(|s| s.parse().ok()));
            let pts = number("pts=")?;
            on_packet(pts);
            packets.push(Picture {
                pts,
                duration: number("duration=")?,
                key: flags.contains('K'),
                location,
                luma: None,
            });
        }
        Ok(packets)
    })?;
    pictures.sort_unstable_by_key(|p| p.pts);
    if pictures
        .iter()
        .any(|p| p.duration <= 0 || p.pts.checked_add(p.duration).is_none())
        || pictures.windows(2).any(|pair| pair[0].pts == pair[1].pts)
    {
        return Err(BAD_TIME.into());
    }
    Ok(pictures)
}

// Request every real frame, including the fraction of a sampling interval
// next to a fault. The muxer's input PTS identifies the *decoded* picture;
// neither packet presence nor an fps filter proves that it was readable.
fn inspect(
    clip: &Clip,
    operation: Option<&Operation>,
    start: f64,
    pictures: &mut [Picture],
    mut progress: impl FnMut(i64),
) -> Result<usize, String> {
    let folder = tempfile::tempdir().map_err(|e| e.to_string())?;
    let times = folder.path().join("times");
    let mut command = ffmpeg()?;
    input_options(command.args(STRICT).args(["-threads:v", "1", "-copyts"]));
    if start > 0. {
        command.args(["-ss", &format!("{:.6}", start + clip.preview_offset)]);
    }
    command
        .arg("-i")
        .arg(&clip.path)
        .args([
            "-map",
            &format!("0:{}", clip.video_index()),
            "-vf",
            GRAY,
            "-fps_mode",
            "passthrough",
            "-stats_mux_pre_fmt",
            "{ptsi}",
            "-stats_mux_pre",
        ])
        .arg(&times);
    let mut frames = Vec::new();
    decode(&mut command, operation, |frame| {
        if let Some(picture) = pictures.get(frames.len()) {
            progress(picture.pts);
        }
        frames.push(frame);
    })?;
    if frames.is_empty() {
        // Skip this failed sync sample, even if no output was produced.
        return Ok(1);
    }
    let times = fs::read_to_string(times).map_err(|e| e.to_string())?;
    if frames.len() != times.lines().count() {
        return Err(BAD_TIME.into());
    }
    let mut consumed = 0;
    for (frame, pts) in frames.into_iter().zip(times.lines()) {
        let pts = pts.parse::<i64>().map_err(|_| BAD_TIME)?;
        let index = pictures[consumed..]
            .binary_search_by_key(&pts, |p| p.pts)
            .map_err(|_| BAD_TIME)?;
        // A decoder can silently drop a corrupt packet. A later dependent
        // picture is not proof that its references were reconstructed.
        if index != 0 && !pictures[consumed + index].key {
            break;
        }
        consumed += index;
        pictures[consumed].luma = Some(frame);
        consumed += 1;
    }
    Ok(consumed.max(1))
}

fn recover(
    clip: &Clip,
    operation: Option<&Operation>,
    mut frames: Vec<Luma>,
    report: &mut impl FnMut(f64),
    progress: &mut dyn FnMut(Progress),
) -> Result<CapScan, String> {
    let (num, den) = clip.video()["time_base"]
        .as_str()
        .and_then(|s| s.split_once('/'))
        .ok_or(BAD_TIME)?;
    let tick =
        num.parse::<f64>().map_err(|_| BAD_TIME)? / den.parse::<f64>().map_err(|_| BAD_TIME)?;
    if !tick.is_finite() || tick <= 0. {
        return Err(BAD_TIME.into());
    }
    let origin =
        number(clip.video(), "start_pts").map_or_else(|| clip.video_start(), |pts| pts * tick);
    let time = |pts: i64| ((pts as f64 * tick - origin) * 1e6).round() / 1e6;
    // Rewind past the fps filter's buffered samples. ffprobe seeks back
    // to a sync point, including for recordings with long GOPs.
    let sampled = frames.len() as f64 / SAMPLE_RATE as f64;
    let rewind = (sampled - 2.).max(0.);
    // Packet timestamps measure the re-read, not successfully scanned frames.
    let mut packets = {
        let mut reading = timed_progress(
            progress,
            "読み取りエラー後の映像の時刻を確認中",
            &clip.name,
            rewind,
            clip.duration - rewind,
        );
        pictures(clip, rewind, operation, |pts| reading(time(pts)))?
    };
    progress(Progress::step("キャップスキャンを再開中", &clip.name));
    let first = packets.first().map_or(0., |p| time(p.pts).max(0.));
    if packets.is_empty() && !frames.is_empty() {
        return Err(BAD_TIME.into());
    }
    if first > sampled && rewind > 0. {
        return Err(BAD_TIME.into());
    }
    let mut next = 0;
    while next < packets.len() {
        check_cancelled(operation)?;
        let start = time(packets[next].pts).max(0.);
        report(start);
        next += inspect(clip, operation, start, &mut packets[next..], |pts| {
            report(time(pts).min(clip.duration))
        })?;
        // Only an independent keyframe can re-establish a valid reference chain.
        while next < packets.len() && !packets[next].key {
            next += 1;
        }
    }
    if clip.probe.is_mp4_family()
        && clip.video()["codec_name"] == "hevc"
        && clip.video()["has_b_frames"] == 0
    {
        hevc::recover(clip, operation, &mut packets, progress)?;
    }

    // The fixed-rate prefix is trustworthy up to the start of the re-read.
    // From there use actual presentation times, including low and variable rates.
    let prefix = if rewind > 0. {
        first.min(clip.duration)
    } else {
        0.
    };
    frames.truncate((prefix * SAMPLE_RATE as f64).ceil() as usize);
    Ok(collect_runs(&packets, frames, prefix, clip.duration, time))
}

fn collect_runs(
    packets: &[Picture],
    mut frames: Vec<Luma>,
    mut end: f64,
    duration: f64,
    time: impl Fn(i64) -> f64,
) -> CapScan {
    let mut result = CapScan::default();
    let mut times: Vec<_> = (0..frames.len())
        .map(|i| i as f64 / SAMPLE_RATE as f64)
        .collect();
    for (index, picture) in packets.iter().enumerate() {
        let Some(frame) = picture.luma else { continue };
        let from = time(picture.pts).max(0.);
        let mut stop = picture.pts + picture.duration;
        if let Some(next) = packets.get(index + 1) {
            // Some containers round a duration down by one time-base tick.
            // Never extend over a missing picture, even for a single tick.
            if stop > next.pts
                || (picture.duration > 1 && next.luma.is_some() && next.pts.abs_diff(stop) == 1)
            {
                stop = next.pts;
            }
        }
        let to = time(stop).min(duration);
        if from >= to {
            continue;
        }
        if from > end {
            result.finish_run(&frames, &times, end, from);
            frames.clear();
            times.clear();
        }
        times.push(from);
        frames.push(frame);
        end = to;
    }
    result.finish_run(&frames, &times, end, duration);
    result
}

impl CapScan {
    fn finish_run(&mut self, frames: &[Luma], times: &[f64], end: f64, next: f64) {
        self.ranges.extend(cap_ranges_at(frames, end, |i| times[i]));
        if end < next {
            self.unscanned.push(Span {
                start: end,
                end: next,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_errors_are_not_input_damage() {
        let input = "[hevc @ 0x0] Invalid NAL unit size";
        assert!(damaged_input(input.as_bytes()));
        for error in [
            "Unrecognized option 'stats_mux_pre'.",
            "No such filter: scale",
            "Error opening output file",
            "Permission denied",
        ] {
            assert!(!damaged_input(format!("{input}\n{error}").as_bytes()));
        }
    }

    #[test]
    fn variable_rate_runs_keep_actual_times_and_split_only_at_gaps() {
        let picture = |pts, duration, value: Option<u8>| Picture {
            pts,
            duration,
            key: true,
            location: None,
            luma: value.map(|v| Luma::sample(&[v; SAMPLE_BYTES])),
        };
        let packets = [
            picture(0, 333, Some(255)),
            picture(333, 333, Some(0)),
            picture(667, 666, Some(0)),
            picture(1333, 1, None),
            picture(1334, 500, Some(255)),
        ];
        let scan = collect_runs(&packets, Vec::new(), 0., 1.834, |pts| pts as f64 / 1000.);
        assert_eq!(
            scan.ranges,
            [Span {
                start: 0.333,
                end: 1.333
            }]
        );
        assert_eq!(
            scan.unscanned,
            [Span {
                start: 1.333,
                end: 1.334
            }]
        );
    }
}
