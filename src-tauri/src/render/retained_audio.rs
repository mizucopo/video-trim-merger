use super::*;
use crate::merge_audio::tail_padding;
use tempfile::NamedTempFile;

const AAC_FRAME: u64 = 1024;

// Keep the normal demuxer's prefix and the independently verified suffix on
// the source sample clock. Neither input contains the unreadable access unit.
pub(super) struct Suffix {
    file: NamedTempFile,
    missing: u64,
    resume: u64,
    file_start: u64,
}

impl Suffix {
    pub(super) fn gap(&self) -> Span {
        Span {
            start: self.missing as f64 / f64::from(SAMPLE_RATE),
            end: self.resume as f64 / f64::from(SAMPLE_RATE),
        }
    }

    pub(super) fn description(&self, edit: &Edit) -> String {
        let gap = self.gap();
        let mut message = format!(
            "{} の読み出し停止後の AAC 音声を元の時刻で回収します。",
            edit.clip.relative_path
        );
        if gap.length() > 0.0
            && edit
                .kept
                .iter()
                .any(|s| s.start < gap.end && s.end > gap.start)
        {
            message.push_str(&format!(
                "復号できない1パケット（{:.6} ～ {:.6} 秒）のうち採用部分だけを無音で補います。",
                gap.start, gap.end
            ));
        }
        message
    }

    pub(super) fn input(&self, command: &mut Command) {
        command
            .args(["-protocol_whitelist", "file", "-f", "aac", "-i"])
            .arg(self.file.path());
    }

    pub(super) fn filter(&self, span: Span, track: usize, layout: &str, offset: f64) -> String {
        let start = round_to_samples(span.start);
        let end = round_to_samples(span.end);
        let resume = self.resume;
        let mut inputs = Vec::new();
        if start < self.missing {
            inputs.push(format!(
                "[0:{track}]atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS",
                span.start - offset,
                self.gap().start - offset
            ));
        }
        let gap = end.min(resume).saturating_sub(start.max(self.missing));
        if gap > 0 {
            inputs.push(format!(
                "anullsrc=r={SAMPLE_RATE}:cl={layout},atrim=end_sample={gap}"
            ));
        }
        if end > resume {
            inputs.push(format!(
                "[1:a]atrim=start_sample={}:end_sample={},asetpts=PTS-STARTPTS",
                start.max(resume) - self.file_start,
                end - self.file_start
            ));
        }
        let mut graph = String::new();
        let mut labels = String::new();
        for (i, input) in inputs.iter().enumerate() {
            graph.push_str(&format!("{input}[a{i}];"));
            labels.push_str(&format!("[a{i}]"));
        }
        format!("{graph}{labels}concat=n={}:v=0:a=1", inputs.len())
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
    // A cut can bisect either end packet. Check the intersection without
    // moving a later packet back to fill an internal hole.
    let inside = packets.iter().filter_map(|packet| {
        let start = packet.pts.max(span.start);
        let end = (packet.pts + packet.length).min(span.end);
        (end > start + 0.000_001).then_some((start, end - start, packet.discard))
    });
    tail_padding(span.start, span.end, inside)
}

fn truncated(stream: &Value, packets: &[Packet], read_end: f64, origin: f64) -> bool {
    let declared_end = number(stream, "start_time").unwrap_or(origin)
        + number(stream, "duration").unwrap_or_default();
    declared_end > read_end + TICK
        || number(stream, "nb_frames").is_some_and(|count| count > packets.len() as f64)
}

// Recheck before a wider conversion. Its ordinary resampler and apad filters
// must never conceal a demuxer that stopped ahead of the declared AAC end.
pub(super) fn for_full(
    edit: &Edit,
    operation: Option<&Operation>,
) -> Result<Option<Suffix>, String> {
    let clip = &edit.clip;
    let Some(stream) = clip.audio().filter(|s| s["codec_name"] == "aac") else {
        return Ok(None);
    };
    let mut tracks = packet_tracks(&clip.path, &[clip.audio_index()], false, operation)
        .map_err(RenderError::message)?;
    let packets = tracks.pop().unwrap();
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
        for span in &edit.kept {
            let start = (clip.video_start() + span.start).max(first.pts);
            let end = (clip.video_start() + span.end).min(read_end);
            if start < end && clock(stream, &packets, Span { start, end })?.is_some() {
                return Err("採用区間の途中で音声が途切れています。".into());
            }
        }
        return Ok(None);
    }
    inspect(edit, stream, &packets, operation).map(|(_, suffix)| suffix)
}

pub(super) fn inspect(
    edit: &Edit,
    stream: &Value,
    packets: &[Packet],
    operation: Option<&Operation>,
) -> Result<(Option<f64>, Option<Suffix>), String> {
    let clip = &edit.clip;
    let origin = clip.video_start();
    let last = packets.last().ok_or("音声パケットを取得できません。")?;
    let read_end = last.pts + last.length;
    let kept_end = origin + edit.kept.last().unwrap().end;
    let truncated = truncated(stream, packets, read_end, origin);
    let mut tail = None;
    for &span in &edit.kept {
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
    }
    if !truncated || kept_end <= read_end + 0.000_001 {
        return Ok((tail, None));
    }

    let missing = packets.len() as u64 * AAC_FRAME;
    if !simple_tracks(clip)
        || origin != 0.0
        || stream["sample_rate"] != "48000"
        || packets.iter().enumerate().any(|(i, p)| {
            p.discard
                || p.skip_samples != 0
                || round_to_samples(p.pts) != i as u64 * AAC_FRAME
                || round_to_samples(p.length) != AAC_FRAME
        })
    {
        return Err("読み出しが止まった位置と AAC のサンプル時刻が一致しません。".into());
    }
    let end = round_to_samples(kept_end).div_ceil(AAC_FRAME) as usize;
    let file = recovery::recover(clip, packets.len(), end, operation)?;
    Ok((
        None,
        Some(Suffix {
            resume: file.first as u64 * AAC_FRAME,
            file_start: file.file_start as u64 * AAC_FRAME,
            file: file.file,
            missing,
        }),
    ))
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
