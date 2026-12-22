//! Progress throttling and mix-phase progress reporting.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/progress.md

use super::options::ProgressCallback;
use crate::sync::MutexExt;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Share of the mix phase in the overall progress; the rest `(MIX_PHASE_END, 1.0]` is the
/// encode/write phase. Mixing dominates (decode, stretch/pitch DSP, formant), so 8% is enough
/// for encoding.
pub(super) const MIX_PHASE_END: f64 = 0.92;

/// Progress throttle interval: the kernel loop checks every 4096 frames (a dozen or so per
/// second for 1 h of 44.1k material), which would flood IPC unthrottled.
const PROGRESS_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

/// Progress throttle: limits callback frequency and keeps progress non-decreasing. Phase
/// boundaries (start `0.0`, mix->encode switch, end `1.0`) go through [`Self::report_forced`]
/// so the throttle cannot swallow them.
pub(super) struct ProgressThrottle {
    callback: Option<ProgressCallback>,
    last_value: f64,
    last_at: Option<Instant>,
}

impl ProgressThrottle {
    pub(super) fn new(callback: Option<ProgressCallback>) -> Self {
        Self {
            callback,
            last_value: f64::NEG_INFINITY,
            last_at: None,
        }
    }

    /// Normal report: throttled and monotonic.
    fn report(&mut self, value: f64) {
        self.emit(value, false);
    }

    /// Forced report: skips the throttle (still non-decreasing).
    fn report_forced(&mut self, value: f64) {
        self.emit(value, true);
    }

    fn emit(&mut self, value: f64, force: bool) {
        let Some(callback) = &self.callback else {
            return;
        };
        let value = value.clamp(0.0, 1.0);
        if value < self.last_value {
            return;
        }
        let now = Instant::now();
        if !force {
            if let Some(last_at) = self.last_at {
                if now.duration_since(last_at) < PROGRESS_MIN_INTERVAL {
                    return;
                }
            }
        }
        self.last_value = value;
        self.last_at = Some(now);
        callback.call(value);
    }
}

/// Report entry of the throttle shared across threads (export holds it across `spawn_blocking`).
pub(super) fn report_shared(throttle: &Arc<Mutex<ProgressThrottle>>, value: f64, force: bool) {
    let mut guard = throttle.lock_or_recover();
    if force {
        guard.report_forced(value);
    } else {
        guard.report(value);
    }
}

/// Mix-phase progress reporting (mix ratio in `0.0..=1.0`), counted per clip rather than by
/// output frames. `begin_clip` runs at the start of every iteration, so skipped clips are
/// still counted (see docs page).
pub(super) struct MixdownProgress<'a> {
    total_clips: f64,
    callback: Option<&'a ProgressCallback>,
}

impl<'a> MixdownProgress<'a> {
    pub(super) fn new(total_clips: usize, callback: Option<&'a ProgressCallback>) -> Self {
        Self {
            total_clips: total_clips.max(1) as f64,
            callback,
        }
    }

    /// Enters clip `index` (= the first `index` clips are done).
    pub(super) fn begin_clip(&self, index: usize) {
        self.emit(index as f64 / self.total_clips);
    }

    /// Clip `index` has mixed `frames_done / frames_total` frames.
    pub(super) fn report_intra(&self, index: usize, frames_done: usize, frames_total: usize) {
        let intra = frames_done as f64 / frames_total.max(1) as f64;
        self.emit((index as f64 + intra.clamp(0.0, 1.0)) / self.total_clips);
    }

    /// All clips done.
    pub(super) fn finish(&self) {
        self.emit(1.0);
    }

    fn emit(&self, value: f64) {
        if let Some(callback) = self.callback {
            callback.call(value.clamp(0.0, 1.0));
        }
    }
}
