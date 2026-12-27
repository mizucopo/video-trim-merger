//! Signal terminal command results here so a suspended webview cannot delay playback.
use std::{f32::consts::TAU, num::NonZero, thread, time::Duration};

use rodio::{DeviceSinkBuilder, buffer::SamplesBuffer, cpal::BufferSize};

use crate::{Approval, Assessment, ExportResult, Operation, Scan};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sound {
    Success,
    Error,
}

pub(super) trait Completion {
    fn completion_sound(&self) -> Option<Sound>;
}

impl Completion for Scan {
    fn completion_sound(&self) -> Option<Sound> {
        // A clip can fail without rejecting the command. Match the fully scanned
        // state in applyScanResults, including a successful zero-candidate scan.
        let complete = self
            .clips
            .iter()
            .all(|clip| clip.error.is_none() && clip.unscanned.is_empty());
        Some(if complete {
            Sound::Success
        } else {
            Sound::Error
        })
    }
}

impl Completion for Option<Assessment> {
    fn completion_sound(&self) -> Option<Sound> {
        // A cancelled picker or an actionable plan is silent. A blocked plan is terminal.
        self.as_ref()?
            .reencode
            .as_ref()
            .is_some_and(Approval::blocked)
            .then_some(Sound::Error)
    }
}

impl Completion for ExportResult {
    fn completion_sound(&self) -> Option<Sound> {
        match self {
            Self::Saved { .. } => Some(Sound::Success),
            Self::VerificationFailed { .. } => Some(Sound::Error),
            Self::Retry { retry, .. } => retry.blocked().then_some(Sound::Error),
        }
    }
}

fn select(
    enabled: bool,
    operation: &Operation,
    result: &Result<impl Completion, String>,
) -> Option<Sound> {
    // Conversion diagnostics or cleanup errors can mask the original cancellation.
    if !enabled || operation.is_cancelled() {
        return None;
    }
    match result {
        Ok(value) => value.completion_sound(),
        Err(_) => Some(Sound::Error),
    }
}

pub(super) fn notify(
    enabled: bool,
    operation: &Operation,
    result: &Result<impl Completion, String>,
) {
    if let Some(sound) = select(enabled, operation, result) {
        play(sound);
    }
}

pub(super) fn play(sound: Sound) {
    // Keep playback and device failures independent of the operation and its result.
    let _ = thread::Builder::new().spawn(move || {
        let Ok(mut sink) = DeviceSinkBuilder::from_default_device()
            .and_then(|builder| builder.with_buffer_size(BufferSize::Default).open_stream())
        else {
            return;
        };
        sink.log_on_drop(false);
        sink.mixer().add(chime(sound));
        // Allow for output latency, but don't wait indefinitely if the device disconnects.
        thread::sleep(Duration::from_millis(3250));
    });
}

const RATE: usize = 48_000;

fn chime(sound: Sound) -> SamplesBuffer {
    let notes = match sound {
        Sound::Success => [523.25, 659.25, 783.99, 1046.50],
        Sound::Error => [587.33, 466.16, 392.00, 293.66],
    };
    let mut samples = vec![0.0; 3 * RATE];
    for (start_ms, frequency) in [0, 400, 800, 1450].into_iter().zip(notes) {
        let start = start_ms * RATE / 1000;
        let tail = &mut samples[start..];
        let duration = tail.len() as f32 / RATE as f32;
        for (index, sample) in tail.iter_mut().enumerate() {
            let t = index as f32 / RATE as f32;
            let phase = TAU * frequency * t;
            let envelope = (t / 0.01).min(1.0) * (-2.8 * t).exp() * ((duration - t) / 0.1).min(1.0);
            *sample += 0.18 * envelope * (phase.sin() + 0.2 * (2.0 * phase).sin());
        }
    }
    SamplesBuffer::new(
        NonZero::new(1).unwrap(),
        NonZero::new(RATE as u32).unwrap(),
        samples,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ScannedClip, Span};
    use rodio::Source;

    #[test]
    fn a_scan_signals_once_for_the_batch_including_zero_candidates_and_clip_failures() {
        let mut scan = Scan {
            clips: (0..2)
                .map(|id| ScannedClip {
                    id,
                    ranges: vec![],
                    unscanned: vec![],
                    error: None,
                })
                .collect(),
        };
        assert_eq!(scan.completion_sound(), Some(Sound::Success));
        let span = Span { start: 0., end: 1. };
        scan.clips[0].ranges.push(span);
        assert_eq!(scan.completion_sound(), Some(Sound::Success));
        scan.clips[1].error = Some("failed".into());
        assert_eq!(scan.completion_sound(), Some(Sound::Error));
        scan.clips[1].error = None;
        scan.clips[1].unscanned.push(span);
        assert_eq!(scan.completion_sound(), Some(Sound::Error));
        assert_eq!(select(false, &Operation::default(), &Ok(scan)), None);
    }

    #[test]
    fn accepted_cancellation_stays_silent_when_conversion_adds_context() {
        let operations = crate::Operations::default();
        let operation = std::sync::Arc::new(Operation::default());
        let result = operations.run("test".into(), operation.clone(), |operation| {
            operations.cancel("test");
            operation
                .check_cancelled()
                .map_err(|error| format!("全体変換\n{error}"))?;
            Ok(None::<Assessment>)
        });
        assert_eq!(
            result.as_ref().err().unwrap(),
            "全体変換\noperation_cancelled"
        );
        assert_eq!(select(true, &operation, &result), None);
    }

    #[test]
    fn only_terminal_results_signal_when_enabled() {
        let operation = Operation::default();
        assert_eq!(select(true, &operation, &Ok(None::<Assessment>)), None);
        let ready = Assessment {
            reencode: None,
            gpu_unavailable: None,
        };
        assert_eq!(select(true, &operation, &Ok(Some(ready))), None);
        let failed = Ok(ExportResult::VerificationFailed {
            verification_failure: "音声設定が一致しません。".into(),
        });
        assert_eq!(select(true, &operation, &failed), Some(Sound::Error));
        assert_eq!(select(false, &operation, &failed), None);
        fn check_failure<T: Completion>() {
            let operation = Operation::default();
            let failure = Err::<T, _>("failed".into());
            assert_eq!(select(true, &operation, &failure), Some(Sound::Error));
            assert_eq!(select(false, &operation, &failure), None);
            operation.cancel();
            let cancelled = Err::<T, _>(crate::operation::CANCELLED.into());
            assert_eq!(select(true, &operation, &cancelled), None);
        }
        check_failure::<Scan>();
        check_failure::<Option<Assessment>>();
        check_failure::<ExportResult>();
        let saved = Ok(ExportResult::Saved {
            path: "test.mp4".into(),
            record: String::new(),
            gpu_unavailable: Some("CPU fallback".into()),
            video_processing: String::new(),
            sources: vec![],
            post_export_actions: false,
        });
        assert_eq!(select(false, &operation, &saved), None);
        assert_eq!(select(true, &operation, &saved), Some(Sound::Success));
    }

    #[test]
    fn three_second_chimes_have_opposite_pitch_contours_and_do_not_clip() {
        for sound in [Sound::Success, Sound::Error] {
            let source = chime(sound);
            assert_eq!(source.total_duration(), Some(Duration::from_secs(3)));
            let samples: Vec<_> = source.collect();
            assert!(samples.iter().all(|x| x.abs() < 1.));
            let crossings = |offset| {
                samples[offset..offset + RATE / 4]
                    .windows(2)
                    .filter(|pair| pair[0] < 0. && pair[1] >= 0.)
                    .count()
            };
            let first = crossings(0);
            let last = crossings(2 * RATE);
            assert!(first > 0 && last > 0);
            assert_eq!(last > first, sound == Sound::Success);
        }
    }
}
