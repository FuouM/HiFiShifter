//! Mixdown options, result and cache-stat types.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/options.md

use super::pitch_report::PitchEditApplicationReport;
use crate::encode::OutputSpec;
use crate::gain::GainScope;
use crate::time_stretch::StretchAlgorithm;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct MixdownOptions {
    pub sample_rate: u32,
    pub start_sec: f64,
    pub end_sec: Option<f64>,
    pub stretch: StretchAlgorithm,
    pub apply_pitch_edit: bool,
    /// Export encoding (format / bit depth / bitrate / dither / channels), see
    /// `crate::encode::OutputSpec`.
    pub output: OutputSpec,
    /// Optional cancel flag: when true, rendering stops with `export_cancelled`.
    pub cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Optional progress callback with the overall progress (`0.0..=1.0`, non-decreasing).
    ///
    /// For `render_mixdown_to_file` it is mix phase `[0, 0.92]` + encode phase `(0.92, 1.0]`,
    /// throttled (>= 50 ms) internally. Called directly, `render_mixdown_interleaved` reports
    /// the mix ratio only, unthrottled. Separate from `renderer::progress` (see docs page).
    pub progress: Option<ProgressCallback>,
    /// Gain ownership: AppOwned multiplies item x take x track itself; HostOwned (ARA) stays dry.
    pub gain_scope: GainScope,
    /// Optional reuse/backfill statistics of the whole-clip render cache. Export reports
    /// "reused N clips" from it (same measure as `ClipOutcome::DiskHit`); tests observe reuse
    /// directly through it.
    pub cache_stats: Option<Arc<MixdownCacheStats>>,
}

/// Reuse/backfill counters of the whole-clip render cache (readable across threads).
#[derive(Debug, Default)]
pub struct MixdownCacheStats {
    /// Clips that hit and used the cached output (decode/resample/stretch/pitch-edit DSP skipped).
    pub reused: std::sync::atomic::AtomicU32,
    /// Clips backfilled into the disk cache by this render.
    pub stored: std::sync::atomic::AtomicU32,
}

impl MixdownCacheStats {
    /// Current counters `(reused, stored)`.
    pub fn snapshot(&self) -> (u32, u32) {
        (
            self.reused.load(Ordering::Relaxed),
            self.stored.load(Ordering::Relaxed),
        )
    }
}

#[derive(Debug, Clone)]
pub struct MixdownResult {
    pub sample_rate: u32,
    pub duration_sec: f64,
    /// Exported channel count after any Mono downmix (diagnostic/metadata field).
    pub channels: u16,
    /// Bytes written.
    pub bytes_written: u64,
    /// Peak absolute sample after channel conditioning (0.0 for silence).
    pub peak_linear: f32,
    /// Peak before an optional peak guard / streaming gain was applied.
    pub peak_before_linear: f32,
    /// Linear gain applied after conditioning (1.0 when none).
    pub applied_gain_linear: f32,
    /// Samples whose absolute value exceeded 1.0 after conditioning.
    pub clipped_samples: u64,
    /// Number of sample frames written (per channel).
    pub sample_frames: u64,
    /// Truthful per-clip pitch-edit application outcome (never just the request flag).
    pub pitch_edit_application: PitchEditApplicationReport,
}

pub(super) fn mixdown_cancelled(opts: &MixdownOptions) -> bool {
    opts.cancel_flag
        .as_ref()
        .map(|flag| flag.load(Ordering::Relaxed))
        .unwrap_or(false)
}

/// Export progress callback (value always in `0.0..=1.0`). A newtype so `MixdownOptions`
/// keeps its derived `Debug` (`Arc<dyn Fn>` has none).
#[derive(Clone)]
pub struct ProgressCallback(Arc<dyn Fn(f64) + Send + Sync>);

impl ProgressCallback {
    /// Builds from a closure.
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn(f64) + Send + Sync + 'static,
    {
        Self(Arc::new(callback))
    }

    /// Invokes the callback.
    pub fn call(&self, progress: f64) {
        (self.0)(progress);
    }
}

impl std::fmt::Debug for ProgressCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProgressCallback(..)")
    }
}
