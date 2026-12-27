use super::*;
use crate::merge_audio::tail_padding;
use std::ops::Range;
use tempfile::NamedTempFile;

const AAC_FRAME: u64 = 1024;

mod repair;

enum ReadEnd {
    Normal,
    VerifiedTail,
    Recovered(recovery::Recovered),
}

// MP4 trims the last decoded AAC frame at the end of the track only.
// A short packet inside a join still decodes to a full 1024 samples.
pub(super) fn partial_aac_frame<'a>(
    stream: &Value,
    duration: f64,
    mut copied: impl Iterator<Item = &'a Packet>,
) -> bool {
    stream["codec_name"] == "aac"
        && stream["profile"] == "LC"
        && number(stream, "sample_rate").is_some_and(|rate| {
            !((duration * rate).round() as u64).is_multiple_of(AAC_FRAME)
                || copied.any(|p| !p.discard && (p.length * rate).round() as u64 != AAC_FRAME)
        })
}

// Ranges are on the original video clock, in whole samples. A demuxer
// stop may require recovery even when every sample is ultimately readable.
pub(super) struct Suffix {
    file: NamedTempFile,
    prefix: u64,
    channels: u64,
    gaps: Vec<Range<u64>>,
    stop: Option<u64>,
}

fn intersects(gap: &Range<u64>, span: Span) -> bool {
    gap.start < round_to_samples(span.end) && gap.end > round_to_samples(span.start)
}

// Count source gaps only where they reach the output. Frame-rate conversion
// can trim a short tail or pad a frame without any missing source samples.
pub(super) fn output_span(span: Span, duration: f64) -> Span {
    Span {
        start: span.start,
        end: span.end.min(span.start + duration),
    }
}

fn seconds(samples: u64) -> f64 {
    samples as f64 / f64::from(SAMPLE_RATE)
}

impl Suffix {
    pub(super) fn gap(&self) -> Span {
        let first = self.gaps.first();
        let start = first.map_or(self.prefix, |g| g.start);
        Span {
            start: seconds(start),
            end: seconds(first.map_or(start, |g| g.end)),
        }
    }

    pub(super) fn affects(&self, span: Span) -> bool {
        self.stop.is_some_and(|s| s < round_to_samples(span.end))
            || (span.end > self.gap().start && self.gaps.iter().any(|g| intersects(g, span)))
    }

    pub(super) fn gap_count(&self, span: Span) -> usize {
        self.gaps.iter().filter(|g| intersects(g, span)).count()
    }

    pub(super) fn description(&self, edit: &Edit) -> String {
        let mut message = format!(
            "{} の AAC 音声を元の時刻で回収します。",
            edit.clip.relative_path
        );
        let mut ranges = Vec::new();
        let mut count = 0;
        for span in &edit.kept {
            for gap in self.gaps.iter().filter(|g| intersects(g, *span)) {
                count += 1;
                if ranges.len() < 8 {
                    ranges.push(format!(
                        "{:.6} ～ {:.6} 秒",
                        seconds(gap.start).max(span.start),
                        seconds(gap.end).min(span.end)
                    ));
                }
            }
        }
        if count > 0 {
            let more = if count > ranges.len() {
                format!(" ほか {} 区間", count - ranges.len())
            } else {
                String::new()
            };
            message.push_str(&format!(
                "音声の欠損部分（{}{more}）だけを無音で補います。",
                ranges.join("、")
            ));
        }
        message
    }

    pub(super) fn input(&self, command: &mut Command) {
        command
            .args([
                "-protocol_whitelist",
                "file",
                "-f",
                "f32le",
                "-ar",
                &SAMPLE_RATE.to_string(),
                "-ac",
                &self.channels.to_string(),
                "-i",
            ])
            .arg(self.file.path());
    }

    pub(super) fn filter(&self, span: Span, track: usize, _layout: &str, offset: f64) -> String {
        let start = round_to_samples(span.start);
        let end = round_to_samples(span.end);
        let prefix = || {
            format!(
                "[0:{track}]atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS",
                span.start - offset,
                seconds(end.min(self.prefix)) - offset
            )
        };
        if end <= self.prefix {
            return prefix();
        }
        let rest = format!(
            "[1:a]atrim=start_sample={}:end_sample={},asetpts=PTS-STARTPTS",
            start.saturating_sub(self.prefix),
            end - self.prefix
        );
        if start < self.prefix {
            format!(
                "{}[head];{rest}[rest];[head][rest]concat=n=2:v=0:a=1",
                prefix()
            )
        } else {
            rest
        }
    }
}

pub(super) fn clock(
    stream: &Value,
    packets: &[Packet],
    span: Span,
) -> Result<Option<f64>, &'static str> {
    // MP4 can encode a missing AAC access unit as extra duration on its
    // predecessor. Its decoder still emits only one frame of samples.
    if stream["codec_name"] == "aac"
        && stream["profile"] == "LC"
        && let Some(rate) = number(stream, "sample_rate").filter(|&rate| rate > 0.)
        && packets.iter().any(|p| {
            !p.discard
                && (p.length * rate).round() > AAC_FRAME as f64
                && p.pts + AAC_FRAME as f64 / rate < span.end - 0.000_001
                && p.pts + p.length > span.start + 0.000_001
        })
    {
        return Err("採用区間の AAC パケットの長さとサンプル数が一致しません。");
    }
    if stream["codec_name"] == "aac"
        && stream["time_base"] == "1/48000"
        && declared_end(stream)
            .is_some_and(|end| round_to_samples(end) < round_to_samples(span.end))
    {
        return Err("採用区間の末尾に音声がありません。");
    }
    // A cut can bisect either end packet. Check the intersection without
    // moving a later packet back to fill an internal hole.
    let inside = packets.iter().filter_map(|packet| {
        let start = packet.pts.max(span.start);
        let end = (packet.pts + packet.length).min(span.end);
        (end > start + 0.000_001).then_some((start, end - start, packet.discard))
    });
    tail_padding(span.start, span.end, inside)
}

fn declared_end(stream: &Value) -> Option<f64> {
    Some(number(stream, "start_time")? + number(stream, "duration")?)
}

// Without a repaired suffix, full conversion pads the edges of the original track.
pub(super) fn full_padding_ranges(clip: &Clip, span: Span) -> usize {
    let Some(stream) = clip.audio() else {
        return 1;
    };
    if supported(clip, stream) {
        // Sample coverage was already verified by repair::inspect.
        return 0;
    }
    let origin = clip.video_start();
    let leading = number(stream, "start_time").is_some_and(|s| s > origin + span.start + TICK);
    let trailing = declared_end(stream).is_some_and(|e| e < origin + span.end - TICK);
    usize::from(leading) + usize::from(trailing)
}

fn truncated(stream: &Value, packets: &[Packet], read_end: f64, origin: f64) -> bool {
    let declared_end = number(stream, "start_time").unwrap_or(origin)
        + number(stream, "duration").unwrap_or_default();
    declared_end > read_end + TICK
        || number(stream, "nb_frames").is_some_and(|count| count > packets.len() as f64)
}

// If the first AAC packet lies beyond ffprobe's initial probe, its reported
// duration can be the movie duration. Bound both that discrepancy and the
// padding needed by the last retained span with the ordinary tail policy.
fn verified_tail(edit: &Edit, stream: &Value, packets: &[Packet]) -> bool {
    number(stream, "start_time") == Some(0.)
        && number(stream, "nb_frames") == Some(packets.len() as f64)
        && declared_end(stream).is_some_and(|end| {
            tail_padding(
                0.,
                end,
                packets.iter().map(|p| (p.pts, p.length, p.discard)),
            )
            .is_ok()
        })
        && clock(stream, packets, *edit.kept.last().unwrap()).is_ok()
        && recovery::complete(&edit.clip, packets)
}

fn supported(clip: &Clip, stream: &Value) -> bool {
    let channels = match (
        stream["channels"].as_u64(),
        stream["channel_layout"].as_str(),
    ) {
        (Some(1), Some("mono")) => 1,
        (Some(2), Some("stereo")) => 2,
        _ => return false,
    };
    clip.probe.is_mp4_family() && simple_tracks(clip)
        && clip.video_start() == 0.0
        && stream["codec_name"] == "aac"
        && stream["codec_tag_string"] == "mp4a"
        && stream["sample_rate"] == "48000"
        && stream["time_base"] == "1/48000"
        // With no decodable frames ffprobe may omit the profile. The MP4
        // AudioSpecificConfig can independently prove that this is AAC LC.
        && (stream["profile"] == "LC"
            || (matches!(stream["profile"].as_str(), None | Some("unknown"))
                && stream["extradata_hash"].as_str().is_some_and(|hash| recovery::matches_adts(channels, hash))))
}

// Recheck before a wider conversion. Its ordinary resampler and apad filters
// must never conceal a demuxer that stopped ahead of the declared AAC end.
pub(super) fn for_full(
    edit: &Edit,
    operation: Option<&Operation>,
    progress: &mut dyn FnMut(Progress),
    detail: &str,
) -> Result<Option<Suffix>, String> {
    let clip = &edit.clip;
    // The sample-clock checks below do not apply to containers such as
    // Matroska, where rounding each 1024-sample unit to milliseconds is normal.
    if !clip.probe.is_mp4_family() {
        return Ok(None);
    }
    let Some(stream) = clip.audio().filter(|s| s["codec_name"] == "aac") else {
        return Ok(None);
    };
    let (start, duration) = number(stream, "start_time")
        .zip(number(stream, "duration"))
        .unwrap_or_default();
    let mut tracks = packet_tracks_with_progress(
        &clip.path,
        &[clip.audio_index()],
        false,
        operation,
        timed_progress(progress, "音声の時刻を読み取り中", detail, start, duration),
    )
    .map_err(RenderError::message)?;
    let packets = tracks.pop().unwrap();
    if supported(clip, stream) {
        return inspect(edit, stream, &packets, operation, progress, detail)
            .map(|(_, suffix)| suffix);
    }
    let last = packets.last().ok_or("音声を読み出せません。")?;
    let read_end = last.pts + last.length;
    if !truncated(stream, &packets, read_end, clip.video_start())
        || clip.video_start() + edit.kept.last().unwrap().end <= read_end + 0.000_001
    {
        // A complete last packet does not rule out a gap in the middle.
        // Leave leading/trailing offsets to the existing full-conversion policy.
        let first = packets
            .iter()
            .find(|p| !p.discard)
            .ok_or("有効な音声がありません。")?;
        let mut report = counted_progress(
            progress,
            "音声の連続性を確認中",
            detail,
            edit.kept.len(),
            "区間",
        );
        for (index, span) in edit.kept.iter().enumerate() {
            let start = (clip.video_start() + span.start).max(first.pts);
            let end = (clip.video_start() + span.end).min(read_end);
            if start < end && clock(stream, &packets, Span { start, end })?.is_some() {
                return Err("採用区間の途中で音声が途切れています。".into());
            }
            report(index + 1);
        }
        return Ok(None);
    }
    inspect(edit, stream, &packets, operation, progress, detail).map(|(_, suffix)| suffix)
}

pub(super) fn inspect(
    edit: &Edit,
    stream: &Value,
    packets: &[Packet],
    operation: Option<&Operation>,
    progress: &mut dyn FnMut(Progress),
    detail: &str,
) -> Result<(Option<f64>, Option<Suffix>), String> {
    let clip = &edit.clip;
    let origin = clip.video_start();
    let kept_end = origin + edit.kept.last().unwrap().end;
    let read_end = packets.last().map_or(origin, |last| last.pts + last.length);
    let truncated = truncated(stream, packets, read_end, origin);
    if supported(clip, stream) {
        let source_end = if packets.is_empty() || (truncated && kept_end > read_end + 0.000_001) {
            if packets.iter().enumerate().any(|(i, p)| {
                p.discard
                    || p.skip_samples != 0
                    || p.pts < 0.
                    || round_to_samples(p.pts) != i as u64 * AAC_FRAME
                    || round_to_samples(p.length) != AAC_FRAME
            }) {
                return Err("読み出しが止まった位置と AAC のサンプル時刻が一致しません。".into());
            }
            if verified_tail(edit, stream, packets) {
                ReadEnd::VerifiedTail
            } else {
                let end = round_to_samples(kept_end).div_ceil(AAC_FRAME) as usize;
                ReadEnd::Recovered(recovery::recover(
                    clip,
                    packets.len(),
                    end,
                    operation,
                    progress,
                    detail,
                )?)
            }
        } else {
            ReadEnd::Normal
        };
        return repair::inspect(edit, packets, source_end, operation, progress, detail)
            .map(|suffix| (None, suffix));
    }
    if packets.is_empty() {
        return Err("音声パケットを取得できません。".into());
    }
    let mut tail = None;
    let mut report = counted_progress(
        progress,
        "音声の連続性を確認中",
        detail,
        edit.kept.len(),
        "区間",
    );
    for (index, &span) in edit.kept.iter().enumerate() {
        check_cancelled(operation)?;
        let absolute = Span {
            start: origin + span.start,
            end: origin + span.end,
        };
        let end = if truncated {
            absolute.end.min(read_end)
        } else {
            absolute.end
        };
        if end > absolute.start {
            let gap = clock(stream, packets, Span { end, ..absolute })?;
            if gap.is_some() {
                if truncated || span.end != clip.duration {
                    return Err("採用区間の途中で音声が途切れています。".into());
                }
                tail = gap;
            }
        }
        report(index + 1);
    }
    if !truncated || kept_end <= read_end + 0.000_001 {
        return Ok((tail, None));
    }

    Err("読み出しが止まった位置と AAC のサンプル時刻が一致しません。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_boundary_packets_but_never_accepts_a_hole_in_kept_audio() {
        let packets = [0., 0.02, 0.06, 0.08].map(|pts| Packet {
            pts,
            location: None,
            length: 0.02,
            hash: String::new(),
            key: true,
            discard: false,
            skip_samples: 0,
        });
        for (start, end) in [(0.003, 0.033), (0.065, 0.1)] {
            assert_eq!(clock(&Value::Null, &packets, Span { start, end }), Ok(None));
        }
        assert!(
            clock(
                &Value::Null,
                &packets,
                Span {
                    start: 0.003,
                    end: 0.1
                }
            )
            .is_err()
        );
    }
}
