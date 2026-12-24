//! Document-level cache of source windows: N renderers rendering the same range of one
//! source share a single copy.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/interleaved.md

use super::source::{source_content_stamp, SourcePcm};
use hifishifter_plugin_core::sync::MutexExt;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Once the owning document is closed no render may repopulate this table.
    /// Closing clears it before the editor actor/render threads are joined; a
    /// render that already passed its cancellation check can otherwise insert a
    /// fresh full-source view after that clear and keep its PCM reservation
    /// alive for as long as the document value is retained.
    closed: AtomicBool,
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
        if self.closed.load(Ordering::Acquire) {
            return Err("document closed".into());
        }
        if let Some(hit) = self.views.lock_or_recover().get(id) {
            if hit.covers(pcm, &want) {
                return Ok(Arc::clone(hit));
            }
        }
        let built = Arc::new(InterleavedSource::extract(pcm, want.clone())?);
        let mut slot = self.views.lock_or_recover();
        if self.closed.load(Ordering::Acquire) {
            return Err("document closed".into());
        }
        if let Some(existing) = slot.get(id) {
            if existing.covers(pcm, &want) {
                // Someone else got there first: use theirs; our `built` drop releases its quota.
                return Ok(Arc::clone(existing));
            }
        }
        slot.insert(id.to_owned(), Arc::clone(&built));
        Ok(built)
    }

    /// Close this cache for good and release every cached window. Called while
    /// closing a document, before its editor actor and render threads are joined.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.views.lock_or_recover().clear();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_cache_cannot_be_repopulated_by_a_late_render() {
        let cache = InterleavedCache::default();
        let pcm = Arc::new(SourcePcm {
            sample_rate: 44100,
            planes: vec![vec![0.0; 8]],
            version: 1,
            covered: Vec::new(),
            _reservation: None,
        });
        let held = cache.view("source", &pcm, 0..8).unwrap();
        assert_eq!(cache.readout().0, 1);
        cache.close();
        assert_eq!(cache.readout(), (0, 0));
        drop(held);
        assert!(
            cache.view("source", &pcm, 0..8).is_err(),
            "a document closed mid-render must reject the late window insertion"
        );
    }
}
