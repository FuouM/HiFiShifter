//! VST3 shell adapter over the capture runtime: converts neutral capture shapes to render-side
//! types and dispatches commands (`commands.rs`).
//!
//! Design notes: docs/backend/hifishifter-plugin/capture/mod.md

pub(crate) mod commands;

use crate::render::snapshot::PlaybackSnapshot;
use hifishifter_ara::mapping::AraPlaybackRegion;
use hifishifter_capture::{CaptureRegion, CaptureTape};

/// [`CaptureTape`] to the render side's immutable playback snapshot (a pure field move; the
/// budget reservation travels with the data).
pub(crate) fn snapshot_from_tape(tape: CaptureTape) -> PlaybackSnapshot {
    PlaybackSnapshot {
        sample_rate: tape.sample_rate,
        origin_sample: tape.origin_sample,
        left: tape.left,
        right: tape.right,
        covered: tape.covered,
        _reservation: tape.reservation,
    }
}

/// Lets content probing read the published samples (see `hifishifter_capture::anchor_probe`).
/// Four fields suffice: origin, two planes and the coverage table.
impl hifishifter_capture::anchor_probe::TapeSamples for PlaybackSnapshot {
    fn origin(&self) -> i64 {
        self.origin_sample
    }

    fn left(&self) -> &[f32] {
        &self.left
    }

    fn right(&self) -> &[f32] {
        &self.right
    }

    fn covered(&self) -> &[std::ops::Range<i64>] {
        &self.covered
    }
}
/// Captured 1:1 regions to ARA-shaped playback regions; fields have identical semantics, so the
/// render entry's geometry validation need not fork for capture.
pub(crate) fn ara_regions(regions: Vec<CaptureRegion>) -> Vec<AraPlaybackRegion> {
    regions
        .into_iter()
        .map(|region| AraPlaybackRegion {
            name: region.name,
            audio_source_persistent_id: region.audio_source_persistent_id,
            audio_modification_persistent_id: region.audio_modification_persistent_id,
            region_sequence_index: region.region_sequence_index,
            sequence_model_ref: region.sequence_model_ref,
            start_in_modification_time: region.start_in_modification_time,
            duration_in_modification_time: region.duration_in_modification_time,
            start_in_playback_time: region.start_in_playback_time,
            duration_in_playback_time: region.duration_in_playback_time,
            is_timestretch_enabled: region.is_timestretch_enabled,
            has_content_based_fade_at_head: region.has_content_based_fade_at_head,
            has_content_based_fade_at_tail: region.has_content_based_fade_at_tail,
        })
        .collect()
}
