//! Unified renderer interfaces: [`Renderer`] decouples the synthesis chain from callers (register
//! new renderers in `mod.rs`); the higher-level [`ClipProcessor`] wraps the whole chain (pitch
//! synthesis + time stretching + all vocoder parameter curves).

use crate::state::SynthPipelineKind;
use std::collections::HashMap;

/// Processing context handed to a renderer (borrowed, zero-copy).
pub struct RenderContext<'a> {
    pub mono_pcm: &'a [f32],
    /// Channel of this PCM (0 = equivalent mono / L plane, 1 = R plane); part of the per-segment
    /// inference cache key (see [`ClipProcessContext::channel_index`]).
    pub channel_index: u16,
    pub sample_rate: u32,
    /// Start time of the current segment on the timeline (seconds).
    pub seg_start_sec: f64,
    /// End time of the current segment on the timeline (seconds).
    pub seg_end_sec: f64,
    /// Owning clip start on the timeline (seconds).
    pub clip_start_sec: f64,
    pub frame_period_ms: f64,
    /// pitch_edit curve (absolute MIDI; 0 = no edit).
    pub pitch_edit: &'a [f32],
    pub clip_midi: &'a [f32],
    pub clip_id: &'a str,
    /// Static parameters of this track (incl. switches like `breath_enabled`). Must be part of
    /// the inference cache key: `breath_enabled` decides whether the vocoder gets raw audio or
    /// the HNSEP harmonic stem, with identical curves. See
    /// [`crate::synth_clip_cache::compute_param_hash`].
    pub extra_params: &'a HashMap<String, f64>,
}

#[derive(Debug, Clone)]
pub struct RendererCapabilities {
    pub supports_realtime: bool,
    pub prefers_prerender: bool,
    /// Maximum supported pitch shift in semitones.
    pub max_pitch_shift_semitones: f64,
}

impl Default for RendererCapabilities {
    fn default() -> Self {
        Self {
            supports_realtime: false,
            prefers_prerender: true,
            max_pitch_shift_semitones: 24.0,
        }
    }
}

/// Renderer plugin interface (like OpenUtau's IRenderer). Implementors must be `Send + Sync`.
pub trait Renderer: Send + Sync {
    fn id(&self) -> &str;

    fn display_name(&self) -> &str;

    fn kind(&self) -> SynthPipelineKind;

    fn is_available(&self) -> bool;

    fn render(&self, ctx: &RenderContext<'_>) -> Result<Vec<f32>, String>;

    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities::default()
    }
}

/// Whole-chain processing context handed to a `ClipProcessor` (zero-copy borrow).
pub struct ClipProcessContext<'a> {
    pub mono_pcm: &'a [f32],
    /// Channel of this PCM (0 = equivalent mono / L plane, 1 = R plane). With per-channel fan-out
    /// the processor is called several times per clip; internal cache keys must include this value
    /// or the second channel would hit the first channel's result.
    pub channel_index: u16,
    pub sample_rate: u32,
    /// Source content fingerprint (head+tail+size) for internal cache keys (same clip_id and
    /// length, different source).
    pub source_fingerprint: Option<u64>,
    /// Clip start on the timeline (seconds).
    pub clip_start_sec: f64,
    /// Start of the segment being processed on the timeline (seconds).
    pub seg_start_sec: f64,
    /// End of the segment being processed on the timeline (seconds).
    pub seg_end_sec: f64,
    /// Vocoder frame period (ms).
    pub frame_period_ms: f64,
    pub pitch_edit: &'a [f32],
    pub clip_midi: &'a [f32],
    /// Playback rate (time-stretch ratio, 1.0 = none).
    pub playback_rate: f64,
    /// Output frame count (after playback_rate); only the vslib processor consumes it.
    pub out_frames: usize,
    pub clip_id: &'a str,
    /// Vocoder automation curves by `ParamDescriptor::id`; a missing key means the default.
    pub extra_curves: &'a HashMap<String, Vec<f32>>,
    /// Vocoder static parameters by `ParamDescriptor::id` (`StaticEnum` integer stored as f64).
    pub extra_params: &'a HashMap<String, f64>,
}

#[derive(Debug, Clone, Default)]
pub struct ProcessorCapabilities {
    /// Whether `playback_rate` is handled natively (true: the compat layer skips Signalsmith).
    pub handles_time_stretch: bool,
    pub supports_formant: bool,
    pub supports_breathiness: bool,
}

#[derive(Debug, Clone)]
pub enum ParamKind {
    AutomationCurve {
        /// Unit string, e.g. "cents", "x", "".
        unit: &'static str,
        default_value: f32,
        min_value: f32,
        max_value: f32,
    },
    /// Static enum shown as a button group, stored in `extra_params`.
    StaticEnum {
        options: &'static [(&'static str, i32)],
        default_value: i32,
    },
}

/// Vocoder parameter descriptor (static lifetime; `param_descriptors()` returns `&'static [Self]`).
#[derive(Debug, Clone)]
pub struct ParamDescriptor {
    /// Also the HashMap key of `extra_curves` / `extra_params`.
    pub id: &'static str,
    pub display_name: &'static str,
    pub group: &'static str,
    pub kind: ParamKind,
}

/// Whole-chain synthesis plugin interface. One `process()` call covers pitch synthesis, time
/// stretching (native or the Signalsmith Stretch stage) and all vocoder parameter curves
/// (formant, breath, ...). Implementors must be `Send + Sync`.
pub trait ClipProcessor: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    fn is_available(&self) -> bool;
    fn capabilities(&self) -> ProcessorCapabilities {
        ProcessorCapabilities::default()
    }
    fn param_descriptors(&self) -> Vec<ParamDescriptor> {
        vec![]
    }
    fn process(&self, ctx: &ClipProcessContext<'_>) -> Result<Vec<f32>, String>;
}
