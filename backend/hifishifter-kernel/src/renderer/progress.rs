//! Render progress tracker: the progress channel shared by all processors during one render pass.
//!
//! Clip-level progress (`advance_clip`) is authoritative; in-clip progress refines it. In-clip
//! progress is folded per channel fan-out unit and every exit passes a monotonic gate.
//!
//! Design notes: docs/backend/hifishifter-kernel/renderer/progress.md

/// Progress callback; the argument is overall progress in 0.0..=1.0.
pub type ProgressCallback = Box<dyn Fn(f64) + Send + Sync>;

static CALLBACK: OnceLock<Mutex<Option<ProgressCallback>>> = OnceLock::new();
static TOTAL_CLIPS: OnceLock<std::sync::atomic::AtomicUsize> = OnceLock::new();
static DONE_CLIPS: OnceLock<std::sync::atomic::AtomicUsize> = OnceLock::new();

static EMITTED_MAX_BITS: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();

/// Bit pattern of `f64::NEG_INFINITY`; the initial high-water mark must not be 0 (it would block
/// the first 0.0 report).
const NEG_INFINITY_BITS: u64 = 0xFFF0_0000_0000_0000;

use crate::sync::MutexExt;
use std::cell::Cell;
use std::sync::{Mutex, OnceLock};

fn callback_slot() -> &'static Mutex<Option<ProgressCallback>> {
    CALLBACK.get_or_init(|| Mutex::new(None))
}

fn total_slot() -> &'static std::sync::atomic::AtomicUsize {
    TOTAL_CLIPS.get_or_init(|| std::sync::atomic::AtomicUsize::new(0))
}

fn done_slot() -> &'static std::sync::atomic::AtomicUsize {
    DONE_CLIPS.get_or_init(|| std::sync::atomic::AtomicUsize::new(0))
}

fn emitted_max_slot() -> &'static std::sync::atomic::AtomicU64 {
    EMITTED_MAX_BITS.get_or_init(|| std::sync::atomic::AtomicU64::new(NEG_INFINITY_BITS))
}

thread_local! {
    /// In-clip unit of the current thread: `(unit index, unit count)`.
    static CURRENT_UNIT: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
}

/// Scope guard for "unit i of n of the current clip"; `Drop` restores the outer value. Usage:
/// see the design notes page.
pub struct ClipUnitGuard {
    previous: Option<(u32, u32)>,
}

impl ClipUnitGuard {
    /// Enters unit `unit_index` of `units`; `units` is normalised to >= 1 and the index clamped to
    /// `[0, units-1]` (never unit 0 by accident, which would double-count the last unit).
    pub fn enter(unit_index: usize, units: usize) -> Self {
        let units = units.clamp(1, u32::MAX as usize) as u32;
        let index = unit_index.min(units as usize - 1) as u32;
        let previous = CURRENT_UNIT.with(|cell| cell.replace(Some((index, units))));
        Self { previous }
    }
}

impl Drop for ClipUnitGuard {
    fn drop(&mut self) {
        let previous = self.previous;
        CURRENT_UNIT.with(|cell| cell.set(previous));
    }
}

/// Folds in-clip unit progress into clip-level `[0,1]` (identity for `units == 1`). NaN is
/// dropped at the entry of [`report_unit_progress_current`].
fn fold_unit_progress(unit_index: usize, units: usize, local: f64) -> f64 {
    let local = local.clamp(0.0, 1.0);
    let units = units.max(1);
    if units == 1 {
        return local;
    }
    let index = unit_index.min(units - 1);
    let span = 1.0 / units as f64;
    ((index as f64) + local) * span
}

/// Monotonic gate: passes only progress strictly above the maximum emitted this pass; `None`
/// means skip the event. Uses CAS: load-then-store could let a lower value overwrite the mark.
fn gate_monotonic(raw: f64) -> Option<f64> {
    use std::sync::atomic::Ordering;
    if !raw.is_finite() {
        return None;
    }
    let value = raw.clamp(0.0, 1.0);
    let slot = emitted_max_slot();
    let mut prev_bits = slot.load(Ordering::Relaxed);
    loop {
        let prev = f64::from_bits(prev_bits);
        if value <= prev {
            return None;
        }
        match slot.compare_exchange_weak(
            prev_bits,
            value.to_bits(),
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => return Some(value),
            Err(actual) => prev_bits = actual,
        }
    }
}

/// Sets/clears the progress callback (registered per pass).
pub fn set_callback(cb: Option<ProgressCallback>) {
    *callback_slot().lock_or_recover() = cb;
}

/// Starts a new pass: records the clip total and resets the completed count and the high-water
/// mark (a drop across passes is allowed; see the design notes page).
pub fn reset(total_clips: usize) {
    use std::sync::atomic::Ordering;
    total_slot().store(total_clips, Ordering::Relaxed);
    done_slot().store(0, Ordering::Relaxed);
    emitted_max_slot().store(NEG_INFINITY_BITS, Ordering::Relaxed);
}

/// Called at each clip boundary: completed count +1; emits no event.
pub fn advance_clip() {
    done_slot().fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn current_fraction() -> f64 {
    let total = total_slot().load(std::sync::atomic::Ordering::Relaxed);
    if total == 0 {
        return 0.0;
    }
    let done = done_slot().load(std::sync::atomic::Ordering::Relaxed);
    (done as f64 / total as f64).clamp(0.0, 1.0)
}

/// Clip-level progress through the monotonic gate (`None` = no advance, skip the event).
pub fn gated_fraction() -> Option<f64> {
    gate_monotonic(current_fraction())
}

/// Processors report progress inside the current unit (`local` in `[0,1]`); without a
/// [`ClipUnitGuard`] one unit is assumed. Non-finite values are dropped, not treated as 0.
pub fn report_unit_progress_current(local: f64) {
    if !local.is_finite() {
        return;
    }
    let (index, units) = CURRENT_UNIT.with(|cell| cell.get()).unwrap_or((0, 1));
    emit_clip_local(fold_unit_progress(index as usize, units as usize, local));
}

/// The single report implementation: overall progress, gate, callback (no-op without callback).
fn emit_clip_local(clip_local: f64) -> Option<f64> {
    // Without a callback do not record: the mark means "progress sent to the frontend".
    let slot = CALLBACK.get()?;
    let guard = slot.lock_or_recover();
    let cb = guard.as_ref()?;

    let total = total_slot().load(std::sync::atomic::Ordering::Relaxed);
    let done = done_slot().load(std::sync::atomic::Ordering::Relaxed);
    let progress = if total > 0 {
        ((done as f64 + clip_local.clamp(0.0, 1.0)) / total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let gated = gate_monotonic(progress)?;
    cb(gated);
    Some(gated)
}

#[cfg(test)]
mod tests;
