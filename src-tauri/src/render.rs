use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;
use serde_json::Value;

use crate::destination::edit_record;
use crate::edit::{Edit, Plan, TimelineEntry};
use crate::media::{self, Clip, Span, number};
use crate::operation::{Operation, check_cancelled};
use crate::progress::{Progress, ProgressClock, clip_detail, counted_progress, timed_progress};

mod damaged_video;
pub(crate) use damaged_video::exclude_bad_video;
mod decoder;
use decoder::Decoder;
mod encoder;
mod partial;
mod recovery;
mod retained_audio;
mod source_packets;
pub(crate) use source_packets::SourcePackets;
pub(crate) mod timing;
pub(crate) use encoder::{GpuMode, RenderError, Target, Video};
pub(crate) use partial::{CheckedParts, Partial};
use timing::Timer;

const TICK: f64 = 0.001;
const SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Approval {
    kind: &'static str,
    reason: String,
    pub(crate) changes: Vec<String>,
    excluded_ranges: usize,
    silenced_ranges: usize,
    unverified_audio_sources: Vec<usize>,
}

impl Approval {
    pub(crate) fn is_partial_reencode(&self) -> bool {
        self.kind == "partial"
    }

    pub(crate) fn blocked(&self) -> bool {
        !self.unverified_audio_sources.is_empty()
    }
}

pub(crate) struct Encode {
    pub(crate) approval: Approval,
    width: u32,
    height: u32,
    fps: (u32, u32),
    audio: bool,
    #[cfg(test)]
    decoder: Option<Decoder>,
    recovered: std::collections::HashMap<usize, Result<retained_audio::Suffix, String>>,
}

fn whole(edit: &Edit, span: Span) -> bool {
    span.start == 0.0 && span.end == edit.clip.duration
}

pub(crate) fn needs_encoding(plan: &Plan) -> Option<String> {
    let first = &plan.adopted_edits().next()?.clip;
    plan.adopted_edits().find_map(|edit| {
        let clip = &edit.clip;
        if !simple_tracks(clip) {
            Some(format!("{} に追加トラックがあります。", clip.name))
        } else if frame_rate(first) != frame_rate(clip)
            || !equal_stream(first.video(), clip.video(), VIDEO_FIELDS)
            || match (first.audio(), clip.audio()) {
                (Some(left), Some(right)) => !equal_stream(left, right, AUDIO_FIELDS),
                (None, None) => false,
                _ => true,
            }
        {
            Some(format!(
                "{} の映像または音声の形式・設定がほかの素材と異なります。",
                clip.name
            ))
        } else {
            None
        }
    })
}

fn simple_tracks(clip: &Clip) -> bool {
    clip.probe.streams.len() == 1 + usize::from(clip.audio().is_some())
}

const VIDEO_FIELDS: &[&str] = &[
    "codec_name",
    "profile",
    "width",
    "height",
    "sample_aspect_ratio",
    "pix_fmt",
    "field_order",
    "color_range",
    "color_space",
    "color_transfer",
    "color_primaries",
    "chroma_location",
    "extradata_hash",
    "side_data_list",
];
const AUDIO_FIELDS: &[&str] = &[
    "codec_name",
    "profile",
    "sample_rate",
    "channels",
    "channel_layout",
    "extradata_hash",
    "side_data_list",
];

fn equal_stream(a: &Value, b: &Value, fields: &[&str]) -> bool {
    fields.iter().all(|key| a[*key] == b[*key])
}

fn rotation(stream: &Value) -> Result<i32, String> {
    let Some(entries) = stream["side_data_list"].as_array() else {
        return Ok(0);
    };
    let Some(matrix) = entries
        .iter()
        .find(|entry| entry["side_data_type"] == "Display Matrix")
    else {
        return Ok(0);
    };
    let columns = matrix["displaymatrix"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once(':').map(|(_, args)| args))
        .flat_map(str::split_whitespace)
        .filter_map(|value| value.parse::<i64>().ok())
        .collect::<Vec<_>>();
    let angle = matrix["rotation"]
        .as_i64()
        .ok_or("向きの情報を取得できません。")?;
    if columns.len() != 9
        || !matches!(angle, -180 | -90 | 0 | 90 | 180)
        || columns[0] * columns[4] - columns[1] * columns[3] != 65536_i64.pow(2)
        || columns[0..=4]
            .iter()
            .any(|value| !matches!(*value, -65536 | 0 | 65536))
        || columns[2] != 0
        || columns[5] != 0
        || columns[6..] != [0, 0, 1073741824]
    {
        return Err("回転以外を含む表示行列は向きを検証できません。".into());
    }
    Ok(angle as i32)
}

fn ratio(value: &str, separator: char) -> Option<(u32, u32)> {
    let (num, den) = value.split_once(separator)?;
    let (num, den) = (num.parse().ok()?, den.parse().ok()?);
    (num > 0 && den > 0).then_some((num, den))
}

fn frame_rate(clip: &Clip) -> (u32, u32) {
    clip.video()["avg_frame_rate"]
        .as_str()
        .and_then(|value| ratio(value, '/'))
        .filter(|(num, den)| {
            *num < 1_000_000 && (1.0..=120.0).contains(&(f64::from(*num) / f64::from(*den)))
        })
        .unwrap_or((30, 1))
}

// Prefer resolution, then frame rate. Changing the reference never changes playback order.
fn compare_quality(a: &Clip, b: &Clip) -> std::cmp::Ordering {
    let pixels = |clip: &Clip| u64::from(clip.width) * u64::from(clip.height);
    let (an, ad) = frame_rate(a);
    let (bn, bd) = frame_rate(b);
    pixels(a)
        .cmp(&pixels(b))
        .then_with(|| (u64::from(an) * u64::from(bd)).cmp(&(u64::from(bn) * u64::from(ad))))
}

fn display_size(clip: &Clip) -> Result<(u32, u32), String> {
    let (num, den) = clip.video()["sample_aspect_ratio"]
        .as_str()
        .and_then(|value| ratio(value, ':'))
        .unwrap_or((1, 1));
    let width = (f64::from(clip.width) * f64::from(num) / f64::from(den)).round() as u32;
    if rotation(clip.video())?.abs() == 90 {
        Ok((clip.height, width))
    } else {
        Ok((width, clip.height))
    }
}

struct ColorConversion {
    rgb_range: Option<String>,
    filter: String,
    assumptions: bool,
}

impl ColorConversion {
    fn filters(&self, width: u32, height: u32) -> String {
        let mut scale = format!("scale={width}:{height}");
        if let Some(range) = &self.rgb_range {
            // Convert RGB to the matrix and range declared to the colorspace filter.
            scale.push_str(&format!(
                ":in_range={range}:out_color_matrix=bt709:out_range=tv,format=yuv444p"
            ));
        }
        format!("{scale},setsar=1,{}", self.filter)
    }
}

fn color_options(clip: &Clip) -> Result<ColorConversion, String> {
    let video = clip.video();
    let mut assumptions = false;
    let mut value = |key: &str, supported: &[&str], default: &str| match video[key].as_str() {
        None | Some("unknown" | "unspecified") => {
            assumptions = true;
            Ok(default.to_string())
        }
        Some(value) if supported.contains(&value) => Ok(value.to_string()),
        Some(_) => Err(format!(
            "{} の色設定（{key}）を安全に変換できません。",
            clip.name
        )),
    };
    let pixel = video["pix_fmt"].as_str().unwrap_or_default();
    if pixel.starts_with("yuva")
        || pixel.starts_with("gbrap")
        || ["rgba", "bgra", "argb", "abgr"]
            .iter()
            .any(|prefix| pixel.starts_with(prefix))
    {
        return Err(format!("{} の透明度を維持できません。", clip.name));
    }
    let rgb_pixel = ["rgb", "bgr", "gbr", "0rgb", "0bgr", "x2rgb", "x2bgr"]
        .iter()
        .any(|prefix| pixel.starts_with(prefix));
    let space = value(
        "color_space",
        &["bt709", "smpte170m", "bt470bg", "smpte240m", "gbr"],
        if rgb_pixel { "gbr" } else { "bt709" },
    )?;
    let primary = value(
        "color_primaries",
        &[
            "bt709",
            "smpte170m",
            "bt470bg",
            "smpte240m",
            "smpte431",
            "smpte432",
        ],
        "bt709",
    )?;
    let transfer = value(
        "color_transfer",
        &[
            "bt709",
            "smpte170m",
            "smpte240m",
            "gamma22",
            "gamma28",
            "iec61966-2-1",
        ],
        "bt709",
    )?;
    let default_range = if pixel.starts_with("yuvj") || space == "gbr" {
        "pc"
    } else {
        "tv"
    };
    let range = value("color_range", &["tv", "pc"], default_range)?;
    let rgb = space == "gbr";
    let (space, input_range) = if rgb {
        ("bt709", "tv")
    } else {
        (&*space, &*range)
    };
    Ok(ColorConversion {
        filter: format!(
            "colorspace=all=bt709:range=tv:format=yuv420p:ispace={space}:iprimaries={primary}:itrc={transfer}:irange={input_range}"
        ),
        rgb_range: rgb.then_some(range),
        assumptions,
    })
}

impl Encode {
    pub(crate) fn target(&self) -> Target<'_> {
        Target {
            width: self.width,
            height: self.height,
            fps: self.fps,
            partial: None,
            in_band: false,
            hevc_cuts: false,
        }
    }

    pub(crate) fn new(
        plan: &Plan,
        reason: String,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Self, String> {
        let reference = plan
            .adopted_edits()
            .map(|edit| &edit.clip)
            .reduce(|a, b| if compare_quality(a, b).is_lt() { b } else { a })
            .ok_or("採用する区間がありません。")?;
        let fps = frame_rate(reference);
        let (width, height) = display_size(reference)?;
        if width == 0 || height == 0 || width > 8192 || height > 8192 {
            return Err("書き出しの解像度を決められません。".into());
        }
        let (width, height) = (width.next_multiple_of(2), height.next_multiple_of(2));
        let audio = plan.adopted_edits().any(|edit| edit.clip.audio().is_some());
        let mut changes = vec![
            format!("映像を H.264・{width} × {height}・{}/{} fps・SDR BT.709 8-bit に統一します。再圧縮で細部が変化します。", fps.0, fps.1),
            "元の表示方向と縦横比に合わせて配置し、収まらない部分は黒帯にします。採用区間の長さは出力フレーム単位に丸めます。".to_string(),
        ];
        if audio {
            changes.push("音声を AAC 48 kHz ステレオに変換します。素材内で音声のない区間には無音を入れ、映像と同じ時間範囲を使います。".into());
        }
        let mut assumptions = Vec::new();
        for edit in plan.adopted_edits() {
            let clip = &edit.clip;
            if !clip.protected_features().is_empty() {
                return Err(format!(
                    "{} の {} を保った再エンコードに対応していません。",
                    clip.name,
                    clip.protected_features().join("・")
                ));
            }
            if !simple_tracks(clip) {
                return Err(format!(
                    "{} の追加トラックを保った書き出しに対応していません。",
                    clip.name
                ));
            }
            if !matches!(
                clip.video()["field_order"].as_str(),
                None | Some("unknown" | "progressive")
            ) {
                return Err(format!(
                    "{} のインターレースを保った再エンコードに対応していません。",
                    clip.name
                ));
            }
            if display_size(clip)?.0 == 0 || clip.height == 0 {
                return Err(format!("{} の解像度を取得できません。", clip.name));
            }
            if color_options(clip)?.assumptions {
                assumptions.push(clip.relative_path.as_str());
            }
        }
        if !assumptions.is_empty() {
            changes.push(format!("色の記録がない項目は BT.709 と素材のピクセル形式の標準レンジとして扱います（{}）。", assumptions.join("、")));
        }
        let (video_changes, excluded_ranges) = plan.video_changes();
        changes.extend(video_changes);
        let mut recovered = std::collections::HashMap::new();
        let count = plan.adopted_edits().count();
        for (index, edit) in plan.adopted_edits().enumerate() {
            let detail = clip_detail(index, count, &edit.clip);
            match retained_audio::for_full(edit, operation, progress, &detail) {
                Ok(None) => (),
                Ok(Some(suffix)) => {
                    if edit.kept.iter().any(|&span| suffix.affects(span)) {
                        changes.push(suffix.description(edit));
                    }
                    recovered.insert(edit.clip.id, Ok(suffix));
                }
                Err(error) => {
                    check_cancelled(operation)?;
                    let reason = format!(
                        "{} の採用区間の元音声を確認できません。後続の音声を失う可能性があるため、全体変換でも書き出しを中止します。{error}",
                        edit.clip.name
                    );
                    changes.push(reason.clone());
                    recovered.insert(edit.clip.id, Err(reason));
                }
            }
        }
        // Use the numbers shown in the selected order, including fully excluded clips.
        let unverified_audio_sources = plan
            .edits
            .iter()
            .enumerate()
            .filter(|(_, edit)| recovered.get(&edit.clip.id).is_some_and(Result::is_err))
            .map(|(index, _)| index + 1)
            .collect();
        let mut settings = Self {
            recovered,
            #[cfg(test)]
            decoder: None,
            approval: Approval {
                kind: "full",
                reason,
                changes,
                excluded_ranges,
                silenced_ranges: 0,
                unverified_audio_sources,
            },
            width,
            height,
            fps,
            audio,
        };
        let mut timeline = settings.encode_timeline(plan)?.into_iter();
        if audio && !settings.approval.blocked() {
            for edit in plan.adopted_edits() {
                let recovered = settings.recovered.get(&edit.clip.id);
                for (entry, _) in timeline.by_ref().take(edit.kept.len()) {
                    let samples = round_to_samples(entry.output_range.end)
                        - round_to_samples(entry.output_range.start);
                    let used = retained_audio::output_span(
                        entry.source_range,
                        samples as f64 / f64::from(SAMPLE_RATE),
                    );
                    settings.approval.silenced_ranges += match recovered {
                        Some(Ok(suffix)) => suffix.gap_count(used),
                        _ => retained_audio::full_padding_ranges(&edit.clip, used),
                    };
                }
            }
        }
        Ok(settings)
    }

    fn encode_timeline<'a>(&self, plan: &'a Plan) -> Result<Vec<(TimelineEntry<'a>, u64)>, String> {
        let mut requested = 0.0;
        let mut frame = 0_u64;
        let mut entries = Vec::new();
        let fps = f64::from(self.fps.0) / f64::from(self.fps.1);
        for edit in plan.adopted_edits() {
            let native = frame_rate(&edit.clip);
            for &range in &edit.kept {
                requested += range.length();
                let end = (requested * fps).round() as u64;
                if end <= frame || range.length() + TICK < f64::from(native.1) / f64::from(native.0)
                {
                    return Err(format!(
                        "{} に1フレームより短い採用区間があります。除外区間を見直してください。",
                        edit.clip.name
                    ));
                }
                entries.push((
                    TimelineEntry {
                        source: &edit.clip.relative_path,
                        source_range: range,
                        output_range: Span {
                            start: frame as f64 / fps,
                            end: end as f64 / fps,
                        },
                        audio: if edit.clip.audio().is_some() {
                            "source"
                        } else if self.audio {
                            "silence"
                        } else {
                            "none"
                        },
                    },
                    end - frame,
                ));
                frame = end;
            }
        }
        Ok(entries)
    }
}

pub(crate) struct Rendered {
    pub(crate) path: PathBuf,
    pub(crate) record: String,
}

#[cfg(unix)]
fn concat_source(path: &Path, folder: &Path, index: usize) -> Result<String, String> {
    let relative = format!("source-{index}");
    std::os::unix::fs::symlink(path, folder.join(&relative)).map_err(|error| error.to_string())?;
    Ok(relative)
}

#[cfg(windows)]
fn concat_source(path: &Path, _folder: &Path, _index: usize) -> Result<String, String> {
    let path = path.to_str().ok_or("動画の場所を読み取れません。")?;
    if path.contains(['\r', '\n', '\0']) {
        return Err("結合に使えない文字が動画の場所に含まれています。".into());
    }
    // file: keeps the absolute Windows path independent of the manifest directory.
    Ok(format!("'file:{}'", path.replace('\'', "'\\''")))
}

#[cfg(test)]
fn copy(
    plan: &Plan,
    folder: &Path,
    operation: Option<&Operation>,
    progress: impl FnMut(Progress),
) -> Result<Rendered, RenderError> {
    copy_with_packets(
        plan,
        folder,
        operation,
        progress,
        &mut SourcePackets::default(),
    )
}

pub(crate) fn copy_with_packets(
    plan: &Plan,
    folder: &Path,
    operation: Option<&Operation>,
    mut progress: impl FnMut(Progress),
    packets_for_retry: &mut SourcePackets,
) -> Result<Rendered, RenderError> {
    check_cancelled(operation)?;
    if let Some(edit) = plan
        .adopted_edits()
        .find(|edit| edit.clip.probe.has_spatial_boxes)
    {
        return Err(RenderError::Invalid(format!(
            "{} のコンテナ固有の360度・立体映像情報を検証できません。",
            edit.clip.name
        )));
    }
    let mut entries = Vec::new();
    let mut list = String::from("ffconcat version 1.0\n");
    let mut expected = [Vec::new(), Vec::new()];
    let part_count: usize = plan.adopted_edits().map(|edit| edit.kept.len()).sum();
    let mut drop_audio = Vec::new();
    let mut all_audio = 0;
    let mut start_offset = 0.0_f64;
    let mut cursor = 0.0;
    let first = &plan
        .adopted_edits()
        .next()
        .ok_or("採用する区間がありません。")?
        .clip;
    let count = plan.adopted_edits().count();
    for (index, edit) in plan.adopted_edits().enumerate() {
        let clip = &edit.clip;
        let detail = clip_detail(index, count, clip);
        let streams = packets_for_retry.for_copy(
            edit,
            operation,
            timed_progress(
                &mut progress,
                "コピー元の映像と音声を読み取り中",
                &detail,
                clip.video_start(),
                clip.duration,
            ),
        )?;
        for &span in &edit.kept {
            check_cancelled(operation)?;
            let index = entries.len();
            progress(Progress::Counted {
                label: "無劣化コピーできる区間を確認中",
                detail: detail.clone(),
                completed: index,
                total: part_count,
                unit: "区間",
            });
            let source = concat_source(&clip.path, folder, index)?;
            list.push_str(&format!("file {source}\nduration {:.6}\n", span.length()));
            let abs_start = clip.video_start() + span.start;
            let abs_end = clip.video_start() + span.end;
            // ffconcat in/outpoints are in the source's original timestamp domain.
            if !whole(edit, span) {
                if span.start > 0.0 {
                    list.push_str(&format!("inpoint {abs_start:.6}\n"));
                }
                if span.end < clip.duration {
                    list.push_str(&format!("outpoint {abs_end:.6}\n"));
                }
            }
            for (track, source) in streams.iter().enumerate() {
                if track == 1 && clip.audio().is_none() {
                    continue;
                }
                let mut selected = source
                    .iter()
                    .filter(|packet| packet.pts >= abs_start - TICK && packet.pts < abs_end - TICK)
                    .peekable();
                let first_packet = selected.peek().copied().ok_or_else(|| {
                    RenderError::Invalid("採用区間にパケットがありません。".into())
                })?;
                let last_end = selected
                    .clone()
                    .map(|packet| packet.pts + packet.length)
                    .fold(0.0_f64, f64::max);
                if (first_packet.pts - abs_start).abs() > TICK
                    || (last_end - abs_end).abs() > TICK
                    || (track == 0 && !first_packet.key)
                {
                    return Err(RenderError::Invalid(format!(
                        "{} の境界を映像のキーフレームと音声パケットの両方に合わせてコピーできません。",
                        clip.name
                    )));
                }
                if track == 1
                    && !matches!(
                        retained_audio::clock(
                            clip.audio().unwrap(),
                            source,
                            Span {
                                start: abs_start,
                                end: abs_end
                            }
                        ),
                        Ok(None)
                    )
                {
                    return Err(RenderError::Invalid(format!(
                        "{} の採用区間で音声の連続性を確認できません。",
                        clip.name
                    )));
                }
                if track == 1
                    && index + 1 < part_count
                    && retained_audio::partial_aac_frame(
                        clip.audio().unwrap(),
                        span.length(),
                        selected.clone(),
                    )
                {
                    return Err(RenderError::Invalid(format!(
                        "{} の末尾をそのままつなぐと、AAC の余分なサンプルで後続の音声が遅れます。",
                        clip.name
                    )));
                }
                if track == 1 && span.start == 0.0 {
                    for packet in source
                        .iter()
                        .take_while(|packet| packet.pts < abs_start - TICK)
                    {
                        if !packet.discard || (packet.pts + packet.length - abs_start).abs() > TICK
                        {
                            return Err(RenderError::Invalid(format!(
                                "{} の先行音声を安全にコピーできません。",
                                clip.name
                            )));
                        }
                        if index == 0 {
                            start_offset = start_offset.min(packet.pts - abs_start);
                            expected[track].push(packet.shifted(cursor - abs_start));
                        } else {
                            drop_audio.push(all_audio);
                        }
                        all_audio += 1;
                    }
                }
                if track == 1 {
                    all_audio += selected.clone().count();
                }
                expected[track].extend(selected.map(|packet| packet.shifted(cursor - abs_start)));
            }
            entries.push(TimelineEntry {
                source: &clip.relative_path,
                source_range: span,
                output_range: Span {
                    start: cursor,
                    end: cursor + span.length(),
                },
                audio: if clip.audio().is_some() {
                    "source"
                } else {
                    "none"
                },
            });
            cursor += span.length();
        }
    }
    let record = plan.record("streamCopy", &entries, &[])?;
    let bindings = folder.join("sources.ffconcat");
    fs::write(&bindings, list).map_err(|error| error.to_string())?;
    let mut command = output_command()?;
    let direct = entries.len() == 1
        && whole(
            plan.adopted_edits().next().unwrap(),
            entries[0].source_range,
        );
    if direct {
        media::input_options(&mut command)
            .arg("-i")
            .arg(&first.path);
    } else {
        concat_input(&mut command, &bindings, !cfg!(windows));
    }
    let path = finish(
        command,
        Mux {
            folder,
            audio_tracks: usize::from(first.audio().is_some()),
            clips: count,
            record: &record,
            method: if direct { "direct_copy" } else { "concat_copy" },
            audio_method: if first.audio().is_some() {
                "copy"
            } else {
                "none"
            },
        },
        plan.duration,
        operation,
        &mut progress,
        |command| {
            if !direct && start_offset < 0.0 {
                command.args(["-output_ts_offset", &format!("{start_offset:.6}")]);
            }
            if !direct && !drop_audio.is_empty() {
                let expression = drop_audio
                    .iter()
                    .map(|index| format!("eq(n\\,{index})"))
                    .collect::<Vec<_>>()
                    .join("+");
                command.args(["-bsf:a", &format!("noise=drop={expression}")]);
            }
            command.args(["-c", "copy"]);
            if let Some(tag @ ("hvc1" | "dvh1" | "dvhe" | "dva1" | "dvav")) =
                first.video()["codec_tag_string"].as_str()
            {
                command.args(["-tag:v", tag]);
            }
        },
    )?;
    let verify = Timer::new("final_verify", "stream_copy");
    let actual = packets(
        &path,
        None,
        true,
        operation,
        timed_progress(
            &mut progress,
            "出力を検証中",
            "コピーした映像と音声の照合",
            0.,
            cursor,
        ),
    )?;
    for (expected, actual) in expected.iter().zip(&actual) {
        check_cancelled(operation)?;
        if expected.len() != actual.len()
            || expected.iter().zip(actual).any(|(left, right)| {
                !left.hash.starts_with("SHA256:")
                    || left.hash != right.hash
                    || left.discard != right.discard
                    || left.skip_samples != right.skip_samples
                    || (left.pts - right.pts).abs() > TICK
                    || (left.length - right.length).abs() > TICK
            })
        {
            return Err(RenderError::Invalid(
                "コピーしたパケットの内容、時刻、または音声の同期が元の採用区間と一致しません。"
                    .into(),
            ));
        }
    }
    let output = verify_output(
        &path,
        cursor,
        usize::from(first.audio().is_some()),
        TICK,
        &record,
        operation,
        &mut progress,
    )?;
    let protected = output.protected_features(&output.streams[0]);
    let dolby_tag_verified = !matches!(
        first.video()["codec_tag_string"].as_str(),
        Some("dvh1" | "dvhe" | "dva1" | "dvav")
    ) || first.video()["codec_tag_string"]
        == output.streams[0]["codec_tag_string"];
    if !dolby_tag_verified
        || plan
            .adopted_edits()
            .any(|edit| edit.clip.protected_features() != protected)
        || !equal_stream(first.video(), &output.streams[0], VIDEO_FIELDS)
        || first
            .audio()
            .is_some_and(|audio| !equal_stream(audio, &output.streams[1], AUDIO_FIELDS))
    {
        return Err(RenderError::Invalid(
            "コピー後に色・向き・追加情報を含むトラック設定の一致を確認できません。".into(),
        ));
    }
    verify.finish();
    Ok(Rendered { path, record })
}

pub(crate) fn encode(
    plan: &Plan,
    folder: &Path,
    settings: &Encode,
    video: &Video,
    operation: Option<&Operation>,
    mut progress: impl FnMut(Progress),
) -> Result<Rendered, RenderError> {
    check_cancelled(operation)?;
    if let Some(error) = settings.recovered.values().find_map(|s| s.as_ref().err()) {
        return Err(RenderError::Stop(error.clone()));
    }
    let timeline = settings.encode_timeline(plan)?;
    let mut list = String::from("ffconcat version 1.0\n");
    let mut index = 0;
    let mut configuration = None;
    let mut total_frames = 0_u64;
    let duration = timeline
        .last()
        .ok_or("採用する区間がありません。")?
        .0
        .output_range
        .end;
    for edit in plan.adopted_edits() {
        // Remember a failed backend for the rest of this source only.
        let mut source_decoder = None;
        for _ in &edit.kept {
            check_cancelled(operation)?;
            let (entry, frames) = &timeline[index];
            let mut report = |processed| {
                progress(Progress::Encode {
                    processed,
                    duration,
                    detail: format!(
                        "{} / {} 区間目：{}",
                        index + 1,
                        timeline.len(),
                        edit.clip.name
                    ),
                });
            };
            report((index > 0).then_some(entry.output_range.start));
            total_frames += frames;
            let preferred = settings.decoder_for(edit, entry.source_range, video);
            let mut cpu = decoder::CPU;
            let decoder = if preferred.hardware() {
                source_decoder.get_or_insert(preferred)
            } else {
                &mut cpu
            };
            let (name, output) = decoder::render(folder, index, decoder, |path, decoder| {
                check_cancelled(operation)?;
                encode_part(
                    edit,
                    &timeline[index],
                    (path, decoder),
                    settings,
                    video,
                    operation,
                    |elapsed| {
                        report(Some(
                            (entry.output_range.start + elapsed).min(entry.output_range.end),
                        ));
                    },
                )
            })?;
            if matches!(video, Video::Gpu(_)) {
                verify_gpu_video(&output, settings, *frames, &mut configuration)?;
            }
            report(Some(entry.output_range.end));
            list.push_str(&format!(
                "file {name}\nduration {:.6}\n",
                entry.output_range.length()
            ));
            index += 1;
        }
    }
    let entries = timeline
        .into_iter()
        .map(|(entry, _)| entry)
        .collect::<Vec<_>>();
    let record = plan.record(
        "reencode",
        &entries,
        &video.settings(&settings.approval.changes),
    )?;
    let bindings = folder.join("encoded.ffconcat");
    fs::write(&bindings, list).map_err(|error| error.to_string())?;
    let mut command = output_command()?;
    concat_input(&mut command, &bindings, true);
    let path = finish(
        command,
        Mux {
            folder,
            audio_tracks: usize::from(settings.audio),
            clips: plan.adopted_edits().count(),
            record: &record,
            method: "concat_encoded",
            audio_method: if settings.audio { "aac" } else { "none" },
        },
        duration,
        operation,
        &mut progress,
        |command| {
            command.args(["-c:v", "copy"]);
            if settings.audio {
                command.args(["-c:a", "aac", "-b:a", "192k"]);
            }
        },
    )?;
    let verify = Timer::new("final_verify", "full");
    let output = verify_output(
        &path,
        duration,
        usize::from(settings.audio),
        0.023,
        &record,
        operation,
        &mut progress,
    )?;
    if matches!(video, Video::Gpu(_)) {
        verify_gpu_video(&output, settings, total_frames, &mut configuration)?;
    } else {
        verify_picture(&output.streams[0], settings)?;
    }
    let expected = entries
        .iter()
        .map(|entry| entry.output_range.end)
        .collect::<Vec<_>>();
    verify_join_clock(
        &path,
        &expected,
        settings.audio,
        settings.fps,
        operation,
        &mut progress,
    )?;
    verify.finish();
    Ok(Rendered { path, record })
}

fn verify_picture(stream: &Value, settings: &Encode) -> Result<(), RenderError> {
    if stream["width"] != settings.width
        || stream["height"] != settings.height
        || stream["color_space"] != "bt709"
        || stream["color_transfer"] != "bt709"
        || stream["color_primaries"] != "bt709"
        || stream["color_range"] != "tv"
        || rotation(stream).map_err(RenderError::Invalid)? != 0
    {
        return Err(RenderError::Invalid(
            "承認された映像設定と書き出し結果が一致しません。".into(),
        ));
    }
    Ok(())
}

fn verify_gpu_video(
    output: &media::Probe,
    settings: &Encode,
    frames: u64,
    configuration: &mut Option<Value>,
) -> Result<(), RenderError> {
    let invalid =
        || RenderError::Invalid("GPU の映像形式・色・向きまたは結合設定を確認できません。".into());
    let stream = output.streams.first().ok_or_else(invalid)?;
    verify_picture(stream, settings)?;
    let fps = stream["avg_frame_rate"]
        .as_str()
        .and_then(|value| ratio(value, '/'));
    if stream["codec_name"] != "h264"
        || stream["pix_fmt"] != "yuv420p"
        || stream["field_order"] != "progressive"
        || stream["sample_aspect_ratio"] != "1:1"
        || number(stream, "nb_frames") != Some(frames as f64)
        || fps.is_none_or(|(num, den)| {
            u64::from(num) * u64::from(settings.fps.1) != u64::from(den) * u64::from(settings.fps.0)
        })
        || !output.protected_features(stream).is_empty()
        || !stream["extradata_hash"].is_string()
        || configuration
            .as_ref()
            .is_some_and(|first| !equal_stream(first, stream, VIDEO_FIELDS))
    {
        return Err(invalid());
    }
    configuration.get_or_insert_with(|| stream.clone());
    Ok(())
}

fn round_to_samples(seconds: f64) -> u64 {
    (seconds * f64::from(SAMPLE_RATE)).round() as u64
}

fn encode_part(
    edit: &Edit,
    section: &(TimelineEntry<'_>, u64),
    (path, decoder): (&Path, Decoder),
    settings: &Encode,
    encoding: &Video,
    operation: Option<&Operation>,
    progress: impl FnMut(f64),
) -> Result<media::Probe, RenderError> {
    let clip = &edit.clip;
    let (entry, frames) = section;
    let span = entry.source_range;
    let samples =
        round_to_samples(entry.output_range.end) - round_to_samples(entry.output_range.start);
    let (w, h) = display_size(clip)?;
    let factor =
        (f64::from(settings.width) / f64::from(w)).min(f64::from(settings.height) / f64::from(h));
    let fit = |value, limit| ((f64::from(value) * factor / 2.0).round() as u32 * 2).clamp(2, limit);
    let w = fit(w, settings.width);
    let h = fit(h, settings.height);
    let abs_start = clip.video_start() + span.start;
    let abs_end = clip.video_start() + span.end;
    let fps = format!("{}/{}", settings.fps.0, settings.fps.1);
    let color = color_options(clip)?.filters(w, h);
    let suffix = settings
        .recovered
        .get(&clip.id)
        .and_then(|s| s.as_ref().ok());
    let input = if edit.video_damage.is_empty() {
        0
    } else {
        1 + usize::from(suffix.is_some())
    };
    let split = if decoder.hardware() {
        "split[check][normal];[normal]"
    } else {
        ""
    };
    let video = format!(
        "[{input}:{}]{}trim=start={abs_start:.6}:end={abs_end:.6},{split}setpts=PTS-({abs_start:.6})/TB,{color},fps={fps}:start_time=0:round=near,tpad=stop=1:stop_mode=clone,trim=end_frame={frames},pad={}:{}:(ow-iw)/2:(oh-ih)/2{}[v]",
        clip.video_index(),
        decoder.download(clip),
        settings.width,
        settings.height,
        encoding.upload(),
    );
    let mut filter = video;
    if settings.audio {
        if let Some(suffix) = suffix {
            let layout = clip.audio().unwrap()["channel_layout"].as_str().unwrap();
            let audio = suffix.filter(span, clip.audio_index().unwrap(), layout, 0.0);
            filter.push_str(&format!(";{audio},aformat=channel_layouts=stereo,apad=whole_len={samples},atrim=end_sample={samples}[a]"));
        } else if let Some(index) = clip.audio_index() {
            filter.push_str(&format!(
                ";[0:{index}]atrim=start={abs_start:.6}:end={abs_end:.6},asetpts=PTS-({abs_start:.6})/TB,aresample={SAMPLE_RATE}:async=1:first_pts=0,aformat=channel_layouts=stereo,apad=whole_len={samples},atrim=end_sample={samples}[a]"
            ));
        } else {
            filter.push_str(&format!(
                ";anullsrc=r={SAMPLE_RATE}:cl=stereo,atrim=end_sample={samples}[a]"
            ));
        }
    }
    let mut command = output_command()?;
    encoding.device(&mut command);
    command.args(["-copyts"]);
    if span.start >= 3.0 && abs_start >= 3.0 {
        command.args([
            "-seek_timestamp",
            "1",
            "-ss",
            &format!("{:.6}", abs_start - 2.0),
        ]);
    }
    media::input_options(command.args(decoder.options))
        .arg("-i")
        .arg(&clip.path);
    if let Some(suffix) = suffix {
        suffix.input(&mut command);
    }
    let _bounded;
    if input > 0 {
        _bounded =
            damaged_video::bounded_input(&mut command, edit, span, 0., path.parent().unwrap())?;
    }
    command.args(["-filter_complex", &filter, "-map", "[v]"]);
    if settings.audio {
        command.args(["-map", "[a]", "-c:a", "pcm_s16le"]);
    }
    encoding.configure(&mut command, None);
    command
        .args([
            "-video_track_timescale",
            &settings.fps.0.to_string(),
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-f",
            "mov",
        ])
        .arg(path);
    let timer = Timer::new("full_encode", encoding.encoder_name())
        .decoder(decoder.name)
        .audio(if settings.audio { "pcm" } else { "none" });
    if decoder.hardware() {
        decoder::run(
            &mut command,
            path,
            edit,
            span,
            encoding,
            operation,
            progress,
        )?;
    } else {
        run_with_progress(&mut command, operation, Some(encoding), progress)?;
    }
    timer.finish();
    let output = probe_output(path, operation)?;
    let actual = output
        .streams
        .first()
        .and_then(|stream| number(stream, "nb_frames"));
    if actual != Some(*frames as f64) {
        return Err(RenderError::Invalid(format!(
            "{} の採用区間を指定の長さで処理できません。",
            clip.name
        )));
    }
    Ok(output)
}

fn output_command() -> Result<Command, String> {
    let mut command = media::ffmpeg()?;
    command.args(["-v", "error", "-xerror", "-nostdin", "-n"]);
    Ok(command)
}

fn run_with_progress(
    command: &mut Command,
    operation: Option<&Operation>,
    video: Option<&Video>,
    progress: impl FnMut(f64),
) -> Result<(), RenderError> {
    media::read_process(
        command.args(["-progress", "pipe:1", "-nostats", "-stats_period", "0.25"]),
        operation,
        None,
        |stdout| read_progress(stdout, progress),
        |tool, stderr| RenderError::process(tool, stderr, video),
    )
}

fn read_progress(reader: impl BufRead, mut progress: impl FnMut(f64)) -> io::Result<()> {
    let mut latest = None;
    for line in reader.lines() {
        if let Some(seconds) = elapsed_seconds(&line?, &mut latest) {
            progress(seconds);
        }
    }
    Ok(())
}

fn elapsed_seconds(line: &str, latest: &mut Option<i64>) -> Option<f64> {
    let time = line.strip_prefix("out_time_us=")?.parse::<i64>().ok()?;
    if time < 0 || latest.is_some_and(|earlier| time <= earlier) {
        return None;
    }
    *latest = Some(time);
    Some(time as f64 / 1_000_000.0)
}

fn concat_input(command: &mut Command, list: &Path, safe: bool) {
    // Resolve generated relative paths without interpreting the staging directory as a URL.
    command
        .current_dir(list.parent().expect("concat list has a directory"))
        .args([
            "-protocol_whitelist",
            "file",
            "-f",
            "concat",
            "-safe",
            if safe { "1" } else { "0" },
            "-auto_convert",
            "0",
            "-i",
        ])
        .arg(list.file_name().expect("concat list has a filename"));
}

struct Mux<'a> {
    clips: usize,
    folder: &'a Path,
    audio_tracks: usize,
    record: &'a str,
    method: &'static str,
    audio_method: &'static str,
}

fn finish(
    mut command: Command,
    mux: Mux<'_>,
    duration: f64,
    operation: Option<&Operation>,
    progress: &mut impl FnMut(Progress),
    configure: impl FnOnce(&mut Command),
) -> Result<PathBuf, RenderError> {
    check_cancelled(operation)?;
    let Mux {
        clips,
        folder,
        audio_tracks,
        record,
        method,
        audio_method,
    } = mux;
    let record_path = folder.join("edit.ffmetadata");
    let record = record
        .replace('\\', "\\\\")
        .replace('=', "\\=")
        .replace(';', "\\;")
        .replace('#', "\\#");
    fs::write(&record_path, format!(";FFMETADATA1\ncomment={record}\n"))
        .map_err(|error| error.to_string())?;
    command.args(["-f", "ffmetadata", "-i"]).arg(record_path);
    command.args(["-map", "0:v:0"]);
    for index in 0..audio_tracks {
        command.args(["-map", &format!("0:a:{index}")]);
    }
    configure(&mut command);
    let path = folder.join("verified.mp4");
    command
        .args([
            "-map_metadata",
            "1",
            "-map_chapters",
            "-1",
            "-avoid_negative_ts",
            "disabled",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(&path);
    let mut report = |processed| {
        progress(Progress::Concat {
            processed,
            duration,
            detail: format!("対象動画 {clips}本"),
        })
    };
    report(None);
    let timer = Timer::new("mux", method).audio(audio_method);
    run_with_progress(&mut command, operation, None, |elapsed| {
        report(Some(elapsed.min(duration)));
    })?;
    timer.finish();
    Ok(path)
}

#[derive(Clone)]
struct Packet {
    pts: f64,
    length: f64,
    hash: String,
    location: Option<(u64, usize)>,
    key: bool,
    discard: bool,
    skip_samples: u32,
}

impl Packet {
    fn shifted(&self, offset: f64) -> Self {
        Self {
            pts: self.pts + offset,
            ..self.clone()
        }
    }
}

fn packets(
    path: &Path,
    clip: Option<&Clip>,
    hash: bool,
    operation: Option<&Operation>,
    on_time: impl FnMut(f64),
) -> Result<[Vec<Packet>; 2], RenderError> {
    let indexes = [
        Some(clip.map_or(0, Clip::video_index)),
        clip.map_or(Some(1), Clip::audio_index),
    ];
    let mut tracks =
        packet_tracks_with_progress(path, &indexes, hash, operation, on_time)?.into_iter();
    Ok([tracks.next().unwrap(), tracks.next().unwrap()])
}

#[cfg(test)]
fn packet_tracks(
    path: &Path,
    indexes: &[Option<usize>],
    hash: bool,
    operation: Option<&Operation>,
) -> Result<Vec<Vec<Packet>>, RenderError> {
    packet_tracks_with_progress(path, indexes, hash, operation, |_| {})
}

fn packet_tracks_with_progress(
    path: &Path,
    indexes: &[Option<usize>],
    hash: bool,
    operation: Option<&Operation>,
    on_time: impl FnMut(f64),
) -> Result<Vec<Vec<Packet>>, RenderError> {
    check_cancelled(operation)?;
    let mut command = packet_command(path, indexes, hash)?;
    let timer = Timer::new("packet_scan", if hash { "sha256" } else { "plain" });
    let scan = scan_packets(&mut command, indexes, operation, on_time)?;
    timer.finish();
    Ok(scan.tracks)
}

fn packet_command(path: &Path, indexes: &[Option<usize>], hash: bool) -> Result<Command, String> {
    let mut command = media::ffprobe()?;
    media::input_options(command.args(["-v", "error"]));
    command.args([
        "-show_packets",
        "-show_entries",
        "program_version=version:packet=stream_index,pts_time,dts_time,duration_time,flags,pos,size,data_hash:stream=index,codec_name,sample_rate,start_time,duration,nb_read_packets",
    ]);
    if let [Some(index)] = indexes {
        command.args(["-select_streams", &index.to_string()]);
    }
    if hash {
        command.args(["-show_data_hash", "sha256"]);
    }
    command.args(["-of", "compact=p=1:nk=0", "-i"]).arg(path);
    Ok(command)
}

struct PacketScan {
    tracks: Vec<Vec<Packet>>,
    invalid: bool,
    // Only complete SHA256 scans can be transferred to another stage.
    verified_version: Option<String>,
}

fn scan_packets(
    command: &mut Command,
    indexes: &[Option<usize>],
    operation: Option<&Operation>,
    on_time: impl FnMut(f64),
) -> Result<PacketScan, RenderError> {
    let (mut scan, diagnostics) = media::read_with_diagnostics(
        command,
        operation,
        None,
        |stdout| parse_packets(stdout, indexes, on_time),
        |tool, stderr| RenderError::process(tool, stderr, None),
    )?;
    if scan.invalid {
        return Err(RenderError::Invalid(
            "映像または音声に不連続な時刻のパケットがあります。".into(),
        ));
    }
    if !diagnostics.is_empty() {
        scan.verified_version = None;
    }
    Ok(scan)
}

fn aac_timing(stream: &str) -> Option<(usize, u32, f64)> {
    let field = |key| stream.split('|').find_map(|part| part.strip_prefix(key));
    if field("codec_name=")? != "aac" {
        return None;
    }
    let index = field("index=")?.parse().ok()?;
    let rate = field("sample_rate=")?.parse().ok()?;
    let start = field("start_time=")?.parse::<f64>().ok()?;
    let duration = field("duration=")?.parse::<f64>().ok()?;
    (rate > 0 && duration > 0.0).then_some((index, rate, start + duration))
}

fn parse_packets(
    reader: impl BufRead,
    indexes: &[Option<usize>],
    mut on_time: impl FnMut(f64),
) -> io::Result<PacketScan> {
    let track_for = |index| {
        indexes
            .iter()
            .position(|&candidate| candidate == Some(index))
    };
    let mut streams = vec![Vec::<Packet>::new(); indexes.len()];
    let mut last_dts = vec![None; indexes.len()];
    let mut last_padding = vec![0_u32; indexes.len()];
    let mut invalid = false;
    let mut version = None;
    let mut complete = true;
    let mut counts = vec![None; indexes.len()];
    for line in reader.lines() {
        let line = line?;
        if let Some(value) = line.strip_prefix("program_version|version=") {
            complete &= version.is_none() && !value.is_empty();
            version = Some(value.to_owned());
            continue;
        }
        // ffprobe prints stream summaries after the packets. FFmpeg 9.1 can
        // include AAC padding in the last duration, while 8.1 already trims it.
        if let Some(stream) = line.strip_prefix("stream|") {
            let field = |key| stream.split('|').find_map(|part| part.strip_prefix(key));
            if let Some(track) = field("index=")
                .and_then(|s| s.parse().ok())
                .and_then(track_for)
            {
                let count = field("nb_read_packets=").and_then(|s| s.parse::<usize>().ok());
                let time = |key| field(key).and_then(|s| s.parse::<f64>().ok());
                complete &= counts[track].is_none()
                    && count == Some(streams[track].len())
                    && time("start_time=")
                        .zip(time("duration="))
                        .is_some_and(|(start, length)| length > 0. && (start + length).is_finite())
                    && field("codec_name=").is_some_and(|codec| !codec.is_empty())
                    && (field("codec_name=") != Some("aac") || aac_timing(stream).is_some());
                counts[track] = count;
            } else {
                complete = false;
            }
            if let Some((index, rate, end)) = aac_timing(stream)
                && let Some(track) = track_for(index)
                && last_padding[track] > 0
                && let Some(last) = streams[track].last_mut()
                && !last.discard
                && end > last.pts
            {
                let excess = (last.pts + last.length - end) * f64::from(rate);
                if excess.round() == f64::from(last_padding[track]) {
                    last.length = end - last.pts;
                }
            }
            continue;
        }
        let mut index = None;
        let (mut pts, mut dts, mut length) = (None, None, None);
        let (mut hash, mut flags, mut skip_samples) = ("", "", 0);
        let mut discard_padding = 0;
        let (mut pos, mut size) = (None, None);
        for (name, value) in line.split('|').filter_map(|field| field.split_once('=')) {
            match name {
                "stream_index" => index = value.parse::<usize>().ok(),
                "pts_time" => pts = value.parse::<f64>().ok(),
                "dts_time" => dts = value.parse::<f64>().ok(),
                "duration_time" => length = value.parse::<f64>().ok(),
                "pos" => pos = value.parse().ok(),
                "size" => size = value.parse().ok(),
                "data_hash" => hash = value,
                "flags" => flags = value,
                "side_datum/skip_samples:skip_samples" | "skip_samples" => {
                    skip_samples = value.parse().unwrap_or_else(|_| {
                        complete = false;
                        0
                    })
                }
                "side_datum/skip_samples:discard_padding" | "discard_padding" => {
                    discard_padding = value.parse().unwrap_or_else(|_| {
                        complete = false;
                        0
                    })
                }
                _ => {}
            }
        }
        let Some(track) = index.and_then(track_for) else {
            complete = false;
            continue;
        };
        complete &= line.starts_with("packet|")
            && counts[track].is_none()
            && !flags.is_empty()
            && !flags.contains('C')
            && pos.is_some()
            && size.is_some_and(|n| n > 0)
            && hash
                .strip_prefix("SHA256:")
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()));
        // Only the first selected stream supplies the clock. A missing
        // DTS may invalidate the copy without preventing measurement.
        if track == 0
            && !flags.contains('D')
            && let Some(time) = pts.filter(|v| v.is_finite())
        {
            on_time(time);
        }
        let (Some(pts), Some(dts), Some(length)) = (pts, dts, length) else {
            invalid = true;
            continue;
        };
        if !pts.is_finite()
            || !dts.is_finite()
            || !length.is_finite()
            || length <= 0.0
            || last_dts[track].is_some_and(|last| dts <= last)
        {
            invalid = true;
        }
        last_dts[track] = Some(dts);
        last_padding[track] = discard_padding;
        streams[track].push(Packet {
            pts,
            length,
            hash: hash.to_string(),
            location: pos.zip(size),
            key: flags.contains('K'),
            discard: flags.contains('D'),
            skip_samples,
        });
    }
    complete &= !invalid && counts.iter().all(|count| matches!(count, Some(1..)));
    Ok(PacketScan {
        tracks: streams,
        invalid,
        verified_version: version.filter(|_| complete),
    })
}

// A missing executable or failed spawn must stop the export. Only a tool that
// actually ran can report an output mismatch that a new encode might repair.
fn read_verification<T>(
    command: &mut Command,
    operation: Option<&Operation>,
    read: impl FnOnce(io::BufReader<std::process::ChildStdout>) -> io::Result<T>,
) -> Result<T, RenderError> {
    media::read_process(command, operation, None, read, |tool, stderr| {
        RenderError::verification(media::command_error(tool, stderr))
    })
}

fn probe_output(path: &Path, operation: Option<&Operation>) -> Result<media::Probe, RenderError> {
    check_cancelled(operation)?;
    let output = read_verification(
        &mut media::probe_command(path)?,
        operation,
        media::read_bytes,
    )?;
    let probe = media::parse_probe(path, &output).map_err(RenderError::verification)?;
    check_cancelled(operation)?;
    Ok(probe)
}

fn verify_output(
    path: &Path,
    duration: f64,
    audio_tracks: usize,
    tolerance: f64,
    record: &str,
    operation: Option<&Operation>,
    progress: &mut dyn FnMut(Progress),
) -> Result<media::Probe, RenderError> {
    progress(Progress::Verify);
    let output = probe_output(path, operation)?;
    if output.streams.len() != 1 + audio_tracks
        || number(&output.format, "duration")
            .is_none_or(|actual| (actual - duration).abs() > tolerance)
        || output.streams.iter().any(|stream| {
            number(stream, "start_time").is_none_or(|start| start.abs() > tolerance)
                || number(stream, "duration")
                    .is_none_or(|actual| (actual - duration).abs() > tolerance)
        })
        || edit_record(&output.format) != serde_json::from_str::<Value>(record).ok()
    {
        return Err(RenderError::Invalid(
            "書き出しの長さ・音声同期・編集記録を確認できません。".into(),
        ));
    }
    let mut decode = media::ffmpeg()?;
    let video = &output.streams[0];
    let check_frames =
        video["has_b_frames"] == 0 && matches!(video["codec_name"].as_str(), Some("h264" | "hevc"));
    if check_frames {
        decode.args(["-err_detect", "explode", "-ec", "0"]);
    }
    media::input_options(decode.args(["-v", "error", "-xerror", "-nostdin"]));
    decode.arg("-i").arg(path).args([
        "-map",
        "0:v:0",
        "-map",
        "0:a?",
        "-fps_mode:v",
        "passthrough",
        "-progress",
        "pipe:1",
        "-nostats",
        "-f",
        "null",
        "-",
    ]);
    // Some invalid NAL units are silently skipped even under -xerror. Do
    // not publish that copy: retry with source packet/frame diagnostics.
    let timer = Timer::new("final_decode", "ffmpeg").decoder("cpu");
    let frames = read_verification(&mut decode, operation, |reader| {
        let mut frames = None;
        let mut latest = None;
        for line in reader.lines() {
            let line = line?;
            if let Some(seconds) = elapsed_seconds(&line, &mut latest) {
                progress(Progress::Timed {
                    label: "出力を検証中",
                    detail: "デコード検査".into(),
                    processed: Some(seconds.min(duration)),
                    duration,
                });
            }
            if let Some(count) = line.strip_prefix("frame=") {
                frames = count.trim().parse::<u64>().ok();
            }
        }
        Ok(frames)
    })?;
    if check_frames && frames.is_none_or(|n| number(video, "nb_frames") != Some(n as f64)) {
        return Err(RenderError::Invalid(
            "書き出した映像の全フレームを復号できません。".into(),
        ));
    }
    timer.finish();
    Ok(output)
}

fn verify_join_clock(
    path: &Path,
    ends: &[f64],
    audio: bool,
    fps: (u32, u32),
    operation: Option<&Operation>,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), RenderError> {
    let duration = ends.last().copied().unwrap_or_default();
    let mut streams = packets(
        path,
        None,
        false,
        operation,
        timed_progress(
            progress,
            "出力を検証中",
            "結合位置の時刻と音声同期",
            0.,
            duration,
        ),
    )?;
    let frame_time = f64::from(fps.1) / f64::from(fps.0);
    for (index, track) in streams.iter_mut().enumerate().take(1 + usize::from(audio)) {
        check_cancelled(operation)?;
        track.retain(|packet| !packet.discard && packet.pts >= -TICK);
        track.sort_by(|left, right| left.pts.total_cmp(&right.pts));
        if track.is_empty()
            || track[0].pts.abs() > TICK
            || track
                .windows(2)
                .any(|pair| (pair[0].pts + pair[0].length - pair[1].pts).abs() > TICK)
        {
            return Err(RenderError::Invalid(
                "出力の映像または音声の時刻が途中で途切れています。".into(),
            ));
        }
        let tolerance = if index == 0 {
            frame_time
        } else {
            1024.0 / f64::from(SAMPLE_RATE)
        } + TICK;
        for end in ends {
            let nearest = track
                .partition_point(|packet| packet.pts < *end)
                .saturating_sub(1);
            let packet_end = track[nearest].pts + track[nearest].length;
            if (packet_end - end).abs() > tolerance {
                return Err(RenderError::Invalid(
                    "結合境界の映像と音声の時刻が一致しません。".into(),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destination::Destination;
    use crate::operation::CANCELLED;

    #[test]
    fn export_approval_only_signals_an_error_when_it_blocks_the_export() {
        use crate::sound::{Completion, Sound};
        use crate::{Assessment, ExportResult};

        for blocked in [false, true] {
            let approval = Approval {
                kind: "full",
                reason: String::new(),
                changes: vec![],
                excluded_ranges: 0,
                silenced_ranges: 0,
                unverified_audio_sources: if blocked { vec![1] } else { vec![] },
            };
            let plan = Some(Assessment {
                reencode: Some(approval.clone()),
                gpu_unavailable: None,
            });
            let retry = ExportResult::Retry {
                retry: approval,
                gpu_unavailable: Some("CPU fallback".into()),
            };
            let expected = blocked.then_some(Sound::Error);
            assert_eq!(plan.completion_sound(), expected);
            assert_eq!(retry.completion_sound(), expected);
        }
    }

    #[test]
    fn counts_aac_padding_once_per_track_across_ffmpeg_versions() {
        // ffprobe 9.1 reports padding for both full and already shortened AAC packets.
        let probe = b"packet|stream_index=2|pts_time=1.984000|dts_time=1.984000|duration_time=0.021333|side_datum/skip_samples:discard_padding=256\n\
                      packet|stream_index=1|pts_time=1.984000|dts_time=1.984000|duration_time=0.016000|side_datum/skip_samples:discard_padding=256\n\
                      packet|stream_index=3|pts_time=2.927256|dts_time=2.927256|duration_time=0.023220|discard_padding=462\n\
                      stream|index=1|codec_name=aac|sample_rate=48000|start_time=0.000000|duration=2.000000\n\
                      stream|index=2|codec_name=aac|sample_rate=48000|start_time=0.000000|duration=2.000000\n\
                      stream|index=3|codec_name=aac|sample_rate=44100|start_time=1.000000|duration=1.940000\n";
        let PacketScan {
            tracks, invalid, ..
        } = parse_packets(&probe[..], &[Some(3), Some(1), Some(2)], |_| {}).unwrap();
        assert!(!invalid);
        for (track, end) in tracks.iter().zip([2.94, 2.0, 2.0]) {
            assert!((track[0].pts + track[0].length - end).abs() < 0.000_001);
        }
    }

    #[test]
    fn preserves_audio_overruns_without_matching_final_aac_padding() {
        for (codec, padding) in [
            ("aac", ""),
            ("aac", "|discard_padding=128"),
            ("alac", "|discard_padding=256"),
        ] {
            let probe = format!(
                "packet|stream_index=1|pts_time=1.962667|dts_time=1.962667|duration_time=0.021333|discard_padding=256\n\
                 packet|stream_index=1|pts_time=1.984000|dts_time=1.984000|duration_time=0.021333{padding}\n\
                 stream|index=1|codec_name={codec}|sample_rate=48000|start_time=0.000000|duration=2.000000\n"
            );
            let PacketScan {
                tracks, invalid, ..
            } = parse_packets(probe.as_bytes(), &[Some(1)], |_| {}).unwrap();
            assert!(!invalid);
            assert_eq!(tracks[0][0].length, 0.021333);
            assert_eq!(tracks[0][1].length, 0.021333);
        }
    }

    #[test]
    fn measures_only_the_selected_track_relative_to_its_start() {
        let probe = b"packet|stream_index=1|pts_time=80|dts_time=80|duration_time=1\n\
                      packet|stream_index=2|pts_time=8|dts_time=8|duration_time=1\n\
                      packet|stream_index=2|pts_time=12|dts_time=12|duration_time=1\n";
        let mut events = Vec::new();
        parse_packets(
            &probe[..],
            &[Some(2), Some(1)],
            timed_progress(
                &mut |event| events.push(event),
                "映像を検査中",
                "映像.mp4",
                10.,
                100.,
            ),
        )
        .unwrap();
        assert!(matches!(
            events.first(),
            Some(Progress::Timed {
                processed: None,
                ..
            })
        ));
        assert!(matches!(
            events.last(),
            Some(Progress::Timed {
                processed: Some(2.),
                duration: 100.,
                ..
            })
        ));
    }

    #[test]
    fn missing_dts_rejects_copy_but_does_not_hide_later_packet_times() {
        let probe = b"packet|stream_index=0|pts_time=0|dts_time=N/A|duration_time=1\n\
                      packet|stream_index=0|pts_time=1|dts_time=1|duration_time=1\n";
        let mut times = Vec::new();
        let PacketScan { invalid, .. } =
            parse_packets(&probe[..], &[Some(0)], |pts| times.push(pts)).unwrap();
        assert!(invalid);
        assert_eq!(times.last(), Some(&1.));
    }

    #[test]
    fn reads_increasing_elapsed_microseconds_from_ffmpeg() {
        let reports = b"out_time_us=N/A\nprogress=continue\n\
                        out_time_us=-1000\nprogress=continue\n\
                        out_time_us=250000\nprogress=continue\n\
                        out_time_us=250000\nprogress=continue\n\
                        out_time_us=100000\nprogress=continue\n\
                        out_time_us=1500000\nprogress=end\n";
        let mut elapsed = Vec::new();
        read_progress(&reports[..], |time| elapsed.push(time)).unwrap();
        assert_eq!(elapsed, [0.25, 1.5]);
    }

    pub(super) fn fixture(path: &Path, video_filter: &str, size: &str, date: &str) {
        fixture_with_duration(path, video_filter, size, date, 2.0);
    }

    pub(super) fn fixture_with_duration(
        path: &Path,
        video_filter: &str,
        size: &str,
        date: &str,
        duration: f64,
    ) {
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=size={size}:rate=25:duration={duration}{video_filter}"),
                ])
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency=600:sample_rate=48000:duration={duration}"),
                ])
                .args([
                    "-c:v",
                    "libx264",
                    "-g",
                    "25",
                    "-c:a",
                    "aac",
                    "-metadata",
                    &format!("creation_time={date}"),
                    "-f",
                    "mp4",
                ])
                .arg(path),
        )
        .unwrap();
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn export_plan_requires_an_exclusion_for_a_single_selected_clip() {
        let input = tempfile::tempdir().unwrap();
        let first = input.path().join("first.mp4");
        fixture(&first, "", "160x90", "2025-11-19T12:00:00Z");
        fs::copy(&first, input.path().join("second.mp4")).unwrap();
        let (clips, warnings) = media::discover(input.path()).unwrap();
        let first = &clips[0];
        let single = |exclusions| {
            serde_json::from_value(serde_json::json!([
                { "id": first.id, "exclusions": exclusions },
            ]))
            .unwrap()
        };
        let no_exclusions = || single(serde_json::json!([]));
        assert!(Plan::new(&clips, no_exclusions(), &warnings).is_ok());
        assert_eq!(
            Plan::for_export(&clips, no_exclusions(), &warnings)
                .err()
                .as_deref(),
            Some("動画を1本だけ保存するには、除外区間を設定してください")
        );

        let with_exclusion = |end| {
            single(serde_json::json!([
                { "start": 0.0, "end": end, "kind": "manual" },
            ]))
        };
        assert!(Plan::for_export(&clips, with_exclusion(first.duration / 2.0), &warnings).is_ok());
        assert!(Plan::for_export(&clips, with_exclusion(first.duration), &warnings).is_err());
        assert!(Plan::for_export(&clips, with_exclusion(first.duration + 1.0), &warnings).is_err());

        let untrimmed = serde_json::from_value(serde_json::json!([
            { "id": first.id, "exclusions": [] },
            { "id": clips[1].id, "exclusions": [] },
        ]))
        .unwrap();
        assert!(Plan::for_export(&clips, untrimmed, &warnings).is_ok());
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn publication_lists_only_originals_with_adopted_ranges() {
        use crate::post_export::SavedExport;

        let input = tempfile::tempdir().unwrap();
        let root = input.path().canonicalize().unwrap();
        let first = root.join("1本目's 動画.mp4");
        let subfolder = root.join("subfolder");
        fs::create_dir(&subfolder).unwrap();
        let second = subfolder.join("second.mp4");
        fixture(&first, "", "160x90", "2025-11-19T12:00:00Z");
        // The first file in playback order ends on an AAC boundary (90 frames).
        fixture_with_duration(&second, ",negate", "160x90", "2025-11-20T12:00:00Z", 1.92);
        fs::copy(&first, root.join("fully-excluded.mp4")).unwrap();
        fs::copy(&first, root.join("unselected.mp4")).unwrap();
        let (clips, warnings) = media::discover(&root).unwrap();
        let find = |name| clips.iter().find(|clip| clip.name == name).unwrap();
        let excluded = find("fully-excluded.mp4");
        let edits = serde_json::from_value(serde_json::json!([
            { "id": find("second.mp4").id, "exclusions": [] },
            { "id": excluded.id, "exclusions": [
                { "start": 0.0, "end": excluded.duration, "kind": "manual" }
            ] },
            { "id": find("1本目's 動画.mp4").id, "exclusions": [] },
        ]))
        .unwrap();
        let plan = Plan::new(&clips, edits, &warnings).unwrap();
        let output = tempfile::tempdir().unwrap();
        let output_folder = output.path().join("保存先 #1");
        fs::create_dir(&output_folder).unwrap();
        let output_folder = output_folder.canonicalize().unwrap();
        let stage = tempfile::tempdir_in(&output_folder).unwrap();
        let destination = Destination::confirmed(&output_folder.join("saved.mp4"), None).unwrap();
        destination.verify_overwrite(&clips, &plan, None).unwrap();
        let rendered = copy(&plan, stage.path(), None, |_| {}).unwrap();
        let saved = SavedExport::install(destination, &rendered.path, stage, &plan).unwrap();
        assert_eq!(
            saved.source_names(),
            ["subfolder/second.mp4", "1本目's 動画.mp4"]
        );
        assert_eq!(saved.path, output_folder.join("saved.mp4"));
        let saved_probe = media::probe(&saved.path).unwrap();
        assert!(crate::destination::edit_record(&saved_probe.format).is_some());
        assert!(clips.iter().all(|clip| clip.verify().is_ok()));
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn external_destination_must_be_a_verified_previous_output() {
        let input = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let original = input.path().join("original.mp4");
        fixture(&original, "", "160x90", "2025-11-19T12:00:00Z");
        let external = destination.path().join("external.mp4");
        fs::copy(&original, &external).unwrap();
        let (clips, warnings) = media::discover(input.path()).unwrap();
        let edits = serde_json::from_value(serde_json::json!([
            { "id": clips[0].id, "exclusions": [] },
        ]))
        .unwrap();
        let plan = Plan::new(&clips, edits, &warnings).unwrap();
        let selected =
            Destination::confirmed(&external, Some(Destination::inspect(&external))).unwrap();
        assert!(selected.verify_overwrite(&clips, &plan, None).is_err());

        let selected =
            Destination::confirmed(&original, Some(Destination::inspect(&original))).unwrap();
        assert!(selected.verify_overwrite(&clips, &plan, None).is_err());

        let stage = tempfile::tempdir().unwrap();
        let output = copy(&plan, stage.path(), None, |_| {}).unwrap();
        fs::copy(output.path, &external).unwrap();
        let selected =
            Destination::confirmed(&external, Some(Destination::inspect(&external))).unwrap();
        selected.verify_overwrite(&clips, &plan, None).unwrap();
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn saves_unscanned_aac_sources_in_requested_order() {
        use crate::{ExportMethod, destination::Destination, post_export::SavedExport};

        let directory = tempfile::tempdir().unwrap();
        let child = directory.path().join("子 フォルダ");
        fs::create_dir(&child).unwrap();
        let first = child.join("最初 & #1.mp4");
        fixture(&first, "", "160x90", "2025-11-19T12:00:00Z");
        let second = directory.path().join("後の動画.mp4");
        // The first file in playback order ends on an AAC boundary (90 frames).
        fixture_with_duration(&second, ",negate", "160x90", "2025-11-20T12:00:00Z", 1.92);
        let (clips, warnings) = media::discover(directory.path()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(clips.len(), 2);
        let requests = serde_json::from_value(serde_json::json!([
            { "id": clips[1].id, "exclusions": [] },
            { "id": clips[0].id, "exclusions": [] },
        ]))
        .unwrap();
        let mut plan = Plan::for_export(&clips, requests, &warnings).unwrap();
        assert_eq!(plan.date.as_deref(), Some("2025-11-19"));
        let operation = Operation::default();
        let method = ExportMethod::prepare(&mut plan, &operation, &mut |_| {}).unwrap();
        assert!(matches!(method, ExportMethod::Copy));
        let stage = tempfile::tempdir_in(directory.path()).unwrap();
        let path = directory.path().canonicalize().unwrap().join("merged.mp4");
        let destination = Destination::confirmed(&path, None).unwrap();
        destination
            .verify_overwrite(&clips, &plan, Some(&operation))
            .unwrap();
        let video = method
            .select_video(GpuMode::Enabled, &operation, &mut |_| {})
            .unwrap();
        assert!(matches!(video, Video::Copy));
        let rendered = method
            .render(&plan, stage.path(), &video, &operation, |_| {})
            .unwrap();
        let saved = SavedExport::install(destination, &rendered.path, stage, &plan).unwrap();
        assert_eq!(saved.path, path);
        let output = media::probe(&saved.path).unwrap();
        let record = crate::destination::edit_record(&output.format).unwrap();
        assert_eq!(record["adopted"][0]["source"], "後の動画.mp4");
        // Some volumes normalize Unicode when enumerating the folder name.
        let recorded_first = Path::new(record["adopted"][1]["source"].as_str().unwrap());
        assert!(recorded_first.is_relative());
        assert_eq!(
            directory
                .path()
                .join(recorded_first)
                .canonicalize()
                .unwrap(),
            first.canonicalize().unwrap()
        );
        assert_eq!(record["adopted"][1]["outputRange"]["end"], 3.92);
        assert!(clips.iter().all(|clip| clip.verify().is_ok()));
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn copies_a_cut_on_verified_packet_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.mp4");
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=160x90:rate=25:duration=3",
                    "-c:v",
                    "libx264",
                    "-bf",
                    "0",
                    "-g",
                    "25",
                    "-f",
                    "mp4",
                ])
                .arg(&path),
        )
        .unwrap();
        let (clips, warnings) = media::discover(dir.path()).unwrap();
        let requests = serde_json::from_value(serde_json::json!([
            { "id": clips[0].id, "exclusions": [{ "start": 0.0, "end": 1.0, "kind": "cap" }] },
        ]))
        .unwrap();
        let plan = Plan::new(&clips, requests, &warnings).unwrap();
        let operation = Operation::default();
        let cancelled_stage = tempfile::tempdir().unwrap();
        let cancelled = copy(&plan, cancelled_stage.path(), Some(&operation), |update| {
            if matches!(
                update,
                Progress::Concat {
                    processed: Some(_),
                    ..
                }
            ) {
                operation.cancel();
            }
        });
        assert_eq!(
            cancelled.err().map(RenderError::message).as_deref(),
            Some(CANCELLED)
        );
        cancelled_stage.close().unwrap();

        let stage = tempfile::tempdir().unwrap();
        let mut updates = Vec::new();
        let output = copy(&plan, stage.path(), Some(&Operation::default()), |event| {
            updates.push(event);
        })
        .unwrap();
        assert!(updates.iter().any(|event| matches!(event,
            Progress::Timed { label:"コピー元の映像と音声を読み取り中", processed:Some(time), duration:3., .. }
            if *time > 0. && *time < 3.
        )));
        assert_eq!(
            updates
                .iter()
                .find(|event| matches!(event, Progress::Concat { .. })),
            Some(&Progress::Concat {
                processed: None,
                duration: 2.0,
                detail: "対象動画 1本".into(),
            })
        );
        assert!(updates.iter().any(|update| matches!(
            update,
            Progress::Concat { processed: Some(time), duration: 2.0, .. } if *time > 0.0 && *time <= 2.0
        )));
        assert!(
            !updates
                .iter()
                .any(|update| matches!(update, Progress::Encode { .. }))
        );
        let verify = updates
            .iter()
            .position(|event| *event == Progress::Verify)
            .unwrap();
        assert!(updates[verify..].iter().any(|update| matches!(update,
            Progress::Timed { label: "出力を検証中", processed: Some(time), duration, .. }
            if *time > 0. && *time <= *duration
        )));
        assert!(!updates.contains(&Progress::Save));
        let record: Value = serde_json::from_str(&output.record).unwrap();
        assert_eq!(
            record["adopted"][0]["sourceRange"],
            serde_json::json!({ "start": 1.0, "end": 3.0 })
        );
        assert_eq!(
            record["adopted"][0]["outputRange"],
            serde_json::json!({ "start": 0.0, "end": 2.0 })
        );
    }

    #[test]
    #[ignore = "requires local FFmpeg and its HEVC encoder"]
    fn copies_hdr_and_rotation_together() {
        let dir = tempfile::tempdir().unwrap();
        let encode_dir = tempfile::tempdir().unwrap();
        let base = encode_dir.path().join("base.mp4");
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=64x64:rate=5:duration=1",
                    "-c:v",
                    "libx265",
                    "-pix_fmt",
                    "yuv420p10le",
                    "-tag:v",
                    "hvc1",
                    "-x265-params",
                    "colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc",
                    "-f",
                    "mp4",
                ])
                .arg(&base),
        )
        .unwrap();
        let rotated = dir.path().join("rotated.mp4");
        media::run(
            output_command()
                .unwrap()
                .args(["-display_rotation", "90", "-i"])
                .arg(&base)
                .args(["-c", "copy", "-tag:v", "hvc1", "-f", "mp4"])
                .arg(&rotated),
        )
        .unwrap();
        let (clips, warnings) = media::discover(dir.path()).unwrap();
        let requests = serde_json::from_value(serde_json::json!([
            { "id": clips[0].id, "exclusions": [] },
        ]))
        .unwrap();
        let plan = Plan::new(&clips, requests, &warnings).unwrap();
        assert!(Encode::new(&plan, "変換テスト".into(), None, &mut |_| {}).is_err());
        let stage = tempfile::tempdir().unwrap();
        let result = copy(&plan, stage.path(), None, |_| {}).unwrap();
        let probe = media::probe(&result.path).unwrap();
        let video = &probe.streams[0];
        assert_eq!(video["color_transfer"], "smpte2084");
        assert_eq!(rotation(video).unwrap(), 90);
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn converts_rgb_to_bt709_without_misinterpreting_the_channels() {
        let input = tempfile::tempdir().unwrap();
        let source = input.path().join("red.mp4");
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "color=red:s=160x90:r=25:d=1,format=rgb24",
                    "-c:v",
                    "libx264rgb",
                    "-qp",
                    "0",
                ])
                .arg(&source),
        )
        .unwrap();
        let (clips, warnings) = media::discover(input.path()).unwrap();
        let edits = serde_json::from_value(serde_json::json!([
            { "id": clips[0].id, "exclusions": [] },
        ]))
        .unwrap();
        let plan = Plan::new(&clips, edits, &warnings).unwrap();
        let settings = Encode::new(&plan, "変換テスト".into(), None, &mut |_| {}).unwrap();
        let stage = tempfile::tempdir().unwrap();
        let output = encode(&plan, stage.path(), &settings, &Video::Cpu, None, |_| {}).unwrap();
        let pixels = media::run(output_command().unwrap().arg("-i").arg(output.path).args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-",
        ]))
        .unwrap();
        let y_size = 160 * 90;
        for (actual, expected) in [pixels[0], pixels[y_size], pixels[y_size * 5 / 4]]
            .into_iter()
            .zip([63, 102, 240])
        {
            assert!(actual.abs_diff(expected) <= 3, "{actual} != {expected}");
        }
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn exact_trim_encodes_audio_and_video_on_one_clock() {
        let dir = tempfile::tempdir().unwrap();
        fixture(
            &dir.path().join("source.mp4"),
            "",
            "160x90",
            "2025-11-19T12:00:00Z",
        );
        fixture(
            &dir.path().join("different.mp4"),
            "",
            "128x96",
            "2025-11-20T12:00:00Z",
        );
        fixture(
            &dir.path().join("unselected.mp4"),
            "",
            "128x96",
            "2025-11-21T12:00:00Z",
        );
        let (clips, warnings) = media::discover(dir.path()).unwrap();
        let requests = serde_json::from_value(serde_json::json!([
            { "id": clips[0].id, "exclusions": [{ "start": 0.67, "end": 1.26, "kind": "manual", "reason": "手ブレ" }] },
            { "id": clips[1].id, "exclusions": [] },
        ])).unwrap();
        let plan = Plan::new(&clips, requests, &warnings).unwrap();
        assert!(needs_encoding(&plan).is_some());
        let settings =
            Encode::new(&plan, needs_encoding(&plan).unwrap(), None, &mut |_| {}).unwrap();
        let operation = Operation::default();
        let cancelled_stage = tempfile::tempdir().unwrap();
        let cancelled = encode(
            &plan,
            cancelled_stage.path(),
            &settings,
            &Video::Cpu,
            Some(&operation),
            |update| {
                if matches!(
                    update,
                    Progress::Encode {
                        processed: Some(_),
                        ..
                    }
                ) {
                    operation.cancel();
                }
            },
        );
        assert_eq!(
            cancelled.err().map(RenderError::message).as_deref(),
            Some(CANCELLED)
        );
        cancelled_stage.close().unwrap();

        let stage = tempfile::tempdir().unwrap();
        let mut updates = Vec::new();
        let result = encode(
            &plan,
            stage.path(),
            &settings,
            &Video::Cpu,
            Some(&Operation::default()),
            |event| {
                updates.push(event);
            },
        )
        .unwrap();
        // At 25 fps the requested 3.41 seconds become 85 frames.
        let output_duration = 85. / 25.;
        let probe = media::probe(&result.path).unwrap();
        assert_eq!(number(&probe.streams[0], "duration"), Some(output_duration));
        assert_eq!(
            updates.first(),
            Some(&Progress::Encode {
                processed: None,
                duration: output_duration,
                detail: format!(
                    "1 / 3 区間目：{}",
                    plan.adopted_edits().next().unwrap().clip.name
                ),
            })
        );
        assert!(updates.iter().any(|update| matches!(
            update,
            Progress::Encode { processed: Some(time), duration, .. }
                if *duration == output_duration && *time > 0.0 && *time < *duration
        )));
        assert!(updates.iter().any(|update| matches!(
            update,
            Progress::Concat { processed: Some(time), duration, .. }
                if *duration == output_duration && *time > 0.0 && *time <= *duration
        )));
        let verify = updates
            .iter()
            .position(|event| *event == Progress::Verify)
            .unwrap();
        assert!(updates[verify..].iter().any(|update| matches!(update,
            Progress::Timed { label: "出力を検証中", processed: Some(time), duration, .. }
            if *time > 0. && *time <= *duration
        )));
        assert!(!updates.contains(&Progress::Save));
        let record: Value = serde_json::from_str(&result.record).unwrap();
        assert_eq!(record["adopted"].as_array().unwrap().len(), 3);
        assert_eq!(record["excluded"][0]["ranges"][0]["reason"], "手ブレ");
        assert_eq!(record["unprocessed"][0]["source"], "unselected.mp4");
        assert_eq!(record["unprocessed"][0]["sourceRange"]["end"], 2.0);
    }
}
