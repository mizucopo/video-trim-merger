//! Updates describe one pass over media or a set of items. Only the command
//! result, after installation, can signal that the export succeeded.
use crate::media::Clip;
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub(crate) enum Progress {
    Scan {
        index: usize,
        count: usize,
        name: String,
        processed: Option<f64>,
        duration: f64,
        scanned: Option<f64>,
        total: f64,
    },
    SelectDestination,
    Step {
        label: &'static str,
        detail: String,
    },
    Timed {
        label: &'static str,
        detail: String,
        processed: Option<f64>,
        duration: f64,
    },
    Counted {
        label: &'static str,
        detail: String,
        completed: usize,
        total: usize,
        unit: &'static str,
    },
    GpuUnavailable {
        reason: String,
        retry: bool,
    },
    Concat {
        processed: Option<f64>,
        duration: f64,
        detail: String,
    },
    Encode {
        processed: Option<f64>,
        duration: f64,
        detail: String,
    },
    Verify,
    Save,
}

impl Progress {
    pub(crate) fn step(label: &'static str, detail: impl Into<String>) -> Self {
        Self::Step {
            label,
            detail: detail.into(),
        }
    }
}

pub(crate) fn clip_detail(index: usize, count: usize, clip: &Clip) -> String {
    format!("{} / {count} 本目：{}", index + 1, clip.name)
}

// Throttle IPC, never use wall time to estimate progress.
#[derive(Default)]
pub(crate) struct ProgressClock {
    last: Option<(Instant, f64)>,
}

impl ProgressClock {
    pub(crate) fn advance(&mut self, processed: f64) -> bool {
        if !processed.is_finite() || processed <= 0. {
            return false;
        }
        let now = Instant::now();
        if self.last.is_some_and(|(last, previous)| {
            processed <= previous || now.duration_since(last) < Duration::from_millis(250)
        }) {
            return false;
        }
        self.last = Some((now, processed));
        true
    }
}

pub(crate) fn timed_progress(
    progress: &mut dyn FnMut(Progress),
    label: &'static str,
    detail: &str,
    start: f64,
    duration: f64,
) -> impl FnMut(f64) {
    let mut clock = ProgressClock::default();
    let measured = start.is_finite() && duration.is_finite() && duration > 0.;
    let update = move |processed| Progress::Timed {
        label,
        detail: detail.into(),
        processed,
        duration,
    };
    progress(if measured {
        update(None)
    } else {
        Progress::step(label, detail)
    });
    move |pts| {
        let elapsed = pts - start;
        if measured && elapsed.is_finite() && clock.advance(elapsed.min(duration)) {
            progress(update(Some(elapsed.min(duration))));
        }
    }
}

pub(crate) fn counted_progress(
    progress: &mut dyn FnMut(Progress),
    label: &'static str,
    detail: &str,
    total: usize,
    unit: &'static str,
) -> impl FnMut(usize) {
    let mut clock = ProgressClock::default();
    let update = move |completed| Progress::Counted {
        label,
        detail: detail.into(),
        completed,
        total,
        unit,
    };
    progress(if total > 0 {
        update(0)
    } else {
        Progress::step(label, detail)
    });
    move |completed| {
        if total > 0
            && (completed == total || (completed < total && clock.advance(completed as f64)))
        {
            progress(update(completed));
        }
    }
}
