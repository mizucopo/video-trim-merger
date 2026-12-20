//! Re-read displaced MP4 samples without editing the index or the source.
//! Only handle non-reordered HEVC with four-byte NAL lengths. Require a
//! unique IDR and matching indexed sample boundaries, then strict decoding.
use super::*;
use std::io::Write;
use std::ops::Range;

const SEARCH: u64 = 8 * 1024 * 1024;
const MAX_SAMPLE: usize = 32 * 1024 * 1024;
const START_CODE: &[u8] = &[0, 0, 0, 1];

fn parameters(config: &[u8]) -> Option<Vec<u8>> {
    // HEVCDecoderConfigurationRecord (hvcC)
    if config.first() != Some(&1) || config.get(21)? & 3 != 3 {
        return None;
    }
    let mut bytes = config.get(23..)?;
    let mut result = Vec::new();
    for _ in 0..config[22] {
        let count = u16::from_be_bytes(bytes.get(1..3)?.try_into().ok()?);
        bytes = &bytes[3..];
        for _ in 0..count {
            let size = usize::from(u16::from_be_bytes(bytes.get(..2)?.try_into().ok()?));
            result.extend(START_CODE);
            result.extend(bytes.get(2..2 + size)?);
            bytes = &bytes[2 + size..];
        }
    }
    (!result.is_empty()).then_some(result)
}

// One picture may be split across several slices. The first slice must
// start a picture and the remaining slices must belong to that picture.
fn sample(mut data: &[u8], key: bool, mut write: impl FnMut(&[u8])) -> Option<()> {
    let mut picture = false;
    while !data.is_empty() {
        let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let nal = data.get(4..4 + size)?;
        if nal.len() < 3 || nal[0] & 0x81 != 0 || nal[1] & 0xf8 != 0 || nal[1] & 7 == 0 {
            return None;
        }
        let kind = nal[0] >> 1;
        if kind < 32 {
            if key != matches!(kind, 19 | 20) || (nal[2] & 0x80 != 0) == picture {
                return None;
            }
            picture = true;
        }
        write(nal);
        data = &data[4 + size..];
    }
    picture.then_some(())
}

fn locate(
    file: &mut File,
    region: Range<u64>,
    pos: u64,
    size: usize,
    operation: Option<&Operation>,
) -> Result<Option<u64>, String> {
    let start = region.start.max(pos.saturating_sub(SEARCH));
    let end = region.end.min(pos.saturating_add(SEARCH + size as u64));
    if size < 7 || end.saturating_sub(start) < size as u64 {
        return Ok(None);
    }
    let mut bytes = vec![0; (end - start) as usize];
    file.seek(SeekFrom::Start(start))
        .and_then(|_| file.read_exact(&mut bytes))
        .map_err(|e| e.to_string())?;
    let mut found = None;
    for (offset, window) in bytes.windows(size).enumerate() {
        if offset % 65536 == 0 {
            check_cancelled(operation)?;
        }
        // Skip impossible length prefixes before parsing a complete sample.
        if usize::from(window[0]) > size >> 24 || sample(window, true, |_| {}).is_none() {
            continue;
        }
        if found.is_some() {
            return Ok(None);
        }
        found = Some(start + offset as u64);
    }
    Ok(found)
}

pub(super) fn recover(
    clip: &Clip,
    operation: Option<&Operation>,
    packets: &mut [Picture],
    progress: &mut dyn FnMut(Progress),
) -> Result<(), String> {
    let total = packets.iter().filter(|p| p.key && p.luma.is_none()).count();
    if total == 0 {
        return Ok(());
    }
    progress(Progress::step(
        "読み取れなかった映像の位置を確認中",
        &clip.name,
    ));
    let regions = container_metadata(&clip.path)
        .map_err(|e| e.to_string())?
        .media_data;
    let index = clip.video_index().to_string();
    let config = run_with_operation(
        input_options(ffmpeg()?.args([
            "-v",
            "error",
            "-nostdin",
            &format!("-dump_attachment:{index}"),
            "pipe:1",
        ]))
        .arg("-i")
        .arg(&clip.path)
        .args([
            "-map",
            &format!("0:{index}"),
            "-frames:v",
            "0",
            "-c",
            "copy",
            "-f",
            "null",
            "-",
        ]),
        operation,
    )?;
    let Some(header) = parameters(&config) else {
        return Ok(());
    };
    let mut input = File::open(&clip.path).map_err(|e| e.to_string())?;
    // Don't mistake a later, healthy keyframe with the same encoded
    // length for the displaced one or consume its bytes twice.
    let mut verified: Vec<_> = packets
        .iter()
        .filter(|p| p.luma.is_some())
        .filter_map(|p| p.location.map(|(offset, _)| offset))
        .collect();
    verified.sort_unstable();
    let mut last_end = 0;
    let mut completed = 0;
    for group in packets.chunk_by_mut(|_, p| !p.key) {
        check_cancelled(operation)?;
        if group[0].key && group[0].luma.is_none() {
            progress(Progress::Counted {
                label: "読み取れなかった映像を再検査中",
                detail: clip.name.clone(),
                completed,
                total,
                unit: "区間",
            });
            completed += 1;
        }
        let Some((pos, size)) = group[0].location else {
            continue;
        };
        if !group[0].key || group[0].luma.is_some() || size > MAX_SAMPLE {
            if let Some((pos, size)) = group
                .iter()
                .rev()
                .find(|p| p.luma.is_some())
                .and_then(|p| p.location)
            {
                last_end = pos.saturating_add(size as u64);
            }
            continue;
        }
        let Some(region) = regions.iter().find(|r| r.contains(&pos)) else {
            continue;
        };
        let limit = verified
            .get(verified.partition_point(|&offset| offset < pos))
            .map_or(region.end, |&offset| region.end.min(offset));
        let Some(found) = locate(
            &mut input,
            region.start.max(last_end)..limit,
            pos,
            size,
            operation,
        )?
        else {
            continue;
        };
        let mut file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
        file.write_all(&header).map_err(|e| e.to_string())?;
        let mut ends = Vec::new();
        let mut end = found;
        for p in group.iter() {
            check_cancelled(operation)?;
            let Some((offset, len)) = p.location else {
                break;
            };
            let Some(offset) = offset.checked_sub(pos).and_then(|n| found.checked_add(n)) else {
                break;
            };
            if len > MAX_SAMPLE || offset < end || limit.saturating_sub(offset) < len as u64 {
                break;
            }
            let mut data = vec![0; len];
            input
                .seek(SeekFrom::Start(offset))
                .and_then(|_| input.read_exact(&mut data))
                .map_err(|e| e.to_string())?;
            let mut annex = Vec::new();
            if sample(&data, p.key, |nal| {
                annex.extend(START_CODE);
                annex.extend(nal);
            })
            .is_none()
            {
                break;
            }
            file.write_all(&annex).map_err(|e| e.to_string())?;
            end = offset + len as u64;
            ends.push((file.stream_position().map_err(|e| e.to_string())?, end));
        }
        let frames = verified_prefix(&file, &ends, operation)?;
        if !frames.is_empty() {
            last_end = ends[frames.len() - 1].1;
            for (packet, frame) in group.iter_mut().zip(frames) {
                packet.luma = Some(frame);
            }
        }
    }
    Ok(())
}

// Structurally intact NALs can still contain a damaged slice. Shorten
// the file at a sample boundary and require a clean independent run.
fn verified_prefix(
    file: &tempfile::NamedTempFile,
    ends: &[(u64, u64)],
    operation: Option<&Operation>,
) -> Result<Vec<Luma>, String> {
    let mut n = ends.len();
    while n > 0 {
        file.as_file()
            .set_len(ends[n - 1].0)
            .map_err(|e| e.to_string())?;
        let mut command = ffmpeg()?;
        command
            .args(STRICT)
            .args([
                "-threads:v",
                "1",
                "-protocol_whitelist",
                "file",
                "-f",
                "hevc",
                "-i",
            ])
            .arg(file.path())
            .args(["-vf", GRAY, "-fps_mode", "passthrough"]);
        let mut frames = Vec::new();
        let clean = decode(&mut command, operation, |frame| frames.push(frame))?;
        if clean && frames.len() == n {
            return Ok(frames);
        }
        n = frames.len().min(n - 1);
    }
    Ok(Vec::new())
}
