//! Pitch and level analysis of a stored source with the kernel's chunked analyser.

use crate::SourceStore;
use hifishifter_kernel::mixdown::MixdownPcm;
use hifishifter_kernel::pitch_analysis::clip_analysis::{
    analyze_source_pitch_and_level, ClipPitchAnalysis,
};
use hifishifter_kernel::streaming_pitch::SampleSource;

/// The analyser drops what it has read, so it gets the source in pieces.
const BLOCK_FRAMES: usize = 65_536;

struct Stored<'a>(&'a MixdownPcm);

impl SampleSource for Stored<'_> {
    fn for_each_block(
        &mut self,
        on_block: &mut dyn FnMut(&[f32], u32, u16) -> Result<(), String>,
    ) -> Result<(), String> {
        let pcm = self.0;
        pcm.samples
            .chunks(BLOCK_FRAMES * usize::from(pcm.channels))
            .try_for_each(|block| on_block(block, pcm.sample_rate, pcm.channels))
    }
}

/// Safe core of `hfs_analyze`.
pub fn analyze(
    store: &SourceStore,
    id: &str,
    frame_period_ms: f64,
) -> Result<ClipPitchAnalysis, String> {
    if !(frame_period_ms.is_finite() && frame_period_ms > 0.0) {
        return Err("invalid frame period".to_string());
    }
    let pcm = store
        .get(id)
        .ok_or_else(|| format!("the source is not stored: {id}"))?;
    analyze_source_pitch_and_level(&mut Stored(pcm), frame_period_ms)
}
