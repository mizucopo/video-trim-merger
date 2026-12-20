//! HEVC smart cuts for a single progressive, constant-rate, non-reordered track.
//! hev1 permits in-band parameter sets. Both encoders' headers must be present
//! at independent access points, including where we switch back to the source.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

pub(super) struct Section {
    frames: Range<usize>,
    copy_from: usize,
    step: f64,
}

const UNSAFE: &str = "HEVC の切断位置、フレーム間隔または独立した再生開始位置を確認できません。";

pub(super) fn sections(edit: &Edit, packets: &[Packet]) -> Result<Vec<Section>, String> {
    let clip = &edit.clip;
    let target = clip.video();
    let (num, den) = target_fps(target).ok_or(UNSAFE)?;
    let step = f64::from(den) / f64::from(num);
    if !simple_tracks(clip)
        || !clip.protected_features().is_empty()
        || clip.video_start() != 0.0
        || target["has_b_frames"] != 0
        || target["profile"] != "Main"
        || !matches!(target["pix_fmt"].as_str(), Some("yuv420p" | "yuvj420p"))
        || !matches!(
            target["field_order"].as_str(),
            None | Some("unknown" | "progressive")
        )
        || !target["side_data_list"].is_null()
        || target["sample_aspect_ratio"] != "1:1"
        || !matches!(target["codec_tag_string"].as_str(), Some("hvc1" | "hev1"))
    {
        return Err("HEVC の切り口の変換には、並べ替えのない SDR・Main の映像が必要です。".into());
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
            // Never expand a boundary conversion to a long stretch without a sync sample.
            if (copy_from - first) as f64 * step > 2.0 {
                return Err("切り口から2秒以内に HEVC のコピーを再開できません。".into());
            }
            Ok(Section {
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
            format!(
                "映像の {:.6} ～ {:.6} 秒だけを HEVC（libx265、CRF 18）に変換します。",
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
                command.args(["-c:v", "copy", "-bsf:v", "hevc_mp4toannexb"]);
            } else {
                command.args([
                    "-c:v",
                    "libx265",
                    "-crf",
                    "18",
                    "-x265-params",
                    "log-level=error:repeat-headers=1:open-gop=0:bframes=0",
                ]);
                configure_color(&mut command, clip.video());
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
                    "hev1",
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
                || (copied && packet.key != original.key)
                || (i == self.frames.start && !packet.key)
            {
                return Err(UNSAFE.into());
            }
            if packet.key {
                check_cancelled(operation)?;
                check_headers(&mut input, packet, copied.then_some(original))?;
            } else if copied
                && (packet.hash != original.hash || !packet.hash.starts_with("SHA256:"))
            {
                return Err("コピーした HEVC 映像が元のパケットと一致しません。".into());
            }
        }
        Ok(())
    }
}

// hevc_mp4toannexb inserts parameter sets before IDR pictures. Validate the
// length-prefixed NALs and compare the untouched payload with the source hash.
fn check_headers(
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
    let mut remaining = bytes.as_slice();
    let mut headers = [false; 3];
    loop {
        let (len, body) = remaining.split_first_chunk::<4>().ok_or(UNSAFE)?;
        let (nal, rest) = body
            .split_at_checked(u32::from_be_bytes(*len) as usize)
            .ok_or(UNSAFE)?;
        let kind = (nal.first().ok_or(UNSAFE)? >> 1) & 63;
        match kind {
            32..=34 => headers[usize::from(kind - 32)] = true,
            35 | 39 => (),
            19 | 20 if headers.iter().all(|&x| x) => break,
            _ => return Err(UNSAFE.into()),
        }
        remaining = rest;
    }
    if let Some(source) = original {
        let (_, original_size) = source.location.ok_or(UNSAFE)?;
        if original_size < remaining.len() || original_size > size {
            return Err(UNSAFE.into());
        }
        use std::fmt::Write;
        let mut hash = String::from("SHA256:");
        for byte in Sha256::digest(&bytes[size - original_size..]) {
            write!(hash, "{byte:02x}").unwrap();
        }
        if hash != source.hash {
            return Err("HEVC のキーフレームを元の映像と照合できません。".into());
        }
    }
    Ok(())
}

pub(super) fn matches(target: &Value, actual: &Value) -> bool {
    actual["codec_tag_string"] == "hev1"
        && target_fps(target) == target_fps(actual)
        && matches!(
            actual["field_order"].as_str(),
            None | Some("unknown" | "progressive")
        )
        && VIDEO_FIELDS.iter().all(|&key| {
            matches!(key, "extradata_hash" | "field_order") || target[key] == actual[key]
        })
}
