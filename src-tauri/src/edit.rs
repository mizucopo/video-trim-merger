use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::media::{Clip, Span};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum ExclusionKind {
    Cap,
    Unscanned,
    Manual,
    #[serde(skip_deserializing)]
    CorruptVideo,
    #[serde(skip_deserializing)]
    FrameBoundary,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Exclusion {
    #[serde(flatten)]
    span: Span,
    kind: ExclusionKind,
    reason: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ClipEdits {
    id: usize,
    exclusions: Vec<Exclusion>,
}

pub(crate) struct Edit {
    pub(crate) clip: Clip,
    pub(crate) kept: Vec<Span>,
    exclusions: Vec<Exclusion>,
    pub(crate) video_damage: Vec<Span>,
    // Original stream ticks confirmed by both the demuxer and strict CPU decode.
    pub(crate) verified_video_pts: Vec<i64>,
}

pub(crate) struct Plan {
    pub(crate) edits: Vec<Edit>,
    pub(crate) duration: f64,
    pub(crate) date: Option<String>,
    unselected: Vec<(String, Span)>,
    unavailable: Vec<String>,
}

impl Plan {
    pub(crate) fn for_export(
        source: &[Clip],
        edits: Vec<ClipEdits>,
        unavailable: &[String],
    ) -> Result<Self, String> {
        let plan = Self::new(source, edits, unavailable)?;
        if let [edit] = plan.edits.as_slice()
            && edit.exclusions.is_empty()
        {
            return Err("動画を1本だけ保存するには、除外区間を設定してください".into());
        }
        Ok(plan)
    }

    pub(crate) fn new(
        source: &[Clip],
        edits: Vec<ClipEdits>,
        unavailable: &[String],
    ) -> Result<Self, String> {
        if edits.is_empty() {
            return Err("結合する動画をチェックしてください。".into());
        }
        let mut selected = HashSet::new();
        let mut plan = Vec::with_capacity(edits.len());
        for item in edits {
            if !selected.insert(item.id) {
                return Err("同じ動画が複数回指定されています。".into());
            }
            let clip = source
                .iter()
                .find(|clip| clip.id == item.id)
                .ok_or("選択した動画が見つかりません。")?;
            clip.verify()?;
            let mut exclusions = item.exclusions;
            for exclusion in &mut exclusions {
                let span = exclusion.span;
                if !span.start.is_finite()
                    || !span.end.is_finite()
                    || span.start < 0.0
                    || span.end > clip.duration
                    || span.start >= span.end
                {
                    return Err(format!("{} の除外区間が動画の範囲外です。", clip.name));
                }
                if exclusion
                    .reason
                    .as_ref()
                    .is_some_and(|reason| reason.len() > 2048)
                {
                    return Err("除外理由は2048バイト以内で入力してください。".into());
                }
                if exclusion
                    .reason
                    .as_ref()
                    .is_none_or(|reason| reason.trim().is_empty())
                {
                    exclusion.reason = Some(
                        match exclusion.kind {
                            ExclusionKind::Unscanned => {
                                "レンズキャップ検出時に映像を検査できなかった区間"
                            }
                            ExclusionKind::Cap => "プレビューで確認したレンズキャップ候補",
                            ExclusionKind::CorruptVideo | ExclusionKind::FrameBoundary => {
                                return Err("自動除外区間は手動指定できません。".into());
                            }
                            ExclusionKind::Manual => "手動で指定した除外区間",
                        }
                        .into(),
                    );
                }
            }
            exclusions.sort_by(|a, b| a.span.start.total_cmp(&b.span.start));
            let kept = complement(clip.duration, &exclusions);
            plan.push(Edit {
                clip: clip.clone(),
                kept,
                exclusions,
                video_damage: Vec::new(),
                verified_video_pts: Vec::new(),
            });
        }
        let duration = plan
            .iter()
            .flat_map(|edit| &edit.kept)
            .map(|span| span.length())
            .sum();
        if duration <= 0.0 {
            return Err("採用する区間がありません。除外範囲を見直してください。".into());
        }
        Ok(Self {
            date: plan
                .iter()
                .filter_map(|edit| edit.clip.capture_day.as_deref())
                .min()
                .map(str::to_owned),
            duration,
            edits: plan,
            unselected: source
                .iter()
                .filter(|clip| !selected.contains(&clip.id))
                .map(|clip| {
                    (
                        clip.relative_path.clone(),
                        Span {
                            start: 0.0,
                            end: clip.duration,
                        },
                    )
                })
                .collect(),
            unavailable: unavailable.to_vec(),
        })
    }

    pub(crate) fn adopted_edits(&self) -> impl Iterator<Item = &Edit> {
        self.edits.iter().filter(|edit| !edit.kept.is_empty())
    }

    pub(crate) fn exclude_bad_video(&mut self, damage: Vec<Vec<Span>>) -> Result<(), String> {
        assert_eq!(damage.len(), self.adopted_edits().count());
        for (edit, gaps) in self
            .edits
            .iter_mut()
            .filter(|e| !e.kept.is_empty())
            .zip(damage)
        {
            edit.video_damage = gaps;
            if edit.video_damage.is_empty() {
                continue;
            }
            for damage in &edit.video_damage {
                for kept in &edit.kept {
                    let span = Span {
                        start: if damage.start - kept.start < 0.000_001 {
                            kept.start
                        } else {
                            damage.start
                        },
                        end: if kept.end - damage.end < 0.000_001 {
                            kept.end
                        } else {
                            damage.end
                        },
                    };
                    if span.start < span.end {
                        edit.exclusions.push(Exclusion {
                            span,
                            kind: ExclusionKind::CorruptVideo,
                            reason: Some("映像を復号できないため音声とともに自動除外".into()),
                        });
                    }
                }
            }
            edit.exclusions
                .sort_by(|a, b| a.span.start.total_cmp(&b.span.start));
            edit.kept = complement(edit.clip.duration, &edit.exclusions);
        }
        self.duration = self
            .edits
            .iter()
            .flat_map(|e| &e.kept)
            .map(|s| s.length())
            .sum();
        if self.duration <= 0.0 {
            return Err("破損した映像を除くと、保存できる区間がありません。".into());
        }
        Ok(())
    }

    // Apply the same frame boundaries to picture and sound. Keep the user's
    // original exclusions and record each extra fraction of a frame separately.
    pub(crate) fn align_cuts(&mut self, steps: impl Iterator<Item = Option<f64>>) {
        for (edit, step) in self
            .edits
            .iter_mut()
            .filter(|e| !e.kept.is_empty())
            .zip(steps)
        {
            let Some(step) = step else { continue };
            let mut edges = Vec::new();
            for span in &edit.kept {
                // Do not bring excluded content back. A microsecond allows
                // for rounding in ffprobe timestamps, including auto cuts.
                let start = ((span.start - 0.000_001) / step).ceil() * step;
                let end = ((span.end + 0.000_001) / step).floor() * step;
                if end <= start {
                    // Leave a sub-frame request to the normal conversion policy.
                    edges.clear();
                    break;
                }
                for edge in [
                    Span {
                        start: span.start,
                        end: start,
                    },
                    Span {
                        start: end,
                        end: span.end,
                    },
                ] {
                    if edge.length() > 0.000_001 {
                        edges.push(Exclusion {
                            span: edge,
                            kind: ExclusionKind::FrameBoundary,
                            reason: Some("除外した内容が入らないようにフレーム境界に調整".into()),
                        });
                    }
                }
            }
            if !edges.is_empty() {
                edit.exclusions.extend(edges);
                edit.exclusions
                    .sort_by(|a, b| a.span.start.total_cmp(&b.span.start));
                edit.kept = complement(edit.clip.duration, &edit.exclusions);
            }
        }
        self.duration = self
            .adopted_edits()
            .flat_map(|e| &e.kept)
            .map(|s| s.length())
            .sum();
    }

    pub(crate) fn video_changes(&self) -> (Vec<String>, usize) {
        let mut changes = Vec::new();
        let mut excluded_ranges = 0;
        for edit in &self.edits {
            let mut aligned = false;
            for exclusion in &edit.exclusions {
                match exclusion.kind {
                    ExclusionKind::CorruptVideo => {
                        excluded_ranges += 1;
                        changes.push(format!(
                            "{} の {:.6} ～ {:.6} 秒は映像を復号できないため、音声とともに自動除外します。",
                            edit.clip.relative_path, exclusion.span.start, exclusion.span.end
                        ));
                    }
                    ExclusionKind::FrameBoundary => aligned = true,
                    _ => (),
                }
            }
            if aligned {
                changes.push(format!("{} の映像と音声の切り位置を、除外した内容が入らない側のフレーム境界に合わせます。", edit.clip.relative_path));
            }
        }
        (changes, excluded_ranges)
    }

    pub(crate) fn verify(&self, mut on_clip: impl FnMut(usize, &Clip)) -> Result<(), String> {
        for (index, edit) in self.edits.iter().enumerate() {
            on_clip(index, &edit.clip);
            edit.clip.verify()?;
        }
        Ok(())
    }

    pub(crate) fn record(
        &self,
        mode: &str,
        spans: &[TimelineEntry<'_>],
        changes: &[String],
    ) -> Result<String, String> {
        let document = serde_json::json!({
            "app": "video-trim-merger",
            "version": 1,
            "timeUnit": "seconds",
            "mode": mode,
            "outputSettings": changes,
            "adopted": spans,
            "excluded": self.edits.iter().filter(|edit| !edit.exclusions.is_empty()).map(|edit| {
                serde_json::json!({
                    "source": edit.clip.relative_path,
                    "ranges": edit.exclusions,
                })
            }).collect::<Vec<_>>(),
            "unprocessed": self.unselected.iter().map(|(source, range)| serde_json::json!({
                "source": source,
                "sourceRange": range,
                "reason": "未選択",
            })).collect::<Vec<_>>(),
            "unavailable": self.unavailable,
        });
        serde_json::to_string(&document).map_err(|error| error.to_string())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TimelineEntry<'a> {
    pub(crate) source: &'a str,
    pub(crate) source_range: Span,
    pub(crate) output_range: Span,
    pub(crate) audio: &'static str,
}

fn complement(duration: f64, exclusions: &[Exclusion]) -> Vec<Span> {
    let mut cursor = 0.0_f64;
    let mut kept = Vec::new();
    for exclusion in exclusions {
        if exclusion.span.start > cursor {
            kept.push(Span {
                start: cursor,
                end: exclusion.span.start,
            });
        }
        cursor = cursor.max(exclusion.span.end);
    }
    if cursor < duration {
        kept.push(Span {
            start: cursor,
            end: duration,
        });
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtracts_overlapping_and_touching_exclusions() {
        let exclusions = [(0.0, 2.0), (1.0, 3.0), (4.0, 5.0), (5.0, 6.0), (9.0, 10.0)]
            .into_iter()
            .map(|(start, end)| Exclusion {
                span: Span { start, end },
                kind: ExclusionKind::Manual,
                reason: None,
            })
            .collect::<Vec<_>>();
        let kept = complement(10.0, &exclusions);
        assert_eq!(
            kept.iter()
                .map(|span| (span.start, span.end))
                .collect::<Vec<_>>(),
            [(3.0, 4.0), (6.0, 9.0)]
        );
    }
}
