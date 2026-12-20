//! Thin wrapper that hands a `TimelineState` to the main offline kernel for rendering.
//!
//! Single entry point for "render a range with the main kernel": callers never build
//! `MixdownOptions` or pick a stretch algorithm themselves.

use hifishifter_kernel::encode::OutputSpec;
use hifishifter_kernel::mixdown::{render_mixdown_interleaved, MixdownOptions, QualityPreset};
use hifishifter_kernel::state::TimelineState;

pub(crate) mod admission;
pub(crate) mod click;
pub(crate) mod crossfade;
pub mod document;
pub mod extension;
pub(crate) mod input;
/// Document-level cache of interleaved source views (N renderers share one source).
pub(crate) mod interleaved;
pub(crate) mod link;
pub(crate) mod ownership;
/// Undo log for parameter edits (the host does not keep our curves; the plugin does).
pub(crate) mod param_history;
pub(crate) mod preparation;
pub mod snapshot;
pub(crate) mod source;
pub(crate) mod source_reads;
pub(crate) mod transport;

/// One offline render result.
#[derive(Debug, Clone)]
pub struct RenderedAudio {
    /// Output sample rate.
    pub sample_rate: u32,
    /// Output channel count.
    pub channels: u16,
    /// Interleaved f32 samples.
    pub samples: Vec<f32>,
}

impl RenderedAudio {
    /// Splits the interleaved samples into one `Vec` per channel.
    pub fn deinterleave(&self) -> Vec<Vec<f32>> {
        let channels = self.channels.max(1) as usize;
        let mut planes = vec![Vec::with_capacity(self.samples.len() / channels); channels];
        for frame in self.samples.chunks_exact(channels) {
            for (plane, sample) in planes.iter_mut().zip(frame) {
                plane.push(*sample);
            }
        }
        planes
    }
}

/// Renders `[start_sec, end_sec)` to interleaved f32 with the main kernel.
///
/// No pitch edit (`apply_pitch_edit = false`). The stretch algorithm comes from the kernel's
/// `resolved_external_stretch_algorithm()`, the same source as `render/input.rs` and the
/// standalone app, because it is a user setting.
pub fn render_timeline(
    timeline: &TimelineState,
    sample_rate: u32,
    start_sec: f64,
    end_sec: f64,
) -> Result<RenderedAudio, String> {
    let options = MixdownOptions {
        sample_rate,
        start_sec,
        end_sec: Some(end_sec),
        stretch: hifishifter_kernel::time_stretch::resolved_external_stretch_algorithm(),
        apply_pitch_edit: false,
        output: OutputSpec::wav_32f(),
        quality_preset: QualityPreset::Realtime,
        cancel_flag: None,
        progress: None,
        cache_stats: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let (sample_rate, channels, _duration_sec, samples) =
        render_mixdown_interleaved(timeline, options)?;
    Ok(RenderedAudio {
        sample_rate,
        channels,
        samples,
    })
}
