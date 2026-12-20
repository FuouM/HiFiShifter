//! Document-level cache of source windows: N renderers rendering the same range of one
//! source share a single copy.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/interleaved.md

use super::source::{source_content_stamp, SourcePcm};
use hifishifter_plugin_core::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex};

/// A **window** of one source: same generation as `SourcePcm`, covering
/// `[origin_frame, origin_frame + frames)`.
pub(crate) struct InterleavedSource {
    /// Content generation, same origin as `SourcePcm.version`.
    pub version: u64,
    /// Content stamp (same implementation as `SourcePcm`): catches in-place rewrites that
    /// keep the generation.
    pub stamp: u64,
    pub sample_rate: u32,
    pub channels: u16,
    /// Total frames of the media (**not** of this window); `mixdown.rs` derives `total_sec`
    /// and the loop wrap modulus from it.
    pub total_frames: usize,
    /// Source frame index of this window's first sample.
    pub origin_frame: usize,
    pub samples: Arc<Vec<f32>>,
    /// Budget reservation for this copy; released with the entry.
    _reservation: hifishifter_plugin_core::budget::Reservation,
}

impl InterleavedSource {
    fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }

    /// Planar view range -> interleaved copy (the **only** copy point).
    fn extract(pcm: &SourcePcm, want: Range<usize>) -> Result<Self, String> {
        let channels = pcm.planes.len();
        if channels == 0 {
            return Err("source PCM has no channel planes".into());
        }
        let total_frames = pcm.planes[0].len();
        if pcm.planes.iter().any(|plane| plane.len() != total_frames) {
            return Err("source PCM planes disagree on length".into());
        }
        if want.start >= want.end || want.end > total_frames {
            return Err(format!(
                "source PCM window [{}, {}) is outside the media ({} frames)",
                want.start, want.end, total_frames
            ));
        }
        let frames = want.end - want.start;
        let total = frames
            .checked_mul(channels)
            .ok_or("source PCM size overflow")?;
        let bytes = total.checked_mul(4).ok_or("source PCM size overflow")?;
        let reservation = hifishifter_plugin_core::budget::global_budget()
            .reserve(bytes)
            .ok_or_else(|| {
                format!(
                    "source PCM budget exceeded: required={bytes} used={} limit={}",
                    hifishifter_plugin_core::budget::global_budget().used(),
                    hifishifter_plugin_core::budget::global_budget().limit()
                )
            })?;
        let mut samples = Vec::with_capacity(total);
        for frame in want.clone() {
            for plane in &pcm.planes {
                samples.push(plane[frame]);
            }
        }
        Ok(Self {
            version: pcm.version,
            stamp: source_content_stamp(pcm),
            sample_rate: pcm.sample_rate,
            channels: channels as u16,
            total_frames,
            origin_frame: want.start,
            samples: Arc::new(samples),
            _reservation: reservation,
        })
    }

    /// Whether this entry can serve `want`: same content generation and it covers the range.
    ///
    /// Judged by version + stamp + geometry, never per-sample (that would make every hit an
    /// O(n) scan). An entry shorter than the request is rebuilt; a longer one is shared as is.
    fn covers(&self, pcm: &SourcePcm, want: &Range<usize>) -> bool {
        self.version == pcm.version
            && self.stamp == source_content_stamp(pcm)
            && self.sample_rate == pcm.sample_rate
            && usize::from(self.channels) == pcm.planes.len()
            && self.total_frames == pcm.planes.first().map_or(0, Vec::len)
            && self.origin_frame <= want.start
            && want.end <= self.origin_frame + self.frames()
    }
}

/// One document's table of source windows.
#[derive(Default)]
pub(crate) struct InterleavedCache {
    views: Mutex<HashMap<String, Arc<InterleavedSource>>>,
}

impl InterleavedCache {
    /// Returns (building if needed) a window of the source that covers `want`.
    ///
    /// The build runs outside the lock; the first writer wins under the lock (a rare extra copy
    /// is dropped and its reservation returned). Do not move the build into the lock.
    pub(crate) fn view(
        &self,
        id: &str,
        pcm: &Arc<SourcePcm>,
        want: Range<usize>,
    ) -> Result<Arc<InterleavedSource>, String> {
        if let Some(hit) = self.views.lock_or_recover().get(id) {
            if hit.covers(pcm, &want) {
                return Ok(Arc::clone(hit));
            }
        }
        let built = Arc::new(InterleavedSource::extract(pcm, want.clone())?);
        let mut slot = self.views.lock_or_recover();
        if let Some(existing) = slot.get(id) {
            if existing.covers(pcm, &want) {
                // Someone else got there first: use theirs; our `built` drop releases its quota.
                return Ok(Arc::clone(existing));
            }
        }
        slot.insert(id.to_owned(), Arc::clone(&built));
        Ok(built)
    }

    /// Keeps only the sources in `keep` (on document change / source reclaim).
    pub(crate) fn prune(&self, keep: &HashSet<String>) {
        self.views
            .lock_or_recover()
            .retain(|id, _| keep.contains(id));
    }

    /// Cached entry count and total bytes (diagnostics).
    pub(crate) fn readout(&self) -> (usize, usize) {
        let views = self.views.lock_or_recover();
        (
            views.len(),
            views
                .values()
                .map(|view| view.samples.len() * 4)
                .sum::<usize>(),
        )
    }
}
