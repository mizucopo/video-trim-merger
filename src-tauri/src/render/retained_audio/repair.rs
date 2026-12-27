//! Match demuxed AAC units and decoded frames by file position. Only units
//! actually read by the decoder can count as decode failures.
use super::*;
use std::io::{Read, Seek, SeekFrom, Write};

const INVALID: &str = "AAC のパケットと復号後の音声サンプルの対応を確認できません。";

struct Frame {
    position: i64,
    decoded: u64,
    audible: u64,
}

struct Audio<'a> {
    path: &'a Path,
    channels: u64,
    adts: bool,
}

impl Audio<'_> {
    fn input(&self, cmd: &mut Command) {
        cmd.args(["-v", "error", "-err_detect", "explode"]);
        if self.adts {
            cmd.args(["-protocol_whitelist", "file", "-f", "aac"]);
        } else {
            media::input_options(cmd);
        }
        cmd.arg("-i").arg(self.path);
    }

    fn decoded(
        &self,
        expected: impl ExactSizeIterator<Item = Option<(u64, usize)>>,
        priming: bool,
        require_complete: bool,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
        detail: &str,
    ) -> Result<Vec<u64>, String> {
        let mut probe = media::ffprobe()?;
        probe.args([
            "-select_streams",
            "a:0",
            "-show_packets",
            "-show_frames",
            "-show_entries",
            "packet=pos,size:frame=pkt_pos,nb_samples,channels",
            "-of",
            "compact=p=1:nk=0",
        ]);
        self.input(&mut probe);
        let label = if self.adts {
            "回収した音声を確認中"
        } else {
            "音声を確認中"
        };
        let report = counted_progress(progress, label, detail, expected.len(), "パケット");
        let (frames, diagnostics) = media::read_with_diagnostics(
            &mut probe,
            operation,
            None,
            |reader| match_frames(reader, expected, self.channels, report),
            media::command_error,
        )?;
        // A matching sample table alone cannot rule out corrupt payloads.
        // Never treat a failed or shortened frame as part of a verified tail.
        if require_complete && (!diagnostics.is_empty() || frames.iter().any(|&n| n != AAC_FRAME)) {
            return Err(INVALID.into());
        }
        if frames.iter().skip(usize::from(priming)).any(|&n| n == 0)
            && !recovery::decoder_error(&diagnostics)
        {
            return Err(INVALID.into());
        }
        Ok(frames)
    }

    // The PCM muxer emits no samples for a failed AAC unit. Check the exact
    // byte count against the independent probe and place each successful
    // frame at its *source* sample position, leaving only known holes zero.
    fn place(
        &self,
        frames: &[Frame],
        range: Range<u64>,
        file: &mut NamedTempFile,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
        detail: &str,
    ) -> Result<(), String> {
        let mut decode = media::ffmpeg()?;
        decode.args(["-nostdin", "-max_error_rate", "1"]);
        self.input(&mut decode);
        decode.args(["-map", "0:a:0", "-f", "f32le", "-"]);
        let stride = self.channels * 4;
        let label = if self.adts {
            "回収した音声を元の時刻に配置中"
        } else {
            "音声の欠損を補完中"
        };
        let mut report = counted_progress(progress, label, detail, frames.len(), "フレーム");
        media::run_streaming(&mut decode, operation, |mut stdout| {
            let mut buffer = vec![0; (AAC_FRAME * stride) as usize];
            for (
                index,
                &Frame {
                    position,
                    decoded,
                    audible,
                },
            ) in frames.iter().enumerate()
            {
                let frame = &mut buffer[..(decoded * stride) as usize];
                stdout.read_exact(frame)?;
                let start = position.max(range.start as i64);
                let end = position
                    .saturating_add(audible as i64)
                    .min(range.end as i64);
                if end > start {
                    let from = (start - position) as usize * stride as usize;
                    let to = (end - position) as usize * stride as usize;
                    file.seek(SeekFrom::Start((start as u64 - range.start) * stride))?;
                    file.write_all(&frame[from..to])?;
                }
                report(index + 1);
            }
            if stdout.read(&mut [0])? > 0 {
                return Err(io::Error::other(INVALID));
            }
            Ok(())
        })
    }
}

fn match_frames(
    reader: impl BufRead,
    mut expected: impl Iterator<Item = Option<(u64, usize)>>,
    channels: u64,
    mut report: impl FnMut(usize),
) -> io::Result<Vec<u64>> {
    let invalid = || io::Error::other(INVALID);
    let mut result = Vec::new();
    let mut position = None;
    for line in reader.lines() {
        let line = line?;
        let field = |key| {
            line.split('|')
                .find_map(|part| part.strip_prefix(key))?
                .parse::<u64>()
                .ok()
        };
        if line.starts_with("packet|") {
            let (offset, size) = expected.next().flatten().ok_or_else(invalid)?;
            if field("pos=") != Some(offset) || field("size=") != Some(size as u64) {
                return Err(invalid());
            }
            // A packet's frame, if present, follows its header. Only the
            // previous packet is fully inspected at this point.
            if !result.is_empty() {
                report(result.len());
            }
            position = Some(offset);
            result.push(0);
        } else if line.starts_with("frame|") {
            let pos = position.take().ok_or_else(invalid)?;
            if field("pkt_pos=") != Some(pos) || field("channels=") != Some(channels) {
                return Err(invalid());
            }
            *result.last_mut().ok_or_else(invalid)? = field("nb_samples=")
                .filter(|n| (1..=AAC_FRAME).contains(n))
                .ok_or_else(invalid)?;
        } else if !line.is_empty() {
            return Err(invalid());
        }
    }
    if expected.next().is_some() || result.is_empty() {
        return Err(invalid());
    }
    Ok(result)
}

fn mp4_frames(clip: &Clip, packets: &[Packet], samples: Vec<u64>) -> Result<Vec<Frame>, String> {
    // FFmpeg 8 can report (and decode) the last packet with its padding,
    // while 9 reports the shortened frame after applying discard_padding.
    let declared = declared_end(clip.audio().unwrap()).map(round_to_samples);
    let mut frames = Vec::with_capacity(samples.len());
    for (index, (packet, decoded)) in packets.iter().zip(samples).enumerate() {
        let position = (packet.pts * f64::from(SAMPLE_RATE)).round() as i64;
        if packet.discard {
            if index != 0 || position >= 0 || decoded != 0 {
                return Err(INVALID.into());
            }
            continue;
        }
        let duration = round_to_samples(packet.length);
        let last = index + 1 == packets.len();
        if packet.skip_samples != 0
            || (!last && decoded > duration)
            || (decoded != 0 && decoded != AAC_FRAME && decoded != duration)
        {
            return Err(INVALID.into());
        }
        let mut audible = decoded.min(duration);
        if last && let Some(end) = declared {
            let start = position.max(0) as u64;
            if end <= start {
                return Err(INVALID.into());
            }
            audible = audible.min(end - start);
        }
        frames.push(Frame {
            position,
            decoded,
            audible,
        });
    }
    if frames.is_empty() {
        return Err(INVALID.into());
    }
    Ok(frames)
}

fn coverage(frames: &[Frame], interval: Range<u64>) -> Result<Vec<Range<u64>>, String> {
    let mut cursor = interval.start;
    let mut gaps = Vec::new();
    for frame in frames.iter().filter(|frame| frame.audible > 0) {
        let start = frame.position.max(0) as u64;
        let end = frame
            .position
            .checked_add(frame.audible as i64)
            .ok_or(INVALID)?
            .max(0) as u64;
        if start < cursor {
            return Err(INVALID.into());
        }
        if start > cursor {
            gaps.push(cursor..start.min(interval.end));
        }
        if end >= interval.end {
            return Ok(gaps);
        }
        cursor = end;
    }
    if cursor < interval.end {
        gaps.push(cursor..interval.end);
    }
    Ok(gaps)
}

pub(super) fn inspect(
    edit: &Edit,
    packets: &[Packet],
    source_end: ReadEnd,
    operation: Option<&Operation>,
    progress: &mut dyn FnMut(Progress),
    detail: &str,
) -> Result<Option<Suffix>, String> {
    let clip = &edit.clip;
    let end = round_to_samples(edit.kept.last().unwrap().end);
    let channels = clip.audio().unwrap()["channels"].as_u64().ok_or(INVALID)?;
    let source = Audio {
        path: &clip.path,
        channels,
        adts: false,
    };
    let frames = if let Some(first) = packets.first() {
        let samples = source.decoded(
            packets.iter().map(|p| p.location),
            first.discard,
            matches!(source_end, ReadEnd::VerifiedTail),
            operation,
            progress,
            detail,
        )?;
        mp4_frames(clip, packets, samples)?
    } else if matches!(source_end, ReadEnd::Recovered(_)) {
        Vec::new()
    } else {
        return Err(INVALID.into());
    };
    let stop =
        matches!(source_end, ReadEnd::Recovered(_)).then_some(packets.len() as u64 * AAC_FRAME);
    let limit = stop.unwrap_or(end);
    let mut gaps = coverage(&frames, 0..limit)?;
    let failed = frames.iter().any(|frame| frame.decoded == 0);
    if stop.is_none()
        && !failed
        && !gaps
            .iter()
            .any(|g| edit.kept.iter().any(|s| intersects(g, *s)))
    {
        return Ok(None);
    }

    // Keep a clean prefix in the source, especially for a long recording
    // with only the last few packets missing. If a unit failed to decode,
    // never send that input through the export's strict -xerror decoder.
    let prefix = if failed {
        0
    } else {
        gaps.first().map_or(limit, |gap| gap.start)
    };
    let mut file = NamedTempFile::with_suffix(".f32le").map_err(|e| e.to_string())?;
    file.as_file()
        .set_len((end - prefix).checked_mul(channels * 4).ok_or(INVALID)?)
        .map_err(|e| e.to_string())?;
    if prefix < limit && gaps.first() != Some(&(prefix..limit)) {
        source.place(
            &frames,
            prefix..limit,
            &mut file,
            operation,
            progress,
            detail,
        )?;
    }
    if let ReadEnd::Recovered(recovered) = source_end {
        let audio = Audio {
            path: recovered.file.path(),
            channels,
            adts: true,
        };
        let samples = if recovered.locations.is_empty() {
            Vec::new()
        } else {
            audio.decoded(
                recovered.locations.iter().copied().map(Some),
                false,
                false,
                operation,
                progress,
                detail,
            )?
        };
        let mut frames = Vec::with_capacity(samples.len());
        for (index, decoded) in (recovered.file_start..).zip(samples) {
            if decoded != 0 && decoded != AAC_FRAME {
                return Err(INVALID.into());
            }
            frames.push(Frame {
                position: (index as u64 * AAC_FRAME) as i64,
                decoded,
                audible: if index < recovered.first { 0 } else { decoded },
            });
        }
        gaps.extend(coverage(&frames, limit..end)?);
        if frames.iter().any(|frame| frame.audible > 0) {
            audio.place(&frames, prefix..end, &mut file, operation, progress, detail)?;
        }
    }
    clip.verify()?;
    Ok(Some(Suffix {
        file,
        prefix,
        channels,
        gaps,
        stop,
    }))
}

#[cfg(test)]
mod tests;
