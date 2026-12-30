use super::retained_audio::Suffix;
use super::*;
use crate::merge_audio::padding_filter;
mod continuous_audio;
mod hvc1;
mod join;
mod preflight;
pub(crate) use preflight::CheckedParts;
use preflight::{Piece, part_name};
mod splice;
use std::ops::Range;

const COLOR_FIELDS: &[&str] = &[
    "color_range",
    "color_space",
    "color_transfer",
    "color_primaries",
    "chroma_location",
];

pub(crate) struct Partial {
    pub(crate) approval: Option<Approval>,
    video: Value,
    muxed_hvc1_hash: Option<String>,
    audio: Vec<AudioTarget>,
    parts: Vec<Part>,
    inputs: Vec<Input>,
    in_band: bool,
    hevc_cuts: bool,
}

struct AudioTarget {
    stream: Value,
    reuse_config: bool,
}

impl AudioTarget {
    fn normalized(source: &Value) -> Self {
        let mut stream = source.clone();
        stream["codec_name"] = "aac".into();
        stream["profile"] = "LC".into();
        stream["sample_rate"] = SAMPLE_RATE.to_string().into();
        stream["channel_layout"] = "stereo".into();
        stream["channels"] = 2.into();
        Self {
            stream,
            reuse_config: false,
        }
    }

    fn matches(&self, actual: &Value) -> bool {
        let target = &self.stream;
        let configuration_matches = if self.reuse_config {
            equal_stream(target, actual, AUDIO_FIELDS)
        } else {
            equal_stream(
                target,
                actual,
                &[
                    "codec_name",
                    "profile",
                    "sample_rate",
                    "channels",
                    "channel_layout",
                ],
            ) && actual["extradata_hash"].is_string()
        };
        configuration_matches
            && language(target) == language(actual)
            && target["disposition"] == actual["disposition"]
    }
}

struct Input {
    packets: Vec<Vec<Packet>>,
    suffix: Option<Suffix>,
}

struct Source<'a> {
    input: Input,
    edit: &'a Edit,
    audio: Vec<&'a Value>,
    ranges: Vec<Vec<Option<Range<usize>>>>,
    tails: Vec<Option<f64>>,
}

struct Part {
    piece: Piece,
    source: usize,
    span: Span,
    duration: f64,
    video: Track,
    splice: Option<splice::Section>,
    audio: Vec<Track>,
}

enum Track {
    Copy(Range<usize>),
    Encode { audio_end: Option<f64> },
}

impl Partial {
    #[cfg(test)]
    pub(crate) fn new(
        plan: &mut Plan,
        reason: String,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Self, String> {
        Self::prepare(plan, reason, operation, progress, Default::default())
    }

    pub(crate) fn prepare(
        plan: &mut Plan,
        reason: String,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
        packets: SourcePackets,
    ) -> Result<Self, String> {
        let packets = packets.for_partial(plan, operation, progress)?;
        let count = packets.len();
        let steps = plan
            .adopted_edits()
            .zip(&packets)
            .map(|(edit, tracks)| frame_step(edit, &tracks[0]))
            .collect::<Vec<_>>();
        plan.align_cuts(steps.iter().copied());
        let sources = plan
            .adopted_edits()
            .zip(packets)
            .enumerate()
            .map(|(index, (edit, tracks))| {
                Source::inspect(
                    edit,
                    tracks,
                    operation,
                    progress,
                    &clip_detail(index, count, &edit.clip),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        progress(Progress::step(
            "区間ごとの変換方法を確認中",
            format!("{count}本"),
        ));
        let first = sources.first().ok_or("採用する区間がありません。")?;
        check_layout(&sources, first)?;
        let video = choose_video(&sources, first);
        // Every transition between encoders must carry its own decoder settings.
        let in_band = sources.iter().any(|source| {
            let stream = source.edit.clip.video();
            if same_format(stream, video) {
                stream["extradata_hash"] != video["extradata_hash"]
                    || source.ranges.iter().any(|r| r[0].is_none())
            } else {
                video["codec_name"] == "hevc"
                    || stream["codec_name"] != video["codec_name"]
                    || target_fps(video) != target_fps(stream)
            }
        }) && video["has_b_frames"] == 0;
        let retimed =
            sources.iter().any(|source| {
                source.edit.kept.iter().any(|&span| {
                    merge_duration(video, source.edit.clip.video(), span) != span.length()
                })
            });
        let audio = (0..first.audio.len())
            .map(|track| match choose_audio(&sources, track) {
                Some(stream) if !retimed || aac_settings(stream).is_some() => AudioTarget {
                    stream: stream.clone(),
                    reuse_config: !retimed && can_reuse_audio(&sources, stream, track),
                },
                _ => AudioTarget::normalized(first.audio[track]),
            })
            .collect::<Vec<_>>();

        let mut parts = Vec::new();
        let (mut changes, excluded_ranges) = plan.video_changes();
        let mut silenced_ranges = 0;
        if retimed {
            changes.push("フレームレートの異なる素材は、採用区間の長さを出力フレーム単位に丸め、音声の末尾も合わせます。".into());
        }
        let mut copies = false;
        if in_band {
            changes.push(format!(
                "キーフレームに再生設定を付加し、{} で保存します。",
                splice::tag(video)
            ));
        }
        for (source, input) in sources.iter().enumerate() {
            let clip = &input.edit.clip;
            let mut sections = if in_band && same_format(clip.video(), video) {
                splice::sections(input.edit, &input.input.packets[0])?
            } else {
                Vec::new()
            }
            .into_iter();
            let mut video_count = 0;
            let mut audio_count = vec![0; audio.len()];
            let mut pad_count = vec![0; audio.len()];
            for (section, &span) in input.edit.kept.iter().enumerate() {
                check_cancelled(operation)?;
                let splice = sections.next();
                let video_track = if let Some(piece) = &splice {
                    copies |= piece.copies();
                    if let Some(line) = piece.change() {
                        changes.push(format!("{} の{line}", clip.relative_path));
                        Track::Encode { audio_end: None }
                    } else {
                        Track::Copy(
                            input.ranges[section][0]
                                .clone()
                                .ok_or("映像のコピー位置を確認できません。")?,
                        )
                    }
                } else if let Some(range) = input.video_copy(video, section) {
                    copies = true;
                    Track::Copy(range)
                } else {
                    if !can_encode_video(video, clip, span, in_band) {
                        return Err(format!(
                            "{} の映像を高解像度側の設定に安全に揃えられません。",
                            clip.name
                        ));
                    }
                    video_count += 1;
                    Track::Encode { audio_end: None }
                };
                let mut audio_tracks = Vec::new();
                for (track, target) in audio.iter().enumerate() {
                    if target.reuse_config
                        && let Some(range) = input.audio_copy(&target.stream, track, section)
                    {
                        copies = true;
                        audio_tracks.push(Track::Copy(range));
                    } else {
                        let audio_end = input.tails[track]
                            .map(|gap| clip.duration - gap)
                            .filter(|&end| span.end > end + TICK);
                        if audio_end.is_some_and(|end| end <= span.start) {
                            return Err(format!(
                                "{} の採用区間で音声トラック {} の同期を確認できません。",
                                clip.name,
                                track + 1
                            ));
                        }
                        audio_count[track] += 1;
                        pad_count[track] += usize::from(audio_end.is_some());
                        audio_tracks.push(Track::Encode { audio_end });
                    }
                }
                let duration = merge_duration(video, clip.video(), span);
                let used = retained_audio::output_span(span, duration);
                if let Some(suffix) = &input.input.suffix {
                    silenced_ranges += suffix.gap_count(used);
                } else if audio_tracks.iter().any(|track| {
                    matches!(track, Track::Encode { audio_end: Some(end) } if *end < used.end - 0.000_001)
                }) {
                    // A short tail on several tracks still affects one interval.
                    silenced_ranges += 1;
                }
                let part = Part {
                    piece: Piece::Whole,
                    source,
                    span,
                    duration,
                    video: video_track,
                    splice,
                    audio: audio_tracks,
                };
                if sources.len() > 1
                    && let Some(split) = part.split_for_join(steps[source], input, video, &audio)
                {
                    parts.extend(split);
                } else {
                    parts.push(part);
                }
            }
            if let Some(suffix) = &input.input.suffix
                && input.edit.kept.iter().any(|&span| suffix.affects(span))
            {
                changes.push(suffix.description(input.edit));
            }
            if video_count > 0 {
                changes.push(format!(
                    "{} の映像（{}区間）を {}・{} × {}・{} fps に変換します。",
                    clip.relative_path,
                    video_count,
                    if video["codec_name"] == "hevc" {
                        "HEVC"
                    } else {
                        "H.264"
                    },
                    video["width"],
                    video["height"],
                    video["avg_frame_rate"].as_str().unwrap_or_default(),
                ));
            }
            for (track, &count) in audio_count
                .iter()
                .enumerate()
                .filter(|(_, count)| **count > 0)
            {
                let rate = audio[track].stream["sample_rate"]
                    .as_str()
                    .unwrap_or_default();
                let layout = audio[track].stream["channel_layout"]
                    .as_str()
                    .unwrap_or_default();
                changes.push(format!(
                    "{} の音声トラック {}（{}区間）を AAC・{} Hz・{} に変換します。",
                    clip.relative_path,
                    track + 1,
                    count,
                    rate,
                    layout
                ));
                if pad_count[track] > 0 {
                    changes.push(format!(
                        "{} の音声トラック {} は、映像より短い末尾を無音で補います。",
                        clip.relative_path,
                        track + 1
                    ));
                }
            }
        }
        if !copies && !in_band {
            return Err("再エンコードせずに維持できるトラックがありません。".into());
        }
        let copy_only = parts.iter().all(|part| {
            matches!(part.video, Track::Copy(_))
                && part
                    .audio
                    .iter()
                    .all(|track| matches!(track, Track::Copy(_)))
        });
        if copies && !changes.is_empty() {
            changes.push("上記以外の映像と音声はストリームコピーします。".into());
        }
        // With identical hvc1 sources we can predict the exact configuration
        // written by the MP4 muxer without changing any video packet.
        let muxed_hvc1_hash = if !in_band
            && parts
                .iter()
                .all(|part| matches!(part.video, Track::Copy(_)))
            && sources.iter().all(|s| {
                let stream = s.edit.clip.video();
                stream["codec_name"] == "hevc"
                    && stream["codec_tag_string"] == "hvc1"
                    && stream["extradata_hash"] == video["extradata_hash"]
            }) {
            let config = first.edit.clip.video_extradata(operation);
            check_cancelled(operation)?;
            config
                .ok()
                .and_then(|bytes| hvc1::muxed_hash(bytes, video["extradata_hash"].as_str()?))
        } else {
            None
        };
        let hevc_cuts = in_band
            && sources.len() == 1
            && steps[0].is_some()
            && first.edit.video_damage.is_empty()
            && first.input.suffix.is_none()
            && splice::nvenc_candidate(video, &parts);
        Ok(Self {
            approval: (!changes.is_empty()).then_some(Approval {
                kind: if copy_only { "exclude" } else { "partial" },
                reason,
                changes,
                excluded_ranges,
                silenced_ranges,
                unverified_audio_sources: Vec::new(),
            }),
            video: video.clone(),
            muxed_hvc1_hash,
            audio,
            parts,
            in_band,
            hevc_cuts,
            inputs: sources.into_iter().map(|s| s.input).collect(),
        })
    }
}

impl<'a> Source<'a> {
    fn inspect(
        edit: &'a Edit,
        packets: Vec<Vec<Packet>>,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
        detail: &str,
    ) -> Result<Self, String> {
        check_cancelled(operation)?;
        let clip = &edit.clip;
        let mut audio = Vec::new();
        for stream in &clip.probe.streams {
            if stream["index"].as_u64() == Some(clip.video_index() as u64) {
                continue;
            }
            if stream["codec_type"] != "audio" || stream["index"].as_u64().is_none() {
                return Err(format!(
                    "{} の追加トラックを部分変換で維持できません。",
                    clip.name
                ));
            }
            audio.push(stream);
        }
        let start = clip.video_start();
        let mut suffix = None;
        let mut tails = Vec::new();
        for (track, stream) in audio.iter().enumerate() {
            let (gap, recovered) = retained_audio::inspect(
                edit,
                stream,
                &packets[track + 1],
                operation,
                progress,
                detail,
            )
            .map_err(|reason| format!("{} の音声トラック {}。{reason}", clip.name, track + 1))?;
            tails.push(gap);
            if recovered.is_some() {
                suffix = recovered;
            }
        }
        let ranges = edit
            .kept
            .iter()
            .enumerate()
            .map(|(index, span)| {
                progress(Progress::Counted {
                    label: "コピーできる範囲を確認中",
                    detail: detail.into(),
                    completed: index,
                    total: edit.kept.len(),
                    unit: "区間",
                });
                check_cancelled(operation)?;
                let absolute = Span {
                    start: start + span.start,
                    end: start + span.end,
                };
                Ok(packets
                    .iter()
                    .enumerate()
                    .map(|(track, packets)| {
                        if track > 0 && suffix.as_ref().is_some_and(|s| s.affects(*span)) {
                            None
                        } else {
                            copy_range(packets, absolute, track == 0)
                        }
                    })
                    .collect())
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            edit,
            audio,
            ranges,
            tails,
            input: Input { packets, suffix },
        })
    }

    fn video_copy(&self, target: &Value, section: usize) -> Option<Range<usize>> {
        if target_fps(self.edit.clip.video()) == target_fps(target)
            && equal_stream(self.edit.clip.video(), target, VIDEO_FIELDS)
        {
            return self.ranges[section][0].clone();
        }
        None
    }

    fn audio_copy(&self, target: &Value, track: usize, section: usize) -> Option<Range<usize>> {
        if equal_stream(self.audio[track], target, AUDIO_FIELDS) {
            return self.ranges[section][track + 1].clone();
        }
        None
    }
}

fn copy_range(packets: &[Packet], span: Span, video: bool) -> Option<Range<usize>> {
    let inside = |packet: &Packet| {
        !packet.discard && packet.pts >= span.start - TICK && packet.pts < span.end - 0.000_001
    };
    let mut first = packets.iter().position(inside)?;
    let last = packets.iter().rposition(inside)?;
    if (packets[first].pts - span.start).abs() > TICK
        || (video && !packets[first].key)
        || packets[first..=last].iter().any(|packet| !inside(packet))
    {
        return None;
    }
    let mut ordered = packets[first..=last].iter().collect::<Vec<_>>();
    if video {
        ordered.sort_by(|a, b| a.pts.total_cmp(&b.pts));
    }
    let end = ordered.iter().try_fold(span.start, |end, packet| {
        ((packet.pts - end).abs() <= TICK).then_some(packet.pts + packet.length)
    })?;
    if (end - span.end).abs() > TICK {
        return None;
    }
    if !video
        && first == 1
        && packets[0].discard
        && (packets[0].pts + packets[0].length - span.start).abs() <= TICK
    {
        first = 0;
    }
    Some(first..last + 1)
}

fn language(stream: &Value) -> &str {
    stream["tags"]["language"].as_str().unwrap_or("und")
}

fn check_layout(sources: &[Source<'_>], first: &Source<'_>) -> Result<(), String> {
    for source in sources {
        let clip = &source.edit.clip;
        if clip.probe.has_spatial_boxes
            || clip.protected_features() != first.edit.clip.protected_features()
        {
            return Err(format!(
                "{} の HDR・360度・立体映像の情報を維持できません。",
                clip.name
            ));
        }
        if source.audio.len() != first.audio.len()
            || source
                .audio
                .iter()
                .zip(&first.audio)
                .any(|(a, b)| language(a) != language(b) || a["disposition"] != b["disposition"])
        {
            return Err(format!(
                "{} の音声トラックの構成または順序を確認できません。",
                clip.name
            ));
        }
    }
    Ok(())
}

fn frame_step(edit: &Edit, packets: &[Packet]) -> Option<f64> {
    let clip = &edit.clip;
    let video = clip.video();
    let (num, den) = target_fps(video)?;
    let step = f64::from(den) / f64::from(num);
    (clip.probe.is_mp4_family()
        && clip.video_start() == 0.
        && simple_tracks(clip)
        && clip.protected_features().is_empty()
        && video["has_b_frames"] == 0
        && video["side_data_list"].is_null()
        && matches!(video["codec_name"].as_str(), Some("hevc" | "h264"))
        && (packets.len() as f64 * step - clip.duration).abs() <= 0.000_001
        && packets.iter().enumerate().all(|(i, p)| {
            !p.discard
                && (p.pts - i as f64 * step).abs() <= 0.000_001
                && (p.length - step).abs() <= 0.000_001
        }))
    .then_some(step)
}

fn same_format(source: &Value, target: &Value) -> bool {
    target_fps(source) == target_fps(target)
        && VIDEO_FIELDS
            .iter()
            .all(|&key| key == "extradata_hash" || source[key] == target[key])
}

fn choose_video<'a>(sources: &[Source<'a>], first: &Source<'a>) -> &'a Value {
    let copy_duration = |clip: &Clip| {
        sources
            .iter()
            .map(|source| {
                source
                    .edit
                    .kept
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| source.video_copy(clip.video(), *i).is_some())
                    .map(|(_, span)| span.length())
                    .sum::<f64>()
            })
            .sum::<f64>()
    };
    sources
        .iter()
        .skip(1)
        .fold(&first.edit.clip, |best, source| {
            let clip = &source.edit.clip;
            if compare_quality(clip, best)
                .then_with(|| copy_duration(clip).total_cmp(&copy_duration(best)))
                .is_gt()
            {
                clip
            } else {
                best
            }
        })
        .video()
}

fn choose_audio<'a>(sources: &[Source<'a>], track: usize) -> Option<&'a Value> {
    sources
        .iter()
        .filter_map(|candidate| {
            let target = candidate.audio[track];
            let mut copied = 0.0;
            for source in sources {
                for (section, &span) in source.edit.kept.iter().enumerate() {
                    if source.audio_copy(target, track, section).is_some() {
                        copied += span.length();
                    } else if aac_settings(target).is_none() {
                        return None;
                    }
                }
            }
            Some((copied, target))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, target)| target)
}

fn can_reuse_audio(sources: &[Source<'_>], stream: &Value, track: usize) -> bool {
    // Even if a later span is copyable, a partial AAC frame before it would
    // put encoder padding in the middle of the track. Encode across that cut.
    let mut copied = false;
    for (source_index, source) in sources.iter().enumerate() {
        for (i, span) in source.edit.kept.iter().enumerate() {
            let range = source.audio_copy(stream, track, i);
            let packets = range
                .as_ref()
                .map_or(&[][..], |r| &source.input.packets[track + 1][r.clone()]);
            if (source_index + 1 < sources.len() || i + 1 < source.edit.kept.len())
                && retained_audio::partial_aac_frame(stream, span.length(), packets.iter())
            {
                return false;
            }
            copied |= range.is_some();
        }
    }
    copied
}

fn aac_settings(target: &Value) -> Option<(u32, &str)> {
    let rate = target["sample_rate"].as_str()?.parse().ok()?;
    let layout = target["channel_layout"].as_str()?;
    (target["codec_name"] == "aac"
        && target["profile"] == "LC"
        && matches!(layout, "mono" | "stereo"))
    .then_some((rate, layout))
}

fn x264_profile(target: &Value) -> Option<&'static str> {
    match target["profile"].as_str()? {
        "High" => Some("high"),
        "Main" => Some("main"),
        "Constrained Baseline" => Some("baseline"),
        _ => None,
    }
}

fn target_fps(target: &Value) -> Option<(u32, u32)> {
    ratio(target["avg_frame_rate"].as_str()?, '/')
        .filter(|(num, den)| (1.0..=120.0).contains(&(f64::from(*num) / f64::from(*den))))
}

// A frame-rate conversion can leave a fraction of an output frame. Keep
// the source trim intact and give video, audio and the next join a single end.
fn merge_duration(target: &Value, stream: &Value, span: Span) -> f64 {
    if let Some((num, den)) = target_fps(target)
        && target_fps(stream) != Some((num, den))
    {
        let step = f64::from(den) / f64::from(num);
        let rounded = (span.length() / step).round() * step;
        if (rounded - span.length()).abs() > 0.000_001 {
            return rounded;
        }
    }
    span.length()
}

fn can_encode_video(target: &Value, clip: &Clip, span: Span, in_band: bool) -> bool {
    let Some((num, den)) = target_fps(target) else {
        return false;
    };
    let frame_time = f64::from(den) / f64::from(num);
    let duration = merge_duration(target, clip.video(), span);
    (in_band || (target["codec_name"] == "h264" && x264_profile(target).is_some()))
        && matches!(target["pix_fmt"].as_str(), Some("yuv420p" | "yuvj420p"))
        && target["sample_aspect_ratio"] == "1:1"
        && (in_band || target["field_order"] == "progressive")
        && target["side_data_list"].is_null()
        && target["width"]
            .as_u64()
            .is_some_and(|value| value > 0 && value <= 8192 && value % 2 == 0)
        && target["height"]
            .as_u64()
            .is_some_and(|value| value > 0 && value <= 8192 && value % 2 == 0)
        && clip.video()["pix_fmt"] == target["pix_fmt"]
        && matches!(
            clip.video()["field_order"].as_str(),
            None | Some("progressive" | "unknown")
        )
        && clip.protected_features().is_empty()
        && clip.video()["side_data_list"].is_null()
        && COLOR_FIELDS.iter().all(|&field| {
            let limited = |stream: &Value| {
                stream["pix_fmt"] == "yuv420p"
                    && matches!(
                        stream["color_range"].as_str(),
                        None | Some("tv" | "unknown")
                    )
            };
            clip.video()[field] == target[field]
                || (field == "color_range" && limited(clip.video()) && limited(target))
        })
        && display_size(clip).is_ok_and(|(width, height)| width > 0 && height > 0)
        && duration >= frame_time - TICK
        && (duration - (duration / frame_time).round() * frame_time).abs() <= TICK
}

impl Partial {
    // A short AAC packet in the middle of an MP4 is not a sample-accurate
    // trim: players can decode its padding. Encode converted spans together.
    fn continuous(&self, track: usize) -> bool {
        self.parts.len() > 1 && !self.audio[track].reuse_config
    }

    fn audio_method(&self, part: Option<&Part>) -> &'static str {
        let mut methods = (0..self.audio.len()).map(|i| match part {
            Some(part) if matches!(part.audio[i], Track::Copy(_)) => "copy",
            Some(_) if self.continuous(i) => "alac",
            Some(_) => "aac",
            None if self.continuous(i) => "aac",
            None => "copy",
        });
        let first = methods.next().unwrap_or("none");
        if methods.all(|method| method == first) {
            first
        } else {
            "mixed"
        }
    }

    pub(crate) fn target(&self) -> Option<Target<'_>> {
        self.parts
            .iter()
            .any(|part| matches!(part.video, Track::Encode { .. }))
            .then(|| Target {
                width: self.video["width"].as_u64().unwrap() as u32,
                height: self.video["height"].as_u64().unwrap() as u32,
                fps: target_fps(&self.video).unwrap(),
                partial: Some(&self.video),
                in_band: self.in_band,
                hevc_cuts: self.hevc_cuts,
            })
    }

    pub(crate) fn render(
        &self,
        plan: &Plan,
        folder: &Path,
        video: &Video,
        operation: Option<&Operation>,
        progress: impl FnMut(Progress),
    ) -> Result<Rendered, RenderError> {
        self.render_reusing(
            plan,
            folder,
            video,
            operation,
            progress,
            &mut CheckedParts::default(),
        )
    }

    pub(crate) fn render_reusing(
        &self,
        plan: &Plan,
        folder: &Path,
        video: &Video,
        operation: Option<&Operation>,
        mut progress: impl FnMut(Progress),
        checked: &mut CheckedParts,
    ) -> Result<Rendered, RenderError> {
        check_cancelled(operation)?;
        let mut entries: Vec<TimelineEntry<'_>> = Vec::new();
        let mut list = String::from("ffconcat version 1.0\n");
        let mut expected = vec![Vec::new(); 1 + self.audio.len()];
        let mut audio_samples = vec![0; self.audio.len()];
        let mut drop_priming = vec![Vec::new(); self.audio.len()];
        let mut cursor = 0.0;
        let mut offset = 0.0_f64;
        let edits = plan.adopted_edits().collect::<Vec<_>>();
        let mut seek_points = Vec::new();
        let indexes = (0..expected.len()).map(Some).collect::<Vec<_>>();
        self.prepare_parts(plan, folder, video, operation, &mut progress, checked)?;
        // A final mux or validation failure cannot be traced to one specific
        // part. Never carry a suspect assembly into an encoder retry.
        let mut ready = std::mem::take(&mut checked.ready);
        let staged_audio_format = std::mem::take(&mut ready.get_mut(&0).unwrap().audio);
        for (index, part) in self.parts.iter().enumerate() {
            check_cancelled(operation)?;
            let clip = &edits[part.source].clip;
            if index > 0 {
                seek_points.push(cursor);
            }
            if let Some(join) = part.splice.as_ref().and_then(splice::Section::join) {
                seek_points.push(cursor + join);
            }
            let duration = part.duration;
            let name = part_name(index);
            let staged = ready.remove(&index).unwrap().packets;
            for (track, (actual, expected)) in staged.iter().zip(&mut expected).enumerate() {
                check_cancelled(operation)?;
                if track > 0 && self.continuous(track - 1) {
                    let (rate, _) = aac_settings(&self.audio[track - 1].stream).unwrap();
                    let samples = &mut audio_samples[track - 1];
                    *samples = continuous_audio::append(
                        actual,
                        rate,
                        *samples,
                        continuous_audio::trim_duration(part, clip, track - 1),
                        cursor + duration,
                    )
                    .map_err(|reason| {
                        RenderError::Incompatible(format!(
                            "音声トラック {track} の区間 {}。{reason}",
                            index + 1
                        ))
                    })?;
                    continue;
                }
                let mut kept = actual.as_slice();
                if track > 0 && actual.first().is_some_and(|packet| packet.discard) {
                    if index == 0 {
                        offset = offset.min(actual[0].pts);
                    } else {
                        // The original edit list only applies to the first file in the concat.
                        let drop = &mut drop_priming[track - 1];
                        drop.push(expected.len() + drop.len());
                        kept = &actual[1..];
                    }
                }
                expected.extend(kept.iter().map(|packet| packet.shifted(cursor)));
            }
            if matches!(part.piece, Piece::Middle | Piece::Tail) {
                let entry = entries.last_mut().unwrap();
                entry.source_range.end = part.span.end;
                entry.output_range.end = cursor + duration;
            } else {
                entries.push(TimelineEntry {
                    source: &clip.relative_path,
                    source_range: part.span,
                    output_range: Span {
                        start: cursor,
                        end: cursor + duration,
                    },
                    audio: if self.audio.is_empty() {
                        "none"
                    } else {
                        "source"
                    },
                });
            }
            cursor += duration;
            list.push_str(&format!("file {name}\nduration {duration:.6}\n"));
        }
        let (mode, changes) =
            self.approval
                .as_ref()
                .map_or(("streamCopy", [].as_slice()), |approval| {
                    let mode = if approval.kind == "exclude" {
                        "streamCopy"
                    } else {
                        "partialReencode"
                    };
                    (mode, approval.changes.as_slice())
                });
        let record = plan.record(mode, &entries, &video.settings(changes))?;
        let bindings = folder.join("partial.ffconcat");
        fs::write(&bindings, list).map_err(|error| error.to_string())?;
        let mut command = output_command()?;
        concat_input(&mut command, &bindings, true);
        let path = finish(
            command,
            Mux {
                folder,
                clips: edits.len(),
                audio_tracks: self.audio.len(),
                record: &record,
                method: "concat_staged",
                audio_method: self.audio_method(None),
            },
            cursor,
            operation,
            &mut progress,
            |command| {
                command.args(["-c", "copy"]);
                self.mux_options(command);
                for (track, target) in self.audio.iter().enumerate() {
                    if self.continuous(track) {
                        let bitrate = if target.stream["channel_layout"] == "mono" {
                            "128k"
                        } else {
                            "192k"
                        };
                        command.args([
                            // ffconcat timestamps each part on the rounded video
                            // clock. Keep the checked ALAC samples contiguous,
                            // preserving the initial offset of other tracks.
                            &format!("-filter:a:{track}"),
                            "asettb=1/sr,asetpts=STARTPTS+N",
                            &format!("-c:a:{track}"),
                            "aac",
                            &format!("-b:a:{track}"),
                            bitrate,
                        ]);
                    }
                    command.args([
                        &format!("-metadata:s:a:{track}"),
                        &format!("language={}", language(&target.stream)),
                    ]);
                }
                if offset < 0.0 {
                    command.args(["-output_ts_offset", &format!("{offset:.6}")]);
                }
                for (track, drop) in drop_priming
                    .iter()
                    .enumerate()
                    .filter(|(_, drop)| !drop.is_empty())
                {
                    let expression = drop
                        .iter()
                        .map(|index| format!("eq(n\\,{index})"))
                        .collect::<Vec<_>>()
                        .join("+");
                    command.args([
                        &format!("-bsf:a:{track}"),
                        &format!("noise=drop={expression}"),
                    ]);
                }
            },
        )?;
        let verify = Timer::new("final_verify", mode);
        let actual = packet_tracks_with_progress(
            &path,
            &indexes,
            true,
            operation,
            timed_progress(
                &mut progress,
                "出力を検証中",
                "連結した映像と音声の照合",
                0.,
                cursor,
            ),
        )?;
        for (track, (expected, actual)) in expected.iter().zip(&actual).enumerate() {
            check_cancelled(operation)?;
            if track > 0 && self.continuous(track - 1) {
                let (rate, _) = aac_settings(&self.audio[track - 1].stream).unwrap();
                continuous_audio::verify(actual, rate, audio_samples[track - 1]).map_err(
                    |reason| {
                        RenderError::Incompatible(format!(
                            "連結後の AAC トラック {track}。{reason}"
                        ))
                    },
                )?;
                continue;
            }
            verify_packets(expected, actual, 0.0).map_err(|reason| {
                if track == 0 {
                    RenderError::Invalid(reason)
                } else {
                    RenderError::Incompatible(reason)
                }
            })?;
        }
        let output = verify_output(
            &path,
            cursor,
            self.audio.len(),
            TICK,
            &record,
            operation,
            &mut progress,
        )?;
        self.check_streams(&output, false)?;
        if video.hevc_gpu() {
            let mut start = 0.;
            for part in &self.parts {
                let section = part.splice.as_ref().ok_or("HEVC の切り口がありません。")?;
                section.verify_pixels(
                    &edits[part.source].clip,
                    &path,
                    start,
                    operation,
                    &mut progress,
                )?;
                start += part.duration;
            }
        }
        for (track, stream) in staged_audio_format.iter().enumerate() {
            if !self.continuous(track)
                && !equal_stream(stream, &output.streams[track + 1], AUDIO_FIELDS)
            {
                return Err(RenderError::Incompatible(
                    "連結後の音声設定が素材と一致しません。".into(),
                ));
            }
        }
        let protected = &edits[0].clip.protected_features();
        if output.has_spatial_boxes || output.protected_features(&output.streams[0]) != *protected {
            return Err(RenderError::Invalid(
                "HDR・360度・立体映像の情報が書き出し結果と一致しません。".into(),
            ));
        }
        if let Some(last) = actual[0].iter().max_by(|a, b| a.pts.total_cmp(&b.pts)) {
            seek_points.push(last.pts);
        }
        verify.finish();
        let total = seek_points.len();
        let seek_timer = Timer::new("boundary_seek", "output");
        for (index, point) in seek_points.into_iter().enumerate() {
            check_cancelled(operation)?;
            progress(Progress::Counted {
                label: "出力のシークを検証中",
                detail: "結合位置と末尾".into(),
                completed: index,
                total,
                unit: "か所",
            });
            let mut seek = media::ffmpeg()?;
            media::input_options(seek.args([
                "-v",
                "error",
                "-xerror",
                "-nostdin",
                "-abort_on",
                "empty_output",
            ]));
            seek.args(["-ss", &format!("{point:.6}"), "-i"])
                .arg(&path)
                .args(["-map", "0:v:0", "-frames:v", "1", "-f", "null", "-"]);
            media::read_process(
                &mut seek,
                operation,
                None,
                media::read_bytes,
                |tool, stderr| {
                    let error = media::command_error(tool, stderr);
                    RenderError::verification(format!("結合位置のシークを確認できません。{error}"))
                },
            )?;
        }
        seek_timer.finish();
        Ok(Rendered { path, record })
    }

    fn stage(
        &self,
        edit: &Edit,
        index: usize,
        (path, prepared): (&Path, Option<&Path>),
        video: &Video,
        operation: Option<&Operation>,
        mut progress: preflight::PartProgress<'_>,
    ) -> Result<(), RenderError> {
        let clip = &edit.clip;
        let part = &self.parts[index];
        let mut command = output_command()?;
        let stitched = part.splice.as_ref();
        let encoder = matches!(part.video, Track::Encode { .. }).then_some(video);
        if let Some(encoder) = encoder {
            encoder.device(&mut command);
        }
        let start = clip.video_start() + part.span.start;
        let duration = part.duration;
        let suffix = self.inputs[part.source]
            .suffix
            .as_ref()
            .filter(|_| matches!(part.audio.as_slice(), [Track::Encode { .. }]));
        let mut video_input = 0;
        command.arg("-copyts");
        if stitched.is_none() || !part.audio.is_empty() {
            command.args(["-itsoffset", &format!("{:.6}", -start)]);
            if (stitched.is_some() || part.piece != Piece::Whole)
                && start > 3.0
                && part.audio.iter().all(|t| matches!(t, Track::Encode { .. }))
            {
                command.args(["-noaccurate_seek", "-ss", &format!("{:.6}", start - 2.0)]);
            }
            media::input_options(&mut command).arg("-i").arg(&clip.path);
            video_input += 1;
        }
        if let Some(suffix) = suffix {
            suffix.input(&mut command);
            video_input += 1;
        }
        let _pieces;
        if let Some(section) = stitched {
            _pieces = tempfile::tempdir_in(path.parent().unwrap()).map_err(|e| e.to_string())?;
            let list = section.stage(edit, _pieces.path(), operation, prepared, progress.emit)?;
            concat_input(&mut command, &list, true);
            command.args(["-map", &format!("{video_input}:v:0")]);
        } else if encoder.is_some() && !edit.video_damage.is_empty() {
            _pieces = damaged_video::bounded_input(
                &mut command,
                edit,
                part.span,
                start,
                path.parent().unwrap(),
            )?;
            command.args(["-map", &format!("{video_input}:{}", clip.video_index())]);
        } else {
            command.args(["-map", &format!("0:{}", clip.video_index())]);
        }
        for track in source_indexes(clip).into_iter().skip(1).flatten() {
            if let Some(suffix) = suffix {
                let (rate, layout) = aac_settings(&self.audio[0].stream)
                    .ok_or("AAC の出力設定を確認できません。")?;
                let mut filter = suffix.filter(part.span, track, layout, part.span.start);
                if duration != part.span.length() {
                    filter.push_str(&format!(
                        ",aresample={rate},{}",
                        padding_filter(duration, rate)
                    ));
                }
                command.args([
                    "-filter_complex",
                    &format!("{filter}[recovered]"),
                    "-map",
                    "[recovered]",
                ]);
            } else {
                command.args(["-map", &format!("0:{track}")]);
            }
        }
        command.args(["-c", "copy", "-map_metadata", "-1", "-map_chapters", "-1"]);
        if stitched.is_none() {
            match &part.video {
                Track::Copy(range) => copy_filter(&mut command, "v", range),
                Track::Encode { .. } => self.encode_video(&mut command, clip, part, video)?,
            }
        }
        for (track, action) in part.audio.iter().enumerate() {
            let spec = format!("a:{track}");
            match action {
                Track::Copy(range) => {
                    command.args([&format!("-map_metadata:s:{spec}"), &format!("0:s:{spec}")]);
                    copy_filter(&mut command, &spec, range)
                }
                Track::Encode { audio_end } => {
                    command.args([
                        &format!("-metadata:s:{spec}"),
                        &format!("language={}", language(&self.audio[track].stream)),
                    ]);
                    let (sample_rate, layout) = aac_settings(&self.audio[track].stream)
                        .ok_or("音声変換先がありません。")?;
                    let rate = sample_rate.to_string();
                    let end = audio_end.map_or(part.span.length(), |end| end - part.span.start);
                    if suffix.is_none() {
                        let pad = if audio_end.is_some() || duration != part.span.length() {
                            format!(",{}", padding_filter(duration, sample_rate))
                        } else {
                            String::new()
                        };
                        command.args([&format!("-filter:{spec}"),
                            &format!("atrim=start=0:end={end:.6},asetpts=PTS-STARTPTS,aresample={rate}{pad}")]);
                    }
                    if self.continuous(track) {
                        command.args([
                            &format!("-c:{spec}"),
                            "alac",
                            &format!("-sample_fmt:{spec}"),
                            "s32p",
                            &format!("-ar:{spec}"),
                            &rate,
                            &format!("-ch_layout:{spec}"),
                            layout,
                        ]);
                        continue;
                    }
                    let bitrate = if layout == "mono" { "128k" } else { "192k" };
                    let options: [&str; 8] = [
                        &format!("-c:{spec}"),
                        "aac",
                        &format!("-ar:{spec}"),
                        &rate,
                        &format!("-ch_layout:{spec}"),
                        layout,
                        &format!("-b:{spec}"),
                        bitrate,
                    ];
                    command.args(options);
                }
            }
        }
        self.mux_options(&mut command);
        command
            .args(["-avoid_negative_ts", "disabled", "-f", "mp4"])
            .arg(path);
        progress.report(part, None);
        let method = match encoder {
            Some(video) if stitched.is_none() => video.encoder_name(),
            _ => "copy",
        };
        let timer = Timer::new("partial", method).audio(self.audio_method(Some(part)));
        run_with_progress(&mut command, operation, encoder, |time| {
            progress.report(part, Some(time))
        })?;
        timer.finish();
        Ok(())
    }

    fn encode_video(
        &self,
        command: &mut Command,
        clip: &Clip,
        part: &Part,
        video: &Video,
    ) -> Result<(), String> {
        let target = &self.video;
        let (width, height) = (
            target["width"].as_u64().unwrap(),
            target["height"].as_u64().unwrap(),
        );
        let (w, h) = display_size(clip)?;
        let factor = (width as f64 / f64::from(w)).min(height as f64 / f64::from(h));
        let fit =
            |value, limit| ((f64::from(value) * factor / 2.0).round() as u64 * 2).clamp(2, limit);
        let w = fit(w, width);
        let h = fit(h, height);
        let (num, den) = target_fps(target).unwrap();
        let duration = part.span.length();
        let frames = (part.duration * f64::from(num) / f64::from(den)).round() as u64;
        let filter = format!(
            "trim=start=0:end={duration:.6},scale={w}:{h},setsar=1,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,fps={num}/{den}:start_time=0,tpad=stop=1:stop_mode=clone,trim=end_frame={frames}{}",
            video.upload()
        );
        command.args(["-filter:v", &filter]);
        if self.in_band {
            splice::configure_encoder(command, target);
        } else {
            video.configure(command, Some(target));
        }
        Ok(())
    }

    fn mux_options(&self, command: &mut Command) {
        let timescale = self.video["time_base"]
            .as_str()
            .and_then(|value| ratio(value, '/'))
            .filter(|&(num, _)| num == 1)
            .map_or(90_000, |(_, den)| den);
        command.args([
            "-video_track_timescale",
            &timescale.to_string(),
            "-movie_timescale",
            "1000000",
        ]);
        if self.in_band {
            command.args(["-tag:v", splice::tag(&self.video)]);
        } else if let Some(tag @ ("hvc1" | "dvh1" | "dvhe" | "dva1" | "dvav")) =
            self.video["codec_tag_string"].as_str()
        {
            command.args(["-tag:v", tag]);
        }
    }

    fn matches_video(&self, actual: &Value) -> bool {
        if self.in_band {
            return splice::matches(&self.video, actual);
        }
        VIDEO_FIELDS.iter().all(|&key| {
            self.video[key] == actual[key]
                || (key == "extradata_hash"
                    && actual["codec_tag_string"] == "hvc1"
                    && self
                        .muxed_hvc1_hash
                        .as_ref()
                        .is_some_and(|hash| actual[key] == *hash))
        })
    }

    fn check_streams(&self, probe: &media::Probe, staged: bool) -> Result<(), RenderError> {
        if probe.streams.len() != 1 + self.audio.len() || !self.matches_video(&probe.streams[0]) {
            return Err(RenderError::Invalid(
                "変換後の映像設定またはトラック数がコピーする素材と一致しません。".into(),
            ));
        }
        if self.audio.iter().zip(&probe.streams[1..]).enumerate().any(
            |(track, (target, actual))| {
                if staged && self.continuous(track) {
                    actual["codec_name"] != "alac"
                        || !equal_stream(
                            &target.stream,
                            actual,
                            &["channels", "channel_layout", "sample_rate"],
                        )
                } else {
                    !target.matches(actual)
                }
            },
        ) {
            return Err(RenderError::Incompatible(
                "変換後の音声設定がコピーする素材と一致しません。".into(),
            ));
        }
        Ok(())
    }
}

pub(super) fn configure_target(command: &mut Command, target: &Value) {
    command.args(["-profile:v", x264_profile(target).unwrap()]);
    if let Some(level) = target["level"].as_u64().filter(|&level| level > 0) {
        command.args(["-level:v", &format!("{}.{}", level / 10, level % 10)]);
    }
    if target["has_b_frames"] == 0 {
        command.args(["-bf", "0"]);
    }
    configure_color(command, target);
}

pub(super) fn configure_color(command: &mut Command, target: &Value) {
    for (key, arg) in [
        ("color_range", "-color_range"),
        ("color_space", "-colorspace"),
        ("color_transfer", "-color_trc"),
        ("color_primaries", "-color_primaries"),
        ("chroma_location", "-chroma_sample_location"),
    ] {
        if let Some(value) = target[key].as_str() {
            command.args([arg, value]);
        }
    }
}

fn verify_audio_formats(expected: &[Value], actual: &[Value]) -> Result<(), String> {
    if expected
        .iter()
        .zip(actual)
        .any(|(a, b)| !equal_stream(a, b, AUDIO_FIELDS))
    {
        return Err("素材ごとの音声設定の一致を確認できません。".into());
    }
    Ok(())
}

pub(super) fn source_indexes(clip: &Clip) -> Vec<Option<usize>> {
    std::iter::once(Some(clip.video_index()))
        .chain(
            clip.probe
                .streams
                .iter()
                .filter(|stream| stream["codec_type"] == "audio")
                .map(|stream| {
                    stream["index"]
                        .as_u64()
                        .and_then(|value| usize::try_from(value).ok())
                }),
        )
        .collect()
}

fn copy_filter(command: &mut Command, spec: &str, range: &Range<usize>) {
    if range.start == 0 {
        command.args([
            &format!("-bsf:{spec}"),
            &format!("noise=drop=gte(n\\,{})", range.end),
        ]);
    } else {
        command.args([
            &format!("-bsf:{spec}"),
            &format!(
                "noise=drop=not(between(n\\,{}\\,{}))",
                range.start,
                range.end - 1
            ),
        ]);
    }
}

fn verify_packets(expected: &[Packet], actual: &[Packet], offset: f64) -> Result<(), String> {
    if expected.len() != actual.len()
        || expected.iter().zip(actual).any(|(left, right)| {
            !left.hash.starts_with("SHA256:")
                || left.hash != right.hash
                || left.key != right.key
                || left.discard != right.discard
                || left.skip_samples != right.skip_samples
                || (left.pts + offset - right.pts).abs() > TICK
                || (left.length - right.length).abs() > TICK
        })
    {
        return Err(
            "コピーしたパケットの内容、時刻、または音声の同期が採用区間と一致しません。".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod audio_tests;

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::render) fn video_fixture(path: &Path, filter: &str) {
        media::run(
            output_command()
                .unwrap()
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    filter,
                    "-c:v",
                    "libx264",
                    "-crf",
                    "18",
                    "-g",
                    "8",
                    "-sc_threshold",
                    "0",
                    "-bf",
                    "0",
                    "-pix_fmt",
                    "yuv420p",
                    "-threads",
                    "2",
                    "-f",
                    "mp4",
                ])
                .arg(path),
        )
        .unwrap();
    }

    fn pixel_at(path: &Path, time: &str) -> Vec<u8> {
        media::run(
            media::input_options(&mut media::ffmpeg().unwrap())
                .args(["-v", "error", "-ss", time, "-i"])
                .arg(path)
                .args([
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=2:2",
                    "-pix_fmt",
                    "rgb24",
                    "-f",
                    "rawvideo",
                    "-",
                ]),
        )
        .unwrap()
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn scans_each_source_once_when_the_last_cut_prevents_copy() {
        let input = tempfile::tempdir().unwrap();
        for name in ["a.mp4", "b.mp4"] {
            video_fixture(
                &input.path().join(name),
                "testsrc2=size=320x180:rate=25:duration=4",
            );
        }
        let (clips, warnings) = media::discover(input.path()).unwrap();
        let requests = serde_json::from_value(serde_json::json!([
            {"id": clips[0].id, "exclusions": []},
            {"id": clips[1].id, "exclusions": [{"start":0., "end":0.04, "kind":"manual"}]}
        ]))
        .unwrap();
        let mut plan = Plan::for_export(&clips, requests, &warnings).unwrap();
        let operation = Operation::default();
        let render = crate::ExportMethod::prepare(&mut plan, &operation, &mut |_| {}).unwrap();
        assert!(matches!(render, crate::ExportMethod::Copy));
        let mut pending = crate::Pending {
            plan,
            destination: crate::destination::Destination::confirmed(
                &input.path().join("out.mp4"),
                None,
            )
            .unwrap(),
            video: Video::Copy,
            gpu_mode: GpuMode::Off,
            render,
        };
        let stage = tempfile::tempdir().unwrap();
        let log = timing::Log::new(Some(stage.path()));
        let started = std::time::Instant::now();
        let result = log
            .record(|| pending.render(stage.path(), &operation, |_| {}))
            .unwrap();
        let elapsed = started.elapsed();
        assert!(matches!(result, crate::ExportAttempt::Retry(_)));
        assert!(matches!(pending.render, crate::ExportMethod::Partial(_)));
        let trace = fs::read_to_string(stage.path().join("export-timing.log")).unwrap();
        eprintln!("fallback {elapsed:?}\n{trace}");
        assert!(trace.contains("stage=diagnosis "));
        assert_eq!(trace.matches("stage=packet_scan ").count(), 2);
        assert_eq!(trace.matches("stage=packet_scan method=sha256 ").count(), 2);
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn remuxes_different_video_timescales_without_conversion() {
        let input = tempfile::tempdir().unwrap();
        let first = input.path().join("first.mp4");
        let second = input.path().join("second.mp4");
        video_fixture(&first, "color=red:size=160x90:rate=25:duration=0.64");
        media::run(
            media::input_options(&mut output_command().unwrap())
                .arg("-i")
                .arg(&first)
                .args(["-c", "copy", "-video_track_timescale", "5000"])
                .arg(&second),
        )
        .unwrap();
        let (clips, warnings) = media::discover(input.path()).unwrap();
        let requests = serde_json::from_value(serde_json::json!([
            { "id": clips[0].id, "exclusions": [] },
            { "id": clips[1].id, "exclusions": [] },
        ]))
        .unwrap();
        let mut plan = Plan::new(&clips, requests, &warnings).unwrap();
        assert!(needs_encoding(&plan).is_none());
        let operation = Operation::default();
        let render = crate::ExportMethod::prepare(&mut plan, &operation, &mut |_| {}).unwrap();
        let mut pending = crate::Pending {
            plan,
            destination: crate::destination::Destination::confirmed(
                &input.path().join("output.mp4"),
                None,
            )
            .unwrap(),
            video: render
                .select_video(GpuMode::Enabled, &operation, &mut |_| {})
                .unwrap(),
            gpu_mode: GpuMode::Enabled,
            render,
        };
        let staged = tempfile::tempdir().unwrap();
        let crate::ExportAttempt::Rendered(result) =
            pending.render(staged.path(), &operation, |_| {}).unwrap()
        else {
            panic!("normalizing the clock must not require conversion approval");
        };
        assert!(matches!(pending.render, crate::ExportMethod::Partial(_)));
        assert!(matches!(pending.video, Video::Copy));
        assert!(pending.approval().is_none());
        let output = media::probe(&result.path).unwrap();
        assert_eq!(number(&output.format, "duration"), Some(1.28));
        let record: Value = serde_json::from_str(&result.record).unwrap();
        assert_eq!(record["mode"], "streamCopy");
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn upscales_only_the_1080p_kept_frames_and_copies_4k() {
        let input = tempfile::tempdir().unwrap();
        let small = input.path().join("small.mp4");
        let large = input.path().join("large.mp4");
        video_fixture(
            &small,
            "color=red:size=1920x1080:rate=25:duration=0.64,drawbox=c=blue:t=fill:enable='gte(t,0.08)'",
        );
        video_fixture(&large, "color=green:size=3840x2160:rate=25:duration=0.64");
        let (clips, warnings) = media::discover(input.path()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let find = |name| clips.iter().find(|clip| clip.name == name).unwrap().id;
        let requests = serde_json::from_value(serde_json::json!([
            { "id": find("small.mp4"), "exclusions": [
                { "start": 0.0, "end": 0.08, "kind": "manual" },
                { "start": 0.44, "end": 0.64, "kind": "manual" }
            ] },
            { "id": find("large.mp4"), "exclusions": [] },
        ]))
        .unwrap();
        let mut plan = Plan::new(&clips, requests, &warnings).unwrap();
        let reason = needs_encoding(&plan).unwrap();
        let partial = Partial::new(&mut plan, reason, None, &mut |_| {}).unwrap();
        let changes = &partial.approval.as_ref().unwrap().changes;
        assert!(changes.iter().any(|change| change.contains("small.mp4")));
        assert!(!changes.iter().any(|change| change.contains("large.mp4")));
        assert!(matches!(partial.parts[0].video, Track::Encode { .. }));
        assert!(matches!(partial.parts[1].video, Track::Copy(_)));

        let folder = tempfile::tempdir().unwrap();
        let result = partial
            .render(&plan, folder.path(), &Video::Cpu, None, |_| {})
            .unwrap();
        let output = media::probe(&result.path).unwrap();
        assert_eq!(output.streams[0]["width"], 3840);
        assert_eq!(output.streams[0]["height"], 2160);
        assert_eq!(number(&output.format, "duration"), Some(1.0));
        let record: Value = serde_json::from_str(&result.record).unwrap();
        assert_eq!(record["mode"], "partialReencode");
        assert_eq!(record["adopted"][0]["source"], "small.mp4");
        assert_eq!(record["adopted"][1]["source"], "large.mp4");
        assert_eq!(record["excluded"][0]["ranges"][0]["end"], 0.08);

        let packets = packet_tracks(&result.path, &[Some(0)], true, None).unwrap();
        let source = packet_tracks(&large, &[Some(0)], true, None).unwrap();
        verify_packets(&source[0], &packets[0][9..], 0.36).unwrap();
        let blue = pixel_at(&result.path, "0");
        assert!(blue[2] > 200 && blue[0] < 20);
        let green = pixel_at(&result.path, "0.36");
        assert!(green[1] > 100 && green[2] < 20);
    }
}

#[cfg(test)]
mod cut_tests;
