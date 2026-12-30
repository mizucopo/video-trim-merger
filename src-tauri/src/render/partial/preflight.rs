//! Render the real edges of a conversion first. Every checked file is also
//! an input to the final mux. No preview is fed back into a video encoder.
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Piece {
    Whole,
    Head,
    Middle,
    Tail,
}

impl Part {
    fn encodes(&self) -> bool {
        // For a splice the cut has already been encoded separately.
        (self.splice.is_none() && matches!(self.video, Track::Encode { .. }))
            || self
                .audio
                .iter()
                .any(|track| matches!(track, Track::Encode { .. }))
    }

    // Only split on common picture and audio clocks. When that isn't possible,
    // retain the original trim, including any resampling and tail repair.
    pub(super) fn split_for_join(
        &self,
        step: Option<f64>,
        source: &Source<'_>,
        target: &Value,
        audio: &[AudioTarget],
    ) -> Option<[Self; 3]> {
        let step = step?;
        if self.duration < 5.
            || self.splice.is_some()
            || !matches!(self.video, Track::Encode { .. })
            || target["has_b_frames"] != 0
            || source.input.suffix.is_some()
        {
            return None;
        }
        let (num, den) = target_fps(target)?;
        let output_rate = f64::from(num) / f64::from(den);
        let frames = (self.span.length() / step).round() as usize;
        if (frames as f64 * step - self.span.length()).abs() > 0.000_001
            || (self.span.start - (self.span.start / step).round() * step).abs() > 0.000_001
        {
            return None;
        }
        // An interior AAC join needs complete packets. Continuous tracks only
        // need an exact sample boundary since their intermediate is lossless.
        let boundary = |n: usize| {
            let elapsed = n as f64 * step;
            let output_frames = elapsed * output_rate;
            (output_frames.round() - output_frames).abs() < 0.000_001
                && self.audio.iter().zip(audio).all(|(track, config)| {
                    let Some((rate, _)) = aac_settings(&config.stream) else {
                        return false;
                    };
                    let samples = elapsed * f64::from(rate);
                    (samples.round() - samples).abs() < 0.000_001
                        && (!config.reuse_config || (samples.round() as u64).is_multiple_of(1024))
                        && !matches!(track, Track::Encode { audio_end: Some(_) })
                })
        };
        let candidates = ((0.5 / step).ceil() as usize)..=((2. / step).floor() as usize);
        let start = candidates.clone().find(|&n| boundary(n))?;
        let end = frames - candidates.into_iter().find(|&n| boundary(frames - n))?;
        let make = |piece, span: Span| {
            let audio = self
                .audio
                .iter()
                .enumerate()
                .map(|(i, track)| match track {
                    Track::Copy(original) => {
                        let range = copy_range(&source.input.packets[i + 1], span, false)?;
                        (original.start <= range.start && range.end <= original.end)
                            .then_some(Track::Copy(range))
                    }
                    Track::Encode { .. } => Some(Track::Encode { audio_end: None }),
                })
                .collect::<Option<Vec<_>>>()?;
            // The two internal boundaries are exact output frames. Allocate
            // the remainder from the original plan, never round a half-frame
            // tail a second time after floating-point subtraction.
            let duration = if piece == Piece::Tail && self.duration != self.span.length() {
                self.duration - (span.start - self.span.start)
            } else {
                span.length()
            };
            Some(Self {
                source: self.source,
                span,
                duration,
                video: Track::Encode { audio_end: None },
                splice: None,
                audio,
                piece,
            })
        };
        let a = self.span.start + start as f64 * step;
        let b = self.span.start + end as f64 * step;
        Some([
            make(
                Piece::Head,
                Span {
                    start: self.span.start,
                    end: a,
                },
            )?,
            make(Piece::Middle, Span { start: a, end: b })?,
            make(
                Piece::Tail,
                Span {
                    start: b,
                    end: self.span.end,
                },
            )?,
        ])
    }
}

pub(super) fn part_name(index: usize) -> String {
    format!("part-{index}.mp4")
}

pub(super) struct Checked {
    pub(super) packets: Vec<Vec<Packet>>,
    pub(super) audio: Vec<Value>,
}

// Owned by one Pending::render call, never shared between saves, changed
// timelines or output formats. Only the same-plan GPU -> CPU path can retry.
#[derive(Default)]
pub(crate) struct CheckedParts {
    pub(super) ready: BTreeMap<usize, Checked>,
}

impl CheckedParts {
    pub(crate) fn retain_for_retry(&self, from: &Path, to: &Path) -> Result<usize, String> {
        for &i in self.ready.keys() {
            let name = part_name(i);
            let dest = to.join(&name);
            if dest.try_exists().map_err(|e| e.to_string())? {
                return Err("一時ファイルの保存先が変更されました。".into());
            }
            fs::rename(from.join(name), dest).map_err(|e| e.to_string())?;
        }
        Ok(self.ready.len())
    }
}

#[derive(Default)]
struct Pass {
    processed: f64,
    duration: f64,
}

pub(super) struct PartProgress<'a> {
    pub(super) emit: &'a mut dyn FnMut(Progress),
    detail: &'a str,
    pass: &'a Pass,
}

impl PartProgress<'_> {
    pub(super) fn report(&mut self, part: &Part, elapsed: Option<f64>) {
        let duration = self.pass.duration;
        let processed = elapsed
            .map(|time| self.pass.processed + time.min(part.duration))
            .or_else(|| (self.pass.processed > 0.).then_some(self.pass.processed));
        let detail = self.detail.to_owned();
        (self.emit)(if part.encodes() {
            Progress::Encode {
                processed,
                duration,
                detail,
            }
        } else {
            Progress::Timed {
                label: "区間をコピー中",
                processed,
                duration,
                detail,
            }
        });
    }
}

impl Partial {
    pub(super) fn prepare_parts(
        &self,
        plan: &Plan,
        folder: &Path,
        video: &Video,
        operation: Option<&Operation>,
        mut progress: impl FnMut(Progress),
        checked: &mut CheckedParts,
    ) -> Result<(), RenderError> {
        let edits = plan.adopted_edits().collect::<Vec<_>>();
        // The HEVC candidate is restricted to a single source. Copy-only
        // parts have no prepared lead but still carry this source's IDRs.
        let source_headers = if video.hevc_gpu() {
            Some(splice::source_headers(&edits[0].clip, operation)?)
        } else {
            None
        };
        let mut prepared = self
            .parts
            .iter()
            .map(|part| match &part.splice {
                Some(section) => {
                    section.prepare(edits[part.source], folder, video, operation, &mut progress)
                }
                None => Ok(None),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut previous = std::mem::take(&mut checked.ready);
        // Reused parts are rechecked but do not run through either pass again.
        let mut encoding = Pass::default();
        let mut copying = Pass::default();
        for (index, part) in self.parts.iter().enumerate() {
            if !previous.contains_key(&index) {
                let pass = if part.encodes() {
                    &mut encoding
                } else {
                    &mut copying
                };
                pass.duration += part.duration;
            }
        }
        let mut target = self.video.clone();
        if self.in_band {
            target["codec_tag_string"] = splice::tag(&self.video).into();
        }
        let mut order = (0..self.parts.len()).collect::<Vec<_>>();
        order.sort_by_key(|&i| self.parts[i].piece == Piece::Middle);
        for (completed, index) in order.into_iter().enumerate() {
            check_cancelled(operation)?;
            let part = &self.parts[index];
            let edit = edits[part.source];
            let path = folder.join(part_name(index));
            let part_error = |error: RenderError| match part.video {
                Track::Copy(_) => error.independent_of_encoder(),
                Track::Encode { .. } => error,
            };
            let detail = format!(
                "{}区間のうち{completed}区間完了（{}）",
                self.parts.len(),
                edit.clip.name
            );
            let retained = previous.remove(&index);
            let pass = if part.encodes() {
                &mut encoding
            } else {
                &mut copying
            };
            let cut = prepared[index].take();
            if retained.is_none() {
                self.stage(
                    edit,
                    index,
                    (&path, cut.as_ref().map(splice::Prepared::path)),
                    video,
                    operation,
                    PartProgress {
                        emit: &mut progress,
                        detail: &detail,
                        pass,
                    },
                )
                .map_err(part_error)?;
            }
            let label = if retained.is_some() {
                "再利用する区間を検証中"
            } else {
                "処理した区間を検証中"
            };
            let staged = self
                .inspect_part(
                    edit,
                    part,
                    &path,
                    source_headers.as_ref().map(|source| splice::Headers {
                        source,
                        cut: cut.as_ref().and_then(|lead| lead.headers.as_ref()),
                    }),
                    operation,
                    timed_progress(&mut progress, label, &detail, 0., part.duration),
                )
                .map_err(part_error)?;
            if let Some(old) = retained {
                for (expected, current) in old.packets.iter().zip(&staged.packets) {
                    verify_packets(expected, current, 0.).map_err(RenderError::Stop)?;
                }
            } else {
                // With -copyts, short runs can end before FFmpeg reports any
                // positive out_time_us. The checked packets establish the duration.
                PartProgress {
                    emit: &mut progress,
                    detail: &detail,
                    pass,
                }
                .report(part, Some(part.duration));
                pass.processed += part.duration;
            }
            if let Some(first) = checked.ready.get(&0) {
                verify_audio_formats(&first.audio, &staged.audio)
                    .map_err(RenderError::Incompatible)?;
            }
            checked.ready.insert(index, staged);
            if index > 0
                && matches!(part.piece, Piece::Whole | Piece::Head)
                && self.video["has_b_frames"] == 0
                && (matches!(part.video, Track::Encode { .. })
                    || matches!(self.parts[index - 1].video, Track::Encode { .. }))
            {
                let left = folder.join(part_name(index - 1));
                if let Err(error) = join::verify(
                    &left,
                    &path,
                    &target,
                    self.in_band,
                    operation,
                    &mut progress,
                    &detail,
                ) {
                    // The mismatch could be on either side of the transition.
                    checked.ready.remove(&(index - 1));
                    checked.ready.remove(&index);
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn inspect_part(
        &self,
        edit: &Edit,
        part: &Part,
        path: &Path,
        headers: Option<splice::Headers<'_>>,
        operation: Option<&Operation>,
        on_time: impl FnMut(f64),
    ) -> Result<Checked, RenderError> {
        let probe = probe_output(path, operation)?;
        self.check_streams(&probe, true)?;
        let indexes = (0..=self.audio.len()).map(Some).collect::<Vec<_>>();
        let packets = packet_tracks_with_progress(path, &indexes, true, operation, on_time)?;
        let source_packets = &self.inputs[part.source].packets;
        let source_start = edit.clip.video_start() + part.span.start;
        for (track, (actual, action)) in packets
            .iter()
            .zip(std::iter::once(&part.video).chain(&part.audio))
            .enumerate()
        {
            check_cancelled(operation)?;
            let complete = Span {
                start: 0.,
                end: part.duration,
            };
            if copy_range(actual, complete, track == 0) != Some(0..actual.len()) {
                let reason = format!(
                    "{} の採用区間で映像と音声の時刻を揃えられません。",
                    edit.clip.name
                );
                return Err(if track == 0 && matches!(action, Track::Encode { .. }) {
                    RenderError::Invalid(reason)
                } else {
                    RenderError::Incompatible(reason)
                });
            }
            if track == 0
                && let Some(section) = part.splice.as_ref()
            {
                section.verify(
                    path,
                    &source_packets[0],
                    actual,
                    headers.as_ref(),
                    operation,
                )?;
            } else if track == 0 && self.in_band {
                splice::verify_encoded(path, &self.video, actual, operation)?;
            } else if let Track::Copy(range) = action {
                let original = source_packets[track]
                    .get(range.clone())
                    .ok_or("コピー元の採用パケットを確認できません。")?;
                verify_packets(original, actual, -source_start)
                    .map_err(RenderError::Incompatible)?;
            }
        }
        Ok(Checked {
            packets,
            audio: probe.streams.into_iter().skip(1).collect(),
        })
    }
}
