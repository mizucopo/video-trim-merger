//! Recover intact AAC packets after an unreadable MP4 sample. Never modify
//! the sample table or use the bad size to locate a subsequent packet.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::ops::Range;

use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use super::{
    Clip, Operation, Packet, Progress, check_cancelled, counted_progress, media, number,
    simple_tracks,
};

const INVALID: &str = "MP4 の音声サンプルの位置または時刻を確認できません。";
const MAX_METADATA: u64 = 64 * 1024 * 1024;
const ADTS_HEADER: usize = 7;
const MAX_PAYLOAD: u64 = 8191 - ADTS_HEADER as u64;

pub(super) struct Recovered {
    pub(super) file: NamedTempFile,
    pub(super) first: usize,
    pub(super) file_start: usize,
    pub(super) locations: Vec<(u64, usize)>,
}

// ADTS cannot carry arbitrary MPEG-4 AudioSpecificConfig extensions. Accept
// only AAC LC at 48 kHz with 1024 samples, optionally zero-padded or followed
// by the explicit "SBR absent" sync extension written by FFmpeg.
pub(super) fn matches_adts(channels: u8, hash: &str) -> bool {
    let config = [0x11, 0x80 | channels << 3];
    [&[][..], &[0, 0, 0], &[0x56, 0xe5, 0]]
        .iter()
        .any(|suffix| {
            let mut expected = String::from("SHA256:");
            for byte in Sha256::new()
                .chain_update(config)
                .chain_update(suffix)
                .finalize()
            {
                write!(expected, "{byte:02x}").unwrap();
            }
            hash == expected
        })
}

pub(super) fn recover(
    clip: &Clip,
    first_missing: usize,
    end_exclusive: usize,
    operation: Option<&Operation>,
    progress: &mut dyn FnMut(Progress),
    detail: &str,
) -> Result<Recovered, String> {
    check_cancelled(operation)?;
    progress(Progress::step("音声の回収位置を確認中", detail));
    clip.verify()?;
    let audio = clip.audio().ok_or(INVALID)?;
    let channels = match (audio["channels"].as_u64(), audio["channel_layout"].as_str()) {
        (Some(1), Some("mono")) => 1,
        (Some(2), Some("stereo")) => 2,
        _ => return Err(INVALID.into()),
    };
    if !simple_tracks(clip)
        || audio["codec_name"] != "aac"
        || audio["codec_tag_string"] != "mp4a"
        || !matches!(audio["profile"].as_str(), None | Some("LC" | "unknown"))
        || audio["sample_rate"] != "48000"
        || audio["time_base"] != "1/48000"
        // ffprobe has no start_time when even the first sample cannot
        // be demuxed. samples() then proves a zero origin by requiring a
        // single stts run and rejecting edit lists and composition offsets.
        || !(number(audio, "start_time") == Some(0.0)
            || (first_missing == 0 && audio["start_time"].is_null()))
        || !audio["extradata_hash"]
            .as_str()
            .is_some_and(|hash| matches_adts(channels, hash))
    {
        return Err(INVALID.into());
    }

    let mut input = BufReader::new(File::open(&clip.path).map_err(|error| error.to_string())?);
    let (mut first, packets) = samples(&mut input, first_missing, end_exclusive)
        .map_err(|error| format!("{INVALID} ({error})"))?;
    check_cancelled(operation)?;
    // AAC LC reconstructs a frame using overlap from the preceding frame.
    // Supply that frame to the fresh decoder only if it was readable.
    let mut file_start = end_exclusive - packets.len();
    let mut packets = packets.as_slice();
    if first == first_missing
        && !verify_boundary(
            &mut input,
            &packets[first - file_start],
            channels,
            operation,
        )?
    {
        // Both the size entry and its payload failed. Resume only at the
        // next independent offset, without using the failed unit as preroll.
        first += 1;
        packets = &packets[first - file_start..];
        file_start = first;
    }
    let mut output = NamedTempFile::with_suffix(".aac").map_err(|error| error.to_string())?;
    let mut locations = Vec::with_capacity(packets.len());
    let mut position = 0;
    let mut report = counted_progress(
        progress,
        "後続の音声を回収中",
        detail,
        packets.len(),
        "パケット",
    );
    for packet in packets {
        check_cancelled(operation)?;
        write_adts(&mut input, &mut output, packet, channels)
            .map_err(|error| format!("後続音声の読み出しに失敗しました。({error})"))?;
        let size = ADTS_HEADER + packet.size as usize;
        locations.push((position, size));
        position += size as u64;
        report(locations.len());
    }
    clip.verify()?;

    // As for ordinary MP4, the caller checks each packet and its decoded
    // frame. A bad unit must not make us discard all later units.
    Ok(Recovered {
        file: output,
        file_start,
        first,
        locations,
    })
}

// AAC decoders can silently accept bytes after a complete frame. Where only
// the stsz entry is corrupt, require an exact one-frame decode and show that
// removing even the last byte prevents that decode. Both probes must succeed
// and report reading the complete packet, including its ADTS header.
// Return false only on positive decoder evidence for a failed payload.
fn verify_boundary(
    input: &mut (impl Read + Seek),
    packet: &Chunk,
    channels: u8,
    operation: Option<&Operation>,
) -> Result<bool, String> {
    for size in [packet.size, packet.size - 1] {
        let mut test = NamedTempFile::with_suffix(".aac").map_err(|error| error.to_string())?;
        write_adts(input, &mut test, &Chunk { size, ..*packet }, channels)
            .map_err(|error| error.to_string())?;
        let mut probe = media::ffprobe()?;
        probe
            .args([
                "-v",
                "error",
                "-err_detect",
                "explode",
                "-protocol_whitelist",
                "file",
                "-f",
                "aac",
                "-show_packets",
                "-show_frames",
                "-show_entries",
                "packet=size:frame=nb_samples",
                "-of",
                "compact=p=1:nk=0",
                "-i",
            ])
            .arg(test.path());
        let (result, diagnostics) = media::read_with_diagnostics(
            &mut probe,
            operation,
            None,
            |mut reader| {
                let mut result = String::new();
                reader.read_to_string(&mut result)?;
                Ok(result)
            },
            media::command_error,
        )?;
        let mut expected = format!("packet|size={}", size as usize + ADTS_HEADER);
        if size == packet.size {
            if result.lines().eq(expected.lines()) && decoder_error(&diagnostics) {
                return Ok(false);
            }
            expected.push_str("\nframe|nb_samples=1024");
        }
        if !result.lines().eq(expected.lines()) {
            return Err("破損したサイズ表に対応する AAC の境界を検証できません。".into());
        }
    }
    Ok(true)
}

pub(super) fn decoder_error(diagnostics: &[u8]) -> bool {
    String::from_utf8_lossy(diagnostics)
        .lines()
        .any(|line| line.starts_with("[aac @"))
}

fn write_adts(
    input: &mut (impl Read + Seek),
    output: &mut impl Write,
    packet: &Chunk,
    channels: u8,
) -> io::Result<()> {
    // MPEG-4 AAC LC, 48 kHz, one raw data block per frame, no CRC.
    let length = packet.size as usize + ADTS_HEADER;
    let header = [
        0xff,
        0xf1,
        0x4c,
        (channels << 6) | (length >> 11) as u8,
        (length >> 3) as u8,
        ((length & 7) << 5) as u8 | 0x1f,
        0xfc,
    ];
    input.seek(SeekFrom::Start(packet.offset))?;
    output.write_all(&header)?;
    require(io::copy(&mut input.take(packet.size), output)? == packet.size)
}

fn require(valid: bool) -> io::Result<()> {
    valid
        .then_some(())
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

struct Chunk {
    offset: u64,
    size: u64,
}

struct SampleTable {
    audio: Vec<Chunk>,
    video: Vec<Chunk>,
    mdat: Range<u64>,
}

// For a complete track the media header and the single stts run must both
// describe exactly the units we read. Do not require a valid media duration
// for recovery of a damaged table.
fn check_duration(header: &[u8], count: usize) -> io::Result<()> {
    let (rate, duration) = match header.first() {
        Some(0) if header.len() >= 24 => (uint(&header[12..16]), u64::from(uint(&header[16..20]))),
        Some(1) if header.len() >= 36 => (
            uint(&header[20..24]),
            u64::from_be_bytes(header[24..32].try_into().unwrap()),
        ),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    require(rate == 48_000 && duration == count as u64 * 1024)
}

pub(super) fn complete(clip: &Clip, packets: &[Packet]) -> bool {
    File::open(&clip.path)
        .and_then(|file| verify_complete(&mut BufReader::new(file), packets))
        .is_ok()
}

fn verify_complete(input: &mut (impl Read + Seek), packets: &[Packet]) -> io::Result<()> {
    let mut table = sample_table(input, Some(packets.len()))?;
    require(table.audio.len() == packets.len())?;
    validate_chunks(
        &mut table.audio,
        &table.video,
        table.mdat,
        None,
        packets.len(),
    )?;
    for (chunk, packet) in table.audio.iter().zip(packets) {
        require(packet.location == Some((chunk.offset, chunk.size as usize)))?;
    }
    Ok(())
}

fn samples(
    input: &mut (impl Read + Seek),
    first_missing: usize,
    end_exclusive: usize,
) -> io::Result<(usize, Vec<Chunk>)> {
    let table = sample_table(input, None)?;
    selected_chunks(
        table.audio,
        &table.video,
        table.mdat,
        first_missing,
        end_exclusive,
    )
}

fn sample_table(
    input: &mut (impl Read + Seek),
    complete_count: Option<usize>,
) -> io::Result<SampleTable> {
    let end = input.seek(SeekFrom::End(0))?;
    let root = Boxes::read(input, 0..end)?;
    let mdat = root.one(b"mdat")?.body.clone();
    let metadata = &root.one(b"moov")?.body;
    require(!root.has(b"moof") && metadata.end - metadata.start <= MAX_METADATA)?;
    let moov = root.children(input, b"moov")?;
    require(!moov.has(b"mvex"))?;
    let (mut audio, mut video) = (None, None);
    for track in moov.0.iter().filter(|item| &item.kind == b"trak") {
        let trak = Boxes::read(input, track.body.clone())?;
        let mdia = trak.children(input, b"mdia")?;
        let handler = mdia.one(b"hdlr")?.data(input)?;
        let stbl = mdia.children(input, b"minf")?.children(input, b"stbl")?;
        match handler.get(8..12) {
            Some(b"soun") if audio.is_none() => {
                require(!trak.has(b"edts") && !stbl.has(b"ctts"))?;
                if let Some(count) = complete_count {
                    check_duration(&mdia.one(b"mdhd")?.data(input)?, count)?;
                }
                audio = Some(stbl.chunks(input, true)?);
            }
            Some(b"vide") if video.is_none() => video = Some(stbl.chunks(input, false)?),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
    Ok(SampleTable {
        audio: audio.ok_or(io::ErrorKind::InvalidData)?,
        video: video.ok_or(io::ErrorKind::InvalidData)?,
        mdat,
    })
}

fn selected_chunks(
    mut audio: Vec<Chunk>,
    video: &[Chunk],
    mdat: Range<u64>,
    first_missing: usize,
    end_exclusive: usize,
) -> io::Result<(usize, Vec<Chunk>)> {
    require(first_missing < end_exclusive && end_exclusive <= audio.len())?;
    require(audio[first_missing].size > i32::MAX as u64)?;

    let skip_failed = validate_chunks(&mut audio, video, mdat, Some(first_missing), end_exclusive)?;
    let first = first_missing + usize::from(skip_failed);
    // A verified oversized unit can be the last one the edit needs.
    // An empty suffix then represents just that gap on the audio clock.
    audio.truncate(end_exclusive);
    let file_start = if first == first_missing {
        first.saturating_sub(1)
    } else {
        first
    };
    Ok((first, audio.split_off(file_start)))
}

fn validate_chunks(
    audio: &mut [Chunk],
    video: &[Chunk],
    mdat: Range<u64>,
    first_missing: Option<usize>,
    end_exclusive: usize,
) -> io::Result<bool> {
    // The anomalous sample may itself occupy a huge chunk. Validate the next
    // independent offsets against BOTH tracks, never by adding its stsz entry.
    let mut previous_end = mdat.start;
    for chunk in video {
        require(chunk.offset >= previous_end && chunk.offset < mdat.end && chunk.size > 0)?;
        require(chunk.size <= mdat.end - chunk.offset)?;
        previous_end = chunk.offset + chunk.size;
    }
    let mut skip_failed = false;
    let mut previous_audio_end = mdat.start;
    for index in 0..end_exclusive {
        let next_audio = audio.get(index + 1).map_or(mdat.end, |other| other.offset);
        let chunk = &mut audio[index];
        require(mdat.contains(&chunk.offset))?;
        let before = video.partition_point(|other| other.offset < chunk.offset);
        let previous_video_end = if before > 0 {
            let last = &video[before - 1];
            last.offset + last.size
        } else {
            mdat.start
        };
        require(previous_video_end <= chunk.offset)?;
        let next_video = video.get(before).map_or(mdat.end, |other| other.offset);
        let limit = next_video.min(next_audio);
        require(limit > chunk.offset)?;
        let available = limit - chunk.offset;
        if Some(index) == first_missing {
            require(previous_video_end.max(previous_audio_end) == chunk.offset)?;
            if available == chunk.size {
                // Even the physical chunk exceeds the signed packet size.
                skip_failed = true;
            } else {
                require((2..=MAX_PAYLOAD).contains(&available))?;
                chunk.size = available;
            }
        } else {
            require((1..=MAX_PAYLOAD).contains(&chunk.size) && chunk.size <= available)?;
        }
        previous_audio_end = chunk.offset + chunk.size;
    }
    Ok(skip_failed)
}

struct Atom {
    kind: [u8; 4],
    body: Range<u64>,
}

impl Atom {
    fn data(&self, input: &mut (impl Read + Seek)) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; (self.body.end - self.body.start) as usize];
        input.seek(SeekFrom::Start(self.body.start))?;
        input.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

struct Boxes(Vec<Atom>);

impl Boxes {
    fn read(input: &mut (impl Read + Seek), range: Range<u64>) -> io::Result<Self> {
        let mut boxes = Vec::new();
        let mut offset = range.start;
        while offset < range.end {
            require(boxes.len() < 4096 && range.end - offset >= 8)?;
            input.seek(SeekFrom::Start(offset))?;
            let mut header = [0; 8];
            input.read_exact(&mut header)?;
            let kind = header[4..].try_into().unwrap();
            let (size, header_size) = match uint(&header[..4]) {
                0 => (range.end - offset, 8),
                1 => {
                    require(range.end - offset >= 16)?;
                    input.read_exact(&mut header)?;
                    (u64::from_be_bytes(header), 16)
                }
                size => (u64::from(size), 8),
            };
            require(size >= header_size && size <= range.end - offset)?;
            boxes.push(Atom {
                kind,
                body: offset + header_size..offset + size,
            });
            offset += size;
        }
        Ok(Self(boxes))
    }

    fn has(&self, kind: &[u8; 4]) -> bool {
        self.0.iter().any(|item| &item.kind == kind)
    }

    fn one(&self, kind: &[u8; 4]) -> io::Result<&Atom> {
        let mut matches = self.0.iter().filter(|item| &item.kind == kind);
        let found = matches.next().ok_or(io::ErrorKind::InvalidData)?;
        require(matches.next().is_none())?;
        Ok(found)
    }

    fn children(&self, input: &mut (impl Read + Seek), kind: &[u8; 4]) -> io::Result<Self> {
        Self::read(input, self.one(kind)?.body.clone())
    }

    fn chunks(&self, input: &mut (impl Read + Seek), audio: bool) -> io::Result<Vec<Chunk>> {
        require(!self.has(b"stz2") && self.has(b"co64") != self.has(b"stco"))?;
        let (tag, width) = if self.has(b"co64") {
            (b"co64", 8)
        } else {
            (b"stco", 4)
        };
        let offsets = self.one(tag)?.data(input)?;
        let offsets = entries(&offsets, width)?;
        let sizes = self.one(b"stsz")?.data(input)?;
        require(sizes.starts_with(&[0; 8]))?;
        let mut sizes = entries(&sizes[4..], 4)?;
        let mapping = self.one(b"stsc")?.data(input)?;
        let mut runs = entries(&mapping, 12)?.peekable();
        if audio {
            let timing = self.one(b"stts")?.data(input)?;
            let mut timing = entries(&timing, 8)?;
            let run = timing.next().ok_or(io::ErrorKind::InvalidData)?;
            require(
                timing.len() == 0
                    && uint(&run[..4]) as usize == sizes.len()
                    && uint(&run[4..]) == 1024,
            )?;
        }

        require(offsets.len() <= sizes.len())?;
        let mut chunks = Vec::with_capacity(offsets.len());
        let mut count = 0;
        for (i, bytes) in offsets.enumerate() {
            if let Some(run) = runs.next_if(|run| uint(&run[..4]) as usize == i + 1) {
                count = uint(&run[4..8]) as usize;
                require(uint(&run[8..]) == 1)?;
            }
            require(count > 0 && count <= sizes.len() && (!audio || count == 1))?;
            let offset = if width == 8 {
                u64::from_be_bytes(bytes.try_into().unwrap())
            } else {
                u64::from(uint(bytes))
            };
            let size = sizes
                .by_ref()
                .take(count)
                .map(|size| u64::from(uint(size)))
                .sum();
            chunks.push(Chunk { offset, size });
        }
        require(!chunks.is_empty() && runs.len() == 0 && sizes.len() == 0)?;
        Ok(chunks)
    }
}

fn uint(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().expect("four bytes"))
}

fn entries(data: &[u8], width: usize) -> io::Result<std::slice::ChunksExact<'_, u8>> {
    require(data.len() >= 8 && data.starts_with(&[0; 4]))?;
    let entries = data[8..].chunks_exact(width);
    require(entries.remainder().is_empty() && entries.len() == uint(&data[4..8]) as usize)?;
    Ok(entries)
}

#[cfg(test)]
mod tests;
