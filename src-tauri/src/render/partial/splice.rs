//! Smart cuts for progressive, constant-rate video without frame reordering.
//! avc3 and hev1 allow in-band parameter sets. Require them at every IDR,
//! including where we switch back from the boundary encoder to the source.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

#[derive(Clone, Copy)]
enum Codec {
    H264,
    Hevc,
}

impl Codec {
    fn for_target(target: &Value) -> Result<Self, String> {
        match (
            target["codec_name"].as_str(),
            target["codec_tag_string"].as_str(),
        ) {
            (Some("h264"), Some("avc1" | "avc3")) if x264_profile(target).is_some() => {
                Ok(Self::H264)
            }
            (Some("hevc"), Some("hvc1" | "hev1")) if target["profile"] == "Main" => Ok(Self::Hevc),
            _ => Err("切り口の変換に対応していない映像形式またはプロファイルです。".into()),
        }
    }
}

pub(super) struct Section {
    codec: Codec,
    frames: Range<usize>,
    copy_from: usize,
    step: f64,
}

const UNSAFE: &str = "映像の切断位置、フレーム間隔または独立した再生開始位置を確認できません。";

pub(super) fn sections(edit: &Edit, packets: &[Packet]) -> Result<Vec<Section>, String> {
    let clip = &edit.clip;
    let target = clip.video();
    let codec = Codec::for_target(target)?;
    let (num, den) = target_fps(target).ok_or(UNSAFE)?;
    let step = f64::from(den) / f64::from(num);
    if !simple_tracks(clip)
        || !clip.protected_features().is_empty()
        || clip.video_start() != 0.0
        || target["has_b_frames"] != 0
        || !matches!(target["pix_fmt"].as_str(), Some("yuv420p" | "yuvj420p"))
        || !matches!(
            target["field_order"].as_str(),
            None | Some("unknown" | "progressive")
        )
        || !target["side_data_list"].is_null()
        || target["sample_aspect_ratio"] != "1:1"
    {
        return Err("切り口の変換には、フレームの並べ替えがない SDR 映像が必要です。".into());
    }
    edit.kept
        .iter()
        .map(|span| {
            let first = (span.start / step).round() as usize;
            let end = (span.end / step).round() as usize;
            let frames = first..end;
            let selected = packets.get(frames.clone()).ok_or(UNSAFE)?;
            if selected.is_empty()
                || (span.start - first as f64 * step).abs() > TICK
                || (span.end - end as f64 * step).abs() > TICK
                || selected.iter().zip(frames.clone()).any(|(p, n)| {
                    p.discard
                        || (p.pts - n as f64 * step).abs() > TICK
                        || (p.length - step).abs() > TICK
                })
            {
                return Err(UNSAFE.into());
            }
            let copy_from = selected
                .iter()
                .position(|p| p.key)
                .map_or(end, |n| first + n);
            Ok(Section {
                codec,
                frames,
                copy_from,
                step,
            })
        })
        .collect()
}

impl Section {
    fn time(&self, frame: usize) -> f64 {
        frame as f64 * self.step
    }

    pub(super) fn change(&self) -> Option<String> {
        (self.frames.start < self.copy_from).then(|| {
            let encoder = match self.codec {
                Codec::H264 => "H.264（libx264、CRF 18）",
                Codec::Hevc => "HEVC（libx265、CRF 18）",
            };
            format!(
                "映像の {:.6} ～ {:.6} 秒だけを {encoder}に変換します。",
                self.time(self.frames.start),
                self.time(self.copy_from)
            )
        })
    }

    pub(super) fn copies(&self) -> bool {
        self.copy_from < self.frames.end
    }

    pub(super) fn join(&self) -> Option<f64> {
        (self.copies() && self.frames.start != self.copy_from)
            .then(|| self.time(self.copy_from - self.frames.start))
    }

    pub(super) fn stage(
        &self,
        edit: &Edit,
        folder: &Path,
        operation: Option<&Operation>,
    ) -> Result<PathBuf, RenderError> {
        let clip = &edit.clip;
        let mut list = String::from("ffconcat version 1.0\n");
        for (range, name, copy) in [
            (self.frames.start..self.copy_from, "cut.mp4", false),
            (self.copy_from..self.frames.end, "copy.mp4", true),
        ] {
            if range.is_empty() {
                continue;
            }
            let mut command = output_command()?;
            let start = self.time(range.start);
            // Seek at or slightly after the key's timestamp for stream copy;
            // rounding down by a microsecond can select the previous GOP.
            let seek = if copy { start + 0.000_001 } else { start };
            let _bounded;
            if !copy && !edit.video_damage.is_empty() {
                command.arg("-copyts");
                let span = Span {
                    start,
                    end: self.time(range.end),
                };
                _bounded = damaged_video::bounded_input(&mut command, edit, span, start, folder)?;
                command.args(["-filter:v", "trim=start=0,setpts=PTS-STARTPTS"]);
            } else {
                media::input_options(&mut command)
                    .args(["-ss", &format!("{seek:.6}"), "-i"])
                    .arg(&clip.path);
            }
            command.args([
                "-map",
                &format!("0:{}", clip.video_index()),
                "-frames:v",
                &range.len().to_string(),
            ]);
            if copy {
                let filter = match self.codec {
                    Codec::H264 => "h264_mp4toannexb",
                    Codec::Hevc => "hevc_mp4toannexb",
                };
                command.args(["-c:v", "copy", "-bsf:v", filter]);
            } else {
                configure_encoder(&mut command, clip.video());
            }
            let scale = clip.video()["time_base"]
                .as_str()
                .and_then(|v| ratio(v, '/'))
                .filter(|&(n, _)| n == 1)
                .ok_or_else(|| RenderError::Invalid(UNSAFE.into()))?
                .1;
            command
                .args([
                    "-tag:v",
                    tag(clip.video()),
                    "-video_track_timescale",
                    &scale.to_string(),
                    "-movie_timescale",
                    "1000000",
                    "-map_metadata",
                    "-1",
                    "-map_chapters",
                    "-1",
                ])
                .arg(folder.join(name));
            run_with_progress(&mut command, operation, None, |_| {})?;
            list.push_str(&format!(
                "file {name}\nduration {:.6}\n",
                self.time(range.len())
            ));
        }
        let list_path = folder.join("video.ffconcat");
        fs::write(&list_path, list).map_err(|error| error.to_string())?;
        Ok(list_path)
    }

    pub(super) fn verify(
        &self,
        path: &Path,
        source: &[Packet],
        staged: &[Packet],
        operation: Option<&Operation>,
    ) -> Result<(), String> {
        if staged.len() != self.frames.len() {
            return Err(UNSAFE.into());
        }
        let mut input = fs::File::open(path).map_err(|e| e.to_string())?;
        for (i, packet) in self.frames.clone().zip(staged) {
            let copied = i >= self.copy_from;
            let original = &source[i];
            if (packet.pts - self.time(i - self.frames.start)).abs() > TICK
                || (packet.length - self.step).abs() > TICK
                || packet.discard
                || (copied && packet.key != original.key)
                || (i == self.frames.start && !packet.key)
            {
                return Err(UNSAFE.into());
            }
            if packet.key {
                check_cancelled(operation)?;
                check_headers(self.codec, &mut input, packet, copied.then_some(original))?;
            } else if copied
                && (packet.hash != original.hash || !packet.hash.starts_with("SHA256:"))
            {
                return Err("コピーした映像が元のパケットと一致しません。".into());
            }
        }
        Ok(())
    }
}

pub(super) fn tag(target: &Value) -> &'static str {
    if target["codec_name"] == "h264" {
        "avc3"
    } else {
        "hev1"
    }
}

pub(super) fn configure_encoder(command: &mut Command, target: &Value) {
    if target["codec_name"] == "h264" {
        command.args([
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-x264-params",
            "repeat-headers=1:open-gop=0:bframes=0",
        ]);
        configure_target(command, target);
    } else {
        command.args([
            "-c:v",
            "libx265",
            "-crf",
            "18",
            "-x265-params",
            "log-level=error:repeat-headers=1:open-gop=0:bframes=0",
        ]);
        configure_color(command, target);
    }
}

pub(super) fn verify_encoded(
    path: &Path,
    target: &Value,
    staged: &[Packet],
    operation: Option<&Operation>,
) -> Result<(), String> {
    let codec = Codec::for_target(target)?;
    if !staged.first().is_some_and(|p| p.key) {
        return Err(UNSAFE.into());
    }
    let mut input = fs::File::open(path).map_err(|e| e.to_string())?;
    for packet in staged.iter().filter(|p| p.key) {
        check_cancelled(operation)?;
        check_headers(codec, &mut input, packet, None)?;
    }
    Ok(())
}

// The mp4toannexb filters inject parameter sets before IDR pictures. Validate
// the length-prefixed NALs and compare the original packet with its source hash.
fn check_headers(
    codec: Codec,
    input: &mut fs::File,
    packet: &Packet,
    original: Option<&Packet>,
) -> Result<(), String> {
    let (pos, size) = packet.location.ok_or(UNSAFE)?;
    if size > 64 * 1024 * 1024 {
        return Err(UNSAFE.into());
    }
    let mut bytes = vec![0; size];
    input
        .seek(SeekFrom::Start(pos))
        .and_then(|_| input.read_exact(&mut bytes))
        .map_err(|e| e.to_string())?;
    verify_key(codec, &bytes, original)
}

fn verify_key(codec: Codec, bytes: &[u8], original: Option<&Packet>) -> Result<(), String> {
    let size = bytes.len();
    let mut remaining = bytes;
    // VPS (HEVC only), SPS, PPS.
    let mut headers = [matches!(codec, Codec::H264), false, false];
    let mut first_header = None;
    loop {
        let (len, body) = remaining.split_first_chunk::<4>().ok_or(UNSAFE)?;
        let (nal, rest) = body
            .split_at_checked(u32::from_be_bytes(*len) as usize)
            .ok_or(UNSAFE)?;
        let first = *nal.first().ok_or(UNSAFE)?;
        if first & 0x80 != 0 {
            return Err(UNSAFE.into());
        }
        let kind = match codec {
            Codec::H264 if nal.len() >= 2 => first & 31,
            Codec::Hevc if nal.len() >= 3 => (first >> 1) & 63,
            _ => return Err(UNSAFE.into()),
        };
        let header = match (codec, kind) {
            (Codec::H264, 7 | 8) => Some(kind - 6),
            (Codec::Hevc, 32..=34) => Some(kind - 32),
            (Codec::H264, 6 | 9) | (Codec::Hevc, 35 | 39) => None, // SEI or AUD
            (Codec::H264, 5) if first & 0x60 != 0 => break,
            (Codec::Hevc, 19 | 20) => break,
            _ => return Err(UNSAFE.into()),
        };
        if let Some(index) = header {
            first_header.get_or_insert(size - remaining.len());
            headers[usize::from(index)] = true;
        }
        remaining = rest;
    }
    if !headers.iter().all(|&x| x) {
        return Err(UNSAFE.into());
    }
    if let Some(source) = original {
        // An H.264 packet can start with an original SEI or AUD before
        // the inserted SPS/PPS. Preserve this prefix in the hash as well.
        let (_, original_size) = source.location.ok_or(UNSAFE)?;
        let begin = first_header.ok_or(UNSAFE)?;
        let added = size.checked_sub(original_size).ok_or(UNSAFE)?;
        if added > size - remaining.len() - begin {
            return Err(UNSAFE.into());
        }
        use std::fmt::Write;
        let mut hash = String::from("SHA256:");
        let mut digest = Sha256::new();
        digest.update(&bytes[..begin]);
        digest.update(&bytes[begin + added..]);
        for byte in digest.finalize() {
            write!(hash, "{byte:02x}").unwrap();
        }
        if hash != source.hash {
            return Err("キーフレームを元の映像と照合できません。".into());
        }
    }
    Ok(())
}

pub(super) fn matches(target: &Value, actual: &Value) -> bool {
    actual["codec_tag_string"] == tag(target)
        && actual["has_b_frames"] == 0
        && target_fps(target) == target_fps(actual)
        && matches!(
            actual["field_order"].as_str(),
            None | Some("unknown" | "progressive")
        )
        && VIDEO_FIELDS.iter().all(|&key| {
            matches!(key, "extradata_hash" | "field_order") || target[key] == actual[key]
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise the packet framing only. The final decoder verifies the pictures.
    fn avc(types: &[u8]) -> Vec<u8> {
        types
            .iter()
            .flat_map(|&header| [0, 0, 0, 2, header, 0x80])
            .collect()
    }

    #[test]
    fn requires_in_band_parameter_sets_and_an_idr() {
        let valid = avc(&[0x67, 0x68, 0x65]);
        verify_key(Codec::H264, &valid, None).unwrap();
        for bytes in [
            avc(&[0x67, 0x65]),
            avc(&[0x68, 0x65]),
            avc(&[0x67, 0x68, 0x41]),
            valid[..valid.len() - 1].to_vec(),
        ] {
            assert!(verify_key(Codec::H264, &bytes, None).is_err());
        }
        let hevc = [32, 33, 34, 20]
            .into_iter()
            .flat_map(|kind| [0, 0, 0, 3, kind << 1, 1, 0x80])
            .collect::<Vec<u8>>();
        verify_key(Codec::Hevc, &hevc, None).unwrap();
        assert!(verify_key(Codec::Hevc, &hevc[7..], None).is_err());
    }

    #[test]
    fn copied_h264_hash_includes_the_sei_before_the_injected_headers() {
        use std::fmt::Write;
        let source = avc(&[0x06, 0x65]);
        let mut hash = String::from("SHA256:");
        for byte in Sha256::digest(&source) {
            write!(hash, "{byte:02x}").unwrap();
        }
        let packet = Packet {
            location: Some((0, source.len())),
            hash,
            key: true,
            discard: false,
            pts: 0.0,
            length: 0.04,
            skip_samples: 0,
        };
        let staged = avc(&[0x06, 0x67, 0x68, 0x65]);
        verify_key(Codec::H264, &staged, Some(&packet)).unwrap();
        for index in [5, staged.len() - 1] {
            let mut changed = staged.clone();
            changed[index] ^= 1;
            assert!(verify_key(Codec::H264, &changed, Some(&packet)).is_err());
        }
    }
}
