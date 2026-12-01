use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::media::{Clip, Span};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum ExclusionKind {
    Cap,
    Manual,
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
                            ExclusionKind::Cap => "プレビューで確認したレンズキャップ候補",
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

    pub(crate) fn verify(&self) -> Result<(), String> {
        for edit in &self.edits {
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
