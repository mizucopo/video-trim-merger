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

    fn write_piece(
        &self,
        edit: &Edit,
        path: &Path,
        range: Range<usize>,
        copy: bool,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), RenderError> {
        let clip = &edit.clip;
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
            _bounded = damaged_video::bounded_input(
                &mut command,
                edit,
                span,
                start,
                path.parent().unwrap(),
            )?;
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
            .arg(path);
        let label = if copy {
            "映像をコピー中"
        } else {
            "切り口をエンコード中"
        };
        let method = match (copy, self.codec) {
            (true, _) => "copy",
            (false, Codec::H264) => "libx264",
            (false, Codec::Hevc) => "libx265",
        };
        let timer = Timer::new("splice", method);
        run_with_progress(
            &mut command,
            operation,
            None,
            timed_progress(progress, label, &clip.name, 0., self.time(range.len())),
        )?;
        timer.finish();
        Ok(())
    }

    fn preview_end(&self) -> usize {
        self.copy_from.saturating_add(3).min(self.frames.end)
    }

    // Test the actual handoff before copying the remainder of a long recording.
    // Keep the encoded frames in the export's temporary directory for final muxing.
    pub(super) fn prepare(
        &self,
        edit: &Edit,
        parent: &Path,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Option<tempfile::TempDir>, RenderError> {
        check_cancelled(operation)?;
        let lead = self.frames.start..self.copy_from;
        if lead.is_empty() {
            return Ok(None);
        }
        let prepared = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
        let cut = prepared.path().join("cut.mp4");
        self.write_piece(edit, &cut, lead.clone(), false, operation, progress)?;
        let packets = packet_tracks_with_progress(
            &cut,
            &[Some(0)],
            false,
            operation,
            timed_progress(
                progress,
                "切り口を検証中",
                &edit.clip.name,
                0.,
                self.time(lead.len()),
            ),
        )?;
        if packets[0].len() != lead.len()
            || packets[0].iter().enumerate().any(|(i, p)| {
                p.discard
                    || (p.pts - self.time(i)).abs() > TICK
                    || (p.length - self.step).abs() > TICK
            })
        {
            return Err(RenderError::Incompatible(UNSAFE.into()));
        }
        verify_encoded(&cut, edit.clip.video(), &packets[0], operation)
            .map_err(RenderError::Incompatible)?;
        if self.copies() {
            let copy = prepared.path().join("copy.mp4");
            self.write_piece(
                edit,
                &copy,
                self.copy_from..self.preview_end(),
                true,
                operation,
                progress,
            )?;
            let mut target = edit.clip.video().clone();
            target["codec_tag_string"] = tag(edit.clip.video()).into();
            super::join::verify(
                &cut,
                &copy,
                &target,
                true,
                operation,
                progress,
                &edit.clip.name,
            )?;
        }
        Ok(Some(prepared))
    }

    pub(super) fn stage(
        &self,
        edit: &Edit,
        folder: &Path,
        operation: Option<&Operation>,
        prepared: Option<&Path>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<PathBuf, RenderError> {
        check_cancelled(operation)?;
        let mut list = String::from("ffconcat version 1.0\n");
        for (range, name, copy) in [
            (self.frames.start..self.copy_from, "cut.mp4", false),
            (self.copy_from..self.frames.end, "copy.mp4", true),
        ] {
            if range.is_empty() {
                continue;
            }
            let path = folder.join(name);
            if copy && (prepared.is_none() || self.preview_end() < self.frames.end) {
                self.write_piece(edit, &path, range.clone(), true, operation, progress)?;
            } else {
                let prepared = prepared.ok_or("変換済みの切り口を確認できません。")?;
                fs::rename(prepared.join(name), path).map_err(|e| e.to_string())?;
            }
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

    #[test]
    #[ignore = "requires local FFmpeg with H.264 and HEVC encoders"]
    fn preflight_reuses_the_exact_encoded_cut_and_limits_the_copy_probe() {
        let time = |n: usize| n as f64 * 1001.0 / 30000.0;
        for codec in ["libx264", "libx265"] {
            let input = tempfile::tempdir().unwrap();
            let source = input.path().join("source.mp4");
            let mut command = output_command().unwrap();
            command.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x96:rate=30000/1001:duration=2",
                "-c:v",
                codec,
                "-bf",
                "0",
                "-g",
                "30",
            ]);
            if codec == "libx265" {
                command.args(["-x265-params", "log-level=error:open-gop=0:scenecut=0"]);
            } else {
                command.args(["-sc_threshold", "0"]);
            }
            media::run(command.arg(&source)).unwrap();
            let (clips, _) = media::discover(input.path()).unwrap();
            let packets = packet_tracks(&source, &[Some(0)], true, None).unwrap();
            for end in [30, 31, 50] {
                let requests = serde_json::from_value(serde_json::json!([{
                    "id": clips[0].id,
                    "exclusions": [
                        {"kind":"manual", "start":0.0, "end":time(29)},
                        {"kind":"manual", "start":time(end), "end":clips[0].duration}
                    ]
                }]))
                .unwrap();
                let mut plan = Plan::for_export(&clips, requests, &[]).unwrap();
                let edit = &mut plan.edits[0];
                let section = sections(edit, &packets[0]).unwrap().pop().unwrap();
                assert_eq!(section.copy_from, 30);
                let mut events = Vec::new();
                let prepared = section
                    .prepare(edit, input.path(), None, &mut |event| events.push(event))
                    .unwrap()
                    .unwrap();
                assert!(events.iter().any(|event| matches!(event,
                    Progress::Timed { label: "切り口を検証中", duration, .. } if (*duration - time(1)).abs() < TICK
                )));
                let cut = prepared.path().join("cut.mp4");
                let encoded = fs::read(&cut).unwrap();
                if end > 30 {
                    assert!(events.iter().any(|event| matches!(event,
                        Progress::Timed { label: "つなぎ目の時刻を検証中", processed: Some(t), .. } if *t > 0.
                    )));
                    assert!(events.iter().any(|event| matches!(event,
                        Progress::Counted { label: "つなぎ目の再生を検証中", completed, total, .. }
                        if completed == total && *total == 1 + (end - 30).min(3)
                    )));
                    let preview = prepared.path().join("copy.mp4");
                    let probe = packet_tracks(&preview, &[Some(0)], false, None).unwrap();
                    assert_eq!(probe[0].len(), (end - 30).min(3));
                }
                // For short tails all the packets have already been processed.
                // Even a missing input here cannot trigger another encoding.
                if end <= 31 {
                    edit.clip.path = input.path().join("unavailable.mp4");
                }
                let stage = tempfile::tempdir_in(input.path()).unwrap();
                section
                    .stage(edit, stage.path(), None, Some(prepared.path()), &mut |_| {})
                    .unwrap();
                assert!(!cut.exists());
                assert_eq!(fs::read(stage.path().join("cut.mp4")).unwrap(), encoded);
                if end > 30 {
                    let copy = stage.path().join("copy.mp4");
                    let output = packet_tracks(&copy, &[Some(0)], false, None).unwrap();
                    assert_eq!(output[0].len(), end - 30);
                }
            }
        }
    }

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
