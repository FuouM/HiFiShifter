//! Progress of the current pitch analysis batch (polled by the frontend).
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/batch_progress.md

use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::{Mutex, OnceLock};

// -- Global clip pitch analysis progress --

/// Progress of the current batch (polled by the frontend).
#[derive(Debug, Clone, Default)]
pub struct ClipPitchBatchProgress {
    pub current_clip_name: Option<String>,
    pub completed_clips: u32,
    pub total_clips: u32,
    /// Overall progress, 0.0..1.0.
    pub progress: f32,
}

pub(super) struct GlobalBatchState {
    total_clips: AtomicU32,
    completed_clips: AtomicU32,
    current_clip_name: Mutex<Option<String>>,
}

impl GlobalBatchState {
    fn new() -> Self {
        Self {
            total_clips: AtomicU32::new(0),
            completed_clips: AtomicU32::new(0),
            current_clip_name: Mutex::new(None),
        }
    }

    pub(super) fn reset(&self, total: u32) {
        self.total_clips.store(total, AtomicOrdering::Relaxed);
        self.completed_clips.store(0, AtomicOrdering::Relaxed);
        if let Ok(mut g) = self.current_clip_name.lock() {
            *g = None;
        }
    }

    pub(super) fn set_current(&self, name: Option<String>) {
        if let Ok(mut g) = self.current_clip_name.lock() {
            *g = name;
        }
    }

    pub(super) fn complete_one(&self) -> u32 {
        self.completed_clips.fetch_add(1, AtomicOrdering::Relaxed) + 1
    }

    fn snapshot(&self) -> ClipPitchBatchProgress {
        let total = self.total_clips.load(AtomicOrdering::Relaxed);
        let completed = self.completed_clips.load(AtomicOrdering::Relaxed);
        let current = self.current_clip_name.lock().ok().and_then(|g| g.clone());
        let progress = if total == 0 {
            0.0
        } else {
            (completed as f32 / total as f32).clamp(0.0, 1.0)
        };
        ClipPitchBatchProgress {
            current_clip_name: current,
            completed_clips: completed,
            total_clips: total,
            progress,
        }
    }
}

static GLOBAL_BATCH_STATE: OnceLock<GlobalBatchState> = OnceLock::new();

pub(super) fn global_batch_state() -> &'static GlobalBatchState {
    GLOBAL_BATCH_STATE.get_or_init(GlobalBatchState::new)
}

/// Batch progress for the `get_pitch_analysis_progress` command.
pub fn get_clip_pitch_batch_progress() -> Option<ClipPitchBatchProgress> {
    let s = global_batch_state().snapshot();
    if s.total_clips == 0 {
        None
    } else {
        Some(s)
    }
}
