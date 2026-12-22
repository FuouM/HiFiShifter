//! Data types used inside the device layer (cpal stream / snapshot).
//!
//! The command vocabulary lives in `hifishifter-kernel` and is only re-exported here.
//! Design notes: docs/backend/src-tauri/audio_engine/types.md

pub(crate) use hifishifter_kernel::engine_command::{AudioKey, EngineCommand, StretchKey};

use std::sync::Arc;

use hifishifter_kernel::renderer::common_params::AudioDynCurves;

use hifishifter_kernel::time_stretch::StretchAlgorithm;

/// Max clips a live-gain frame covers. Beyond it the RT side falls back to the snapshot gain;
/// the audio thread never grows the buffers (see LiveGainRampState).
pub(crate) const MAX_LIVE_GAIN_CLIPS: usize = 8192;

#[derive(Debug, Clone)]
pub(crate) struct StretchJob {
    pub(crate) key: StretchKey,
    pub(crate) algorithm: StretchAlgorithm,
    pub(crate) source_start_sec: f64,
    pub(crate) source_end_sec: f64,
    pub(crate) playback_rate: f64,
    /// Clip name, used for pushing stretch progress to the frontend.
    pub(crate) clip_name: String,
    /// Tauri app handle, used to emit events.
    pub(crate) app_handle: Option<Arc<tauri::AppHandle>>,
}

#[derive(Debug, Clone)]
pub struct AudioEngineStateSnapshot {
    pub is_playing: bool,
    /// Transport waits in place for a render: `is_playing` is true but the position is frozen
    /// (playback starts/continues once the background render finishes). The frontend poll uses
    /// it to skip latency extrapolation and freeze the cursor.
    pub waiting_for_render: bool,
    pub target: Option<String>,
    pub base_sec: f64,
    pub position_sec: f64,
    pub duration_sec: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TrackMeterValue {
    pub(crate) peak_linear: f32,
    pub(crate) max_peak_linear: f32,
    pub(crate) clipped: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ResampledStereo {
    pub(crate) sample_rate: u32,
    pub(crate) frames: usize,
    // interleaved stereo f32 in [-1, 1]
    pub(crate) pcm: Arc<Vec<f32>>,
}

impl ResampledStereo {
    /// Approximate heap footprint of the interleaved PCM buffer.
    pub(crate) fn pcm_bytes(&self) -> u64 {
        self.pcm.len() as u64 * std::mem::size_of::<f32>() as u64
    }
}

#[derive(Debug, Clone)]
pub(crate) struct EngineClip {
    pub(crate) clip_id: String,
    pub(crate) track_id: String,

    pub(crate) start_frame: u64,
    pub(crate) length_frames: u64,

    // Source PCM is always stereo and resampled to engine rate.
    pub(crate) src: ResampledStereo,

    // Source loop bounds in frames (end is exclusive).
    // For timeline clips we repeat within [src_start_frame, src_end_frame).
    // For file playback we do not repeat and treat src_end_frame as a hard end.
    pub(crate) src_start_frame: u64,
    pub(crate) src_end_frame: u64,
    pub(crate) reversed: bool,
    pub(crate) playback_rate: f64,

    /// Take-level channel mode (0..=4, aligned with REAPER CHANMODE). Applies only to the
    /// **source PCM path** (`src` branch of `sample_clip_pcm`); `rendered_pcm` is already
    /// conditioned at render time and must not be processed twice.
    pub(crate) channel_mode: hifishifter_kernel::channel_mode::TakeChannelMode,

    // Local (timeline) frame offset applied before sampling the source.
    // Negative values mean leading silence (i.e. slip-edit past the source start).
    pub(crate) local_src_offset_frames: i64,

    pub(crate) repeat: bool,

    /// Loop mode: wraps modulo the **whole src buffer** (the full media file).
    /// `Some(anchor)`: the sample position for consumed frame `src_frame` is
    /// `floor_mod(anchor ± src_frame, src.frames)`; `None` keeps the old out-of-range silence.
    /// See the design notes.
    pub(crate) loop_anchor_frame: Option<i64>,

    pub(crate) fade_in_frames: u64,
    pub(crate) fade_out_frames: u64,
    /// Shaped-fade gain lookup table (both endpoints included, FADE_LUT_SIZE+1 entries).
    /// None falls back to the old linear ramp (zero-length fades never reach the mix branch).
    pub(crate) fade_in_lut: Option<Arc<Vec<f32>>>,
    pub(crate) fade_out_lut: Option<Arc<Vec<f32>>>,
    /// Gain pre-multiplied per GainScope: AppOwned = item x take x track chain; HostOwned = 1.0.
    /// The hot path only multiplies fades.
    pub(crate) gain: f32,

    /// Pre-rendered stereo interleaved PCM (highest priority), filled by a background thread when
    /// there is a pitch edit. Length = clip_length_frames * 2, starting at local frame 0.
    pub(crate) rendered_pcm: Option<Arc<Vec<f32>>>,

    /// Optional separate breath stem; mixed in the audio callback by the current curve.
    pub(crate) breath_noise_pcm: Option<Arc<Vec<f32>>>,
    pub(crate) breath_curve: Option<Arc<Vec<f32>>>,
    pub(crate) breath_curve_frame_period_ms: f64,

    /// Optional volume curve, multiplied per frame onto the output (audio callback / mixdown).
    pub(crate) volume_curve: Option<Arc<Vec<f32>>>,
    pub(crate) volume_curve_frame_period_ms: f64,

    /// Optional pan curve, applied per frame to left/right (audio callback / mixdown).
    pub(crate) pan_curve: Option<Arc<Vec<f32>>>,
    pub(crate) pan_curve_frame_period_ms: f64,

    /// Optional dynamics (DYN) target level curve; with `dyn_orig_curve` it yields the per-frame
    /// gain target/original (see `common_params::compute_dyn_gain`). Sentinels are resolved
    /// before entering the engine (`resolve_dyn_sentinels_for_audio`); see the design notes.
    pub(crate) dyn_curve: Option<Arc<Vec<f32>>>,
    /// Original-level baseline (track-level derived data). Missing (None / empty): DYN gain is 1.0.
    pub(crate) dyn_orig_curve: Option<Arc<Vec<f32>>>,
    pub(crate) dyn_curve_frame_period_ms: f64,

    /// Whether the clip needs pitch synthesis.
    /// - true: synthesis needed; if `rendered_pcm` is None it stays silent until rendered.
    /// - false: no synthesis; plays the source PCM directly.
    pub(crate) needs_synthesis: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct EngineSnapshot {
    pub(crate) sample_rate: u32,
    pub(crate) duration_frames: u64,
    pub(crate) track_ids: Arc<Vec<String>>,
    pub(crate) clips: Arc<Vec<EngineClip>>,
    /// MIDI preview for editing reference only: added to the app's playback mix, not to export.
    pub(crate) midi_preview: Arc<hifishifter_kernel::midi_preview::MidiPreviewSchedule>,
}

impl EngineSnapshot {
    pub(crate) fn empty(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            duration_frames: 0,
            track_ids: Arc::new(vec![]),
            clips: Arc::new(vec![]),
            midi_preview: Arc::new(
                hifishifter_kernel::midi_preview::MidiPreviewSchedule::default(),
            ),
        }
    }
}

/// Transient gain frame during one drag. Absolute gains are stored per clip index so the audio
/// callback does one array index (no layer parsing, string lookup or ratio math on the RT
/// thread); `snapshot` is compared with `Arc::ptr_eq`, so a new snapshot invalidates old frames.
pub(crate) struct LiveGainFrame {
    pub(crate) snapshot: Arc<EngineSnapshot>,
    /// Length = snapshot.clips.len(); NaN = no override, use clip.gain.
    pub(crate) gains: Arc<Vec<f32>>,
    /// Resolved DYN target/baseline (an item/take change changes dyn_orig).
    pub(crate) dyn_curves: Arc<Vec<Option<Arc<AudioDynCurves>>>>,
    /// Fade override; None = use the clip's own fade.
    pub(crate) fades: Arc<Vec<Option<LiveFade>>>,
    /// Volume automation override; None = use clip.volume_curve.
    pub(crate) volume_curves: Arc<Vec<Option<Arc<LiveCurve>>>>,
}

impl LiveGainFrame {
    pub(crate) fn empty(snapshot: Arc<EngineSnapshot>) -> Self {
        Self {
            snapshot,
            gains: Arc::new(Vec::new()),
            dyn_curves: Arc::new(Vec::new()),
            fades: Arc::new(Vec::new()),
            volume_curves: Arc::new(Vec::new()),
        }
    }
}

#[derive(Clone)]
pub(crate) struct LiveFade {
    pub(crate) fade_in_frames: u64,
    pub(crate) fade_in_lut: Option<Arc<Vec<f32>>>,
    pub(crate) fade_out_frames: u64,
    pub(crate) fade_out_lut: Option<Arc<Vec<f32>>>,
}

#[derive(Clone)]
pub(crate) struct LiveCurve {
    pub(crate) curve: Arc<Vec<f32>>,
    pub(crate) frame_period_ms: f64,
}

/// RT-side 5 ms linear ramp state. Preallocated: the audio thread must not allocate, so
/// current/step/remaining are built once at stream creation up to MAX_LIVE_GAIN_CLIPS; beyond
/// that `enabled=false` and the target is used directly (no ramp rather than RT growth).
pub(crate) struct LiveGainRampState {
    pub(crate) current: Vec<f32>,
    pub(crate) step: Vec<f32>,
    pub(crate) remaining: Vec<u16>,
    pub(crate) snapshot_ptr: usize,
    pub(crate) enabled: bool,
}

impl Default for LiveGainRampState {
    fn default() -> Self {
        Self {
            current: vec![0.0; MAX_LIVE_GAIN_CLIPS],
            step: vec![0.0; MAX_LIVE_GAIN_CLIPS],
            remaining: vec![0; MAX_LIVE_GAIN_CLIPS],
            snapshot_ptr: 0,
            enabled: true,
        }
    }
}
