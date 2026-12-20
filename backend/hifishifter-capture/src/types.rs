//! Neutral data shapes the capture runtime hands to the format shells.
//!
//! VST3 `SourcePcm` is a type alias of [`CapturePcm`]; its `PlaybackSnapshot` converts one to
//! one from [`CaptureTape`], adding only a memory budget reservation.

use std::ops::Range;

/// Source PCM of one material (one tape per take, segments joined end to end in recording
/// order).
#[derive(Debug)]
pub struct CapturePcm {
    /// Sample rate of the material itself.
    pub sample_rate: u32,
    /// Channel planes (1 or 2).
    pub planes: Vec<Vec<f32>>,
    /// Version (= take id): downstream uses it to tell whether the source changed.
    pub version: u64,
    /// Frames that were really recorded (source frame domain, ascending, non-overlapping).
    /// Empty = all.
    pub covered: Vec<Range<usize>>,
    /// Memory budget reservation: released with the data, never accounted separately.
    pub _reservation: Option<hifishifter_plugin_core::budget::Reservation>,
}

/// Raw tape: captured samples laid out by project frame for the render publisher. It is not
/// the render snapshot itself (the publisher lives in the VST3 crate); the format shell wraps it.
#[derive(Debug)]
pub struct CaptureTape {
    /// Output sample rate.
    pub sample_rate: u32,
    /// Project frame of the first sample.
    pub origin_sample: i64,
    /// Left plane.
    pub left: Vec<f32>,
    /// Right plane; empty = same as the left plane (storage form of mono material).
    pub right: Vec<f32>,
    /// Project frame ranges that really belong to us (ascending, non-overlapping). Empty = all.
    pub covered: Vec<Range<i64>>,
    /// Memory budget reservation.
    pub reservation: Option<hifishifter_plugin_core::budget::Reservation>,
}

impl CaptureTape {
    /// Merges the planes into one when they are bit-identical and returns the spare budget.
    ///
    /// Returns `true` if merged. Same semantics as the render-side snapshot merge: signed zero
    /// and real stereo are never merged (`-0.0` and `0.0` differ in bits).
    pub fn compact_mono(&mut self) -> bool {
        if self.right.is_empty() {
            return false;
        }
        if self.left.len() != self.right.len() {
            return false;
        }
        if !self
            .left
            .iter()
            .zip(&self.right)
            .all(|(left, right)| left.to_bits() == right.to_bits())
        {
            return false;
        }
        let Some(bytes) = self.right.len().checked_mul(4) else {
            return false;
        };
        let refund = match &mut self.reservation {
            Some(reservation) => reservation.split_off(bytes),
            None => None,
        };
        drop(std::mem::take(&mut self.right));
        drop(refund);
        true
    }
}

/// A 1:1 playback region synthesized from the timeline (no stretch, no fade). It uses the ARA
/// region shape so the downstream render path does not fork for capture.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureRegion {
    /// Clip name.
    pub name: Option<String>,
    /// Source id (key of `CapturePcm`).
    pub audio_source_persistent_id: String,
    /// Id that owns the in-material offset (capture uses the clip id).
    pub audio_modification_persistent_id: String,
    /// Sequence index.
    pub region_sequence_index: Option<usize>,
    /// Host sequence owning this region (none for capture, always `None`).
    pub sequence_model_ref: Option<u64>,
    /// Start within the source (seconds).
    pub start_in_modification_time: f64,
    /// Length within the source (seconds).
    pub duration_in_modification_time: f64,
    /// Playback start (seconds).
    pub start_in_playback_time: f64,
    /// Playback length (seconds).
    pub duration_in_playback_time: f64,
    /// Whether time stretch is enabled (always `false` for capture).
    pub is_timestretch_enabled: bool,
    /// Whether the head has a content-based fade.
    pub has_content_based_fade_at_head: bool,
    /// Whether the tail has a content-based fade.
    pub has_content_based_fade_at_tail: bool,
}
