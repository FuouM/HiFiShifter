//! Immutable playback snapshots; real-time readers only enter an atomic read region and retired
//! buffers are reclaimed by the non-real-time publishing thread.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/snapshot.md

use super::source::SourcePcm;
use hifishifter_ara::mapping::AraPlaybackRegion;
use hifishifter_plugin_core::sync::MutexExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Spin limit for `reclaim` waiting for `registering` to reach zero (see
/// [`SnapshotPublisher::reclaim`]). Non-real-time threads only.
const RECLAIM_SPIN_LIMIT: u32 = 4096;

#[derive(Debug)]
pub struct PlaybackSnapshot {
    pub sample_rate: u32,
    pub origin_sample: i64,
    pub left: Vec<f32>,
    /// After the worker verifies bit-identical planes the right plane may be dropped; an empty
    /// right plane means "read the left plane", not right-side silence.
    pub right: Vec<f32>,
    /// Host-frame ranges this snapshot **really recorded/rendered** (ascending, disjoint).
    /// **Empty = the whole snapshot counts as covered** (ARA path and legacy tests).
    pub covered: Vec<std::ops::Range<i64>>,
    pub _reservation: Option<hifishifter_plugin_core::budget::Reservation>,
}

impl PlaybackSnapshot {
    /// Non-real-time preparation/publish threads only. Truly stereo planes, and planes that
    /// differ in signed zero, are never merged.
    pub fn compact_mono(&mut self) -> Result<(), SnapshotError> {
        if self.right.is_empty() {
            return Ok(());
        }
        if self.left.len() != self.right.len() {
            return Err(SnapshotError::InvalidGeometry);
        }
        if !self
            .left
            .iter()
            .zip(&self.right)
            .all(|(left, right)| left.to_bits() == right.to_bits())
        {
            return Ok(());
        }
        let bytes = self
            .right
            .len()
            .checked_mul(4)
            .ok_or(SnapshotError::BudgetExceeded)?;
        let refund = match &mut self._reservation {
            Some(reservation) => Some(
                reservation
                    .split_off(bytes)
                    .ok_or(SnapshotError::BudgetExceeded)?,
            ),
            None => None,
        };
        drop(std::mem::take(&mut self.right));
        drop(refund);
        Ok(())
    }
    /// Content fingerprint: depends only on sample rate, origin and sample values, **not** on
    /// how often it was published (samples up to 65536 points; cost independent of length).
    fn content_fingerprint(&self) -> u64 {
        fn fold(hash: &mut u64, value: u64) {
            *hash ^= value;
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        fold(&mut hash, u64::from(self.sample_rate));
        fold(&mut hash, self.origin_sample as u64);
        fold(&mut hash, self.left.len() as u64);
        fold(&mut hash, self.right.len() as u64);
        let len = self.left.len().max(self.right.len());
        let step = (len / 65_536).max(1);
        let mut index = 0;
        while index < len {
            if let Some(value) = self.left.get(index) {
                fold(&mut hash, u64::from(value.to_bits()));
            }
            if let Some(value) = self.right.get(index) {
                fold(&mut hash, u64::from(value.to_bits()));
            }
            index += step;
        }
        hash
    }
    fn storage_bytes(&self) -> Option<usize> {
        self.left
            .len()
            .checked_add(self.right.len())?
            .checked_mul(4)
    }
}

/// **Coverage reading** of one layered copy: how many frames of the block are not ours and
/// whether the host input had signal there. Reported by the mix loop, the only place that knows
/// which frame belongs to the snapshot.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LayeredProbe {
    /// Frames **not ours** in this block (uncovered, or no snapshot at all).
    pub uncovered: usize,
    /// Host input peak over those frames; `None` = no uncovered frames.
    pub input_peak: Option<f32>,
    /// Whether a coverage edge (covered <-> uncovered flip) falls inside this block.
    pub edge: bool,
}

impl LayeredProbe {
    pub(crate) fn merge(&mut self, other: Self) {
        self.uncovered = self.uncovered.saturating_add(other.uncovered);
        self.edge |= other.edge;
        self.input_peak = match (self.input_peak, other.input_peak) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
}

#[derive(Debug, PartialEq)]
pub enum SnapshotError {
    InvalidGeometry,
    MissingSource,
    UnsupportedTransform,
    BudgetExceeded,
}

pub(crate) fn validate_regions(
    regions: &[AraPlaybackRegion],
    sources: &HashMap<String, Arc<SourcePcm>>,
    sample_rate: u32,
    allow_stretch: bool,
) -> Result<(i64, usize), SnapshotError> {
    validate_regions_with_fades(regions, sources, sample_rate, allow_stretch, false)
}
pub(crate) fn validate_regions_with_fades(
    regions: &[AraPlaybackRegion],
    sources: &HashMap<String, Arc<SourcePcm>>,
    sample_rate: u32,
    allow_stretch: bool,
    allow_fades: bool,
) -> Result<(i64, usize), SnapshotError> {
    if sample_rate == 0 {
        return Err(SnapshotError::InvalidGeometry);
    }
    let mut origin = i64::MAX;
    let mut end = i64::MIN;
    for region in regions {
        let geometry = [
            region.start_in_modification_time,
            region.duration_in_modification_time,
            region.start_in_playback_time,
            region.duration_in_playback_time,
        ];
        if geometry.iter().any(|value| !value.is_finite())
            || region.start_in_modification_time < 0.0
            || region.duration_in_modification_time <= 0.0
            || region.duration_in_playback_time <= 0.0
        {
            return Err(SnapshotError::InvalidGeometry);
        }
        if (!allow_stretch
            && (region.duration_in_modification_time - region.duration_in_playback_time).abs()
                > 1e-9)
            || !allow_fades
                && (region.has_content_based_fade_at_head || region.has_content_based_fade_at_tail)
        {
            return Err(SnapshotError::UnsupportedTransform);
        }
        let source = sources
            .get(&region.audio_source_persistent_id)
            .ok_or(SnapshotError::MissingSource)?;
        if source.sample_rate == 0
            || !(1..=2).contains(&source.planes.len())
            || source.planes[0].is_empty()
            || source
                .planes
                .iter()
                .any(|plane| plane.len() != source.planes[0].len())
        {
            return Err(SnapshotError::InvalidGeometry);
        }
        let start = region.start_in_playback_time * sample_rate as f64;
        let stop =
            (region.start_in_playback_time + region.duration_in_playback_time) * sample_rate as f64;
        if start.abs() >= i64::MAX as f64 || stop.abs() >= i64::MAX as f64 {
            return Err(SnapshotError::InvalidGeometry);
        }
        origin = origin.min(start.round() as i64);
        end = end.max(stop.round() as i64);
    }
    if regions.is_empty() {
        return Ok((0, 0));
    }
    let frames = end
        .checked_sub(origin)
        .and_then(|span| usize::try_from(span).ok())
        .ok_or(SnapshotError::BudgetExceeded)?;
    if frames
        .checked_mul(8)
        .is_none_or(|bytes| bytes > hifishifter_plugin_core::budget::global_budget().limit())
    {
        return Err(SnapshotError::BudgetExceeded);
    }
    Ok((origin, frames))
}

/// Plain/trimmed PCM mixing must not pass resampling off as pitch-preserving stretch; that is
/// the kernel pipeline's job.
///
/// `project_rate` converts the host's modification-time unit (project-rate seconds) to source
/// samples; `None` reads host units directly and is used only without kernel rendering.
pub(crate) fn mix_plain_regions(
    regions: &[AraPlaybackRegion],
    sources: &HashMap<String, Arc<SourcePcm>>,
    sample_rate: u32,
    project_rate: Option<f64>,
) -> Result<PlaybackSnapshot, SnapshotError> {
    let (origin, frames) = validate_regions(regions, sources, sample_rate, false)?;
    if regions.is_empty() {
        return Ok(PlaybackSnapshot {
            sample_rate,
            origin_sample: 0,
            left: vec![],
            right: vec![],
            covered: Vec::new(),
            _reservation: None,
        });
    }
    let reservation = hifishifter_plugin_core::budget::global_budget()
        .reserve(frames * 8)
        .ok_or(SnapshotError::BudgetExceeded)?;
    let mut snapshot = PlaybackSnapshot {
        sample_rate,
        origin_sample: origin,
        left: vec![0.0; frames],
        right: vec![0.0; frames],
        covered: Vec::new(),
        _reservation: Some(reservation),
    };
    for region in regions {
        let source = &sources[&region.audio_source_persistent_id];
        let rate = match project_rate {
            Some(rate) if rate.is_finite() && rate > 0.0 && source.sample_rate > 0 => {
                (source.sample_rate as f64 / rate).max(0.0)
            }
            _ => source.sample_rate as f64,
        };
        let begin = (region.start_in_playback_time * sample_rate as f64).round() as i64;
        let finish = ((region.start_in_playback_time + region.duration_in_playback_time)
            * sample_rate as f64)
            .round() as i64;
        for sample in begin..finish {
            let position = (region.start_in_modification_time + sample as f64 / sample_rate as f64
                - region.start_in_playback_time)
                * rate;
            let index = position.max(0.0).floor() as usize;
            let fraction = (position - index as f64) as f32;
            let output = (sample - origin) as usize;
            for (channel, target) in [&mut snapshot.left, &mut snapshot.right]
                .into_iter()
                .enumerate()
            {
                let plane = &source.planes[channel.min(source.planes.len() - 1)];
                // Past the source end write silence, not the repeated last sample (that would be
                // a DC run that clicks or hums); ARA defines reads past the end as silence.
                if index >= plane.len() {
                    continue;
                }
                let first = index;
                let second = (first + 1).min(plane.len() - 1);
                target[output] += plane[first] + (plane[second] - plane[first]) * fraction;
            }
        }
    }
    Ok(snapshot)
}

/// A published snapshot + **its own** reader count. Per-snapshot counting is required so a
/// retired snapshot can be reclaimed once its own readers are gone (see the design notes).
struct RetainedSnapshot {
    readers: AtomicUsize,
    snapshot: Arc<PlaybackSnapshot>,
}

pub struct SnapshotPublisher {
    retained: Mutex<(Vec<Box<RetainedSnapshot>>, usize)>,
    current: AtomicPtr<RetainedSnapshot>,
    /// Readers currently between "load current pointer" and "register on that snapshot".
    /// `reclaim` only frees when this is 0; the window is a few instructions.
    registering: AtomicUsize,
    limit: usize,
    pub misses: AtomicU64,
    pub past_end: AtomicU64,
    generation: AtomicU64,
    /// Project sample position last requested by the audio thread (`i64::MIN` = never). One
    /// relaxed store on the audio thread; the session actor does the judging.
    last_sample: AtomicI64,
    content: AtomicU64,
}
impl Default for SnapshotPublisher {
    fn default() -> Self {
        Self::new(hifishifter_plugin_core::budget::global_budget().limit())
    }
}

impl SnapshotPublisher {
    /// Bounded read of the currently published PCM for IPC/diagnostics; no copy, no host call,
    /// never on the real-time callback. Test-only: its production consumer was removed, and
    /// non-test builds would fail `-D warnings` on dead code.
    #[cfg(test)]
    pub(crate) fn diagnose(&self, ranges: &[(String, f64, f64)]) -> serde_json::Value {
        let read = self.enter();
        // SAFETY: same read-region contract as copy_block; the snapshot registered by this read
        // region is not freed before return.
        let Some(snapshot) = read.snapshot() else {
            return serde_json::json!({"ready":false,"misses":self.misses.load(Ordering::Relaxed)});
        };
        let clips=ranges.iter().take(8).map(|(id,start,duration)| {
            let lo=((*start*snapshot.sample_rate as f64).round() as i64).checked_sub(snapshot.origin_sample);
            let frames=(*duration*snapshot.sample_rate as f64).round().max(0.).min(snapshot.sample_rate as f64*2.) as usize;
            let mut energy=0.;let mut peak=0_f32;let mut nonzero=0;let mut covered=0;
            for frame in 0..frames {
                let Some(index)=lo.and_then(|lo|lo.checked_add(frame as i64)).and_then(|n|usize::try_from(n).ok()) else {continue;};
                let Some(left)=snapshot.left.get(index) else {continue;};
                let right=snapshot.right.get(index).unwrap_or(left);covered+=1;
                peak=peak.max(left.abs()).max(right.abs());energy+=(*left as f64).powi(2)+(*right as f64).powi(2);
                if *left!=0.||*right!=0. {nonzero+=1;}
            }
            serde_json::json!({"clip_id":id,"covered_frames":covered,"inspected_frames":frames,"nonzero_frames":nonzero,
                "peak":peak,"rms":(energy/(covered.max(1)*2) as f64).sqrt()})
        }).collect::<Vec<_>>();
        serde_json::json!({"ready":true,"sample_rate":snapshot.sample_rate,"origin_sample":snapshot.origin_sample,
            "frames":snapshot.left.len(),"misses":self.misses.load(Ordering::Relaxed),"clips":clips})
    }
    pub fn is_ready(&self) -> bool {
        !self.current.load(Ordering::SeqCst).is_null()
    }
    pub fn has_capacity(&self, snapshot: &PlaybackSnapshot) -> bool {
        let mut retained = self.retained.lock_or_recover();
        self.reclaim(&mut retained);
        snapshot
            .storage_bytes()
            .and_then(|bytes| retained.1.checked_add(bytes))
            .is_some_and(|n| n <= self.limit)
    }
    pub fn new(limit: usize) -> Self {
        Self {
            retained: Mutex::new((Vec::new(), 0)),
            current: AtomicPtr::new(std::ptr::null_mut()),
            registering: AtomicUsize::new(0),
            limit,
            misses: AtomicU64::new(0),
            past_end: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            content: AtomicU64::new(0),
            last_sample: AtomicI64::new(i64::MIN),
        }
    }

    /// Project sample position (frames) last requested by the audio thread; `i64::MIN` = never.
    /// The `[click]` ledger needs frames to judge block adjacency; seconds are for humans.
    pub(crate) fn last_sample_position(&self) -> i64 {
        self.last_sample.load(Ordering::Relaxed)
    }
    pub(crate) fn last_sample_seconds(&self, rate: f64) -> Option<f64> {
        let sample = self.last_sample.load(Ordering::Relaxed);
        if sample == i64::MIN || !(rate.is_finite() && rate > 0.0) {
            return None;
        }
        Some(sample as f64 / rate)
    }
    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    pub(crate) fn content(&self) -> u64 {
        self.content.load(Ordering::Acquire)
    }
    pub fn publish(&self, mut snapshot: PlaybackSnapshot) -> Result<(), SnapshotError> {
        if (!snapshot.right.is_empty() && snapshot.left.len() != snapshot.right.len())
            || snapshot.sample_rate == 0
        {
            return Err(SnapshotError::InvalidGeometry);
        }
        snapshot.compact_mono()?;
        let content = snapshot.content_fingerprint();
        let bytes = snapshot
            .storage_bytes()
            .ok_or(SnapshotError::BudgetExceeded)?;
        let mut retained = self.retained.lock_or_recover();
        self.reclaim(&mut retained);
        let total = retained
            .1
            .checked_add(bytes)
            .filter(|total| *total <= self.limit)
            .ok_or(SnapshotError::BudgetExceeded)?;
        if snapshot._reservation.is_none() {
            snapshot._reservation = Some(
                hifishifter_plugin_core::budget::global_budget()
                    .reserve(bytes)
                    .ok_or(SnapshotError::BudgetExceeded)?,
            );
        }
        let mut entry = Box::new(RetainedSnapshot {
            readers: AtomicUsize::new(0),
            snapshot: Arc::new(snapshot),
        });
        let pointer = &mut *entry as *mut RetainedSnapshot;
        retained.0.push(entry);
        retained.1 = total;
        self.current.store(pointer, Ordering::SeqCst);
        self.content.store(content, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.reclaim(&mut retained);
        Ok(())
    }
    pub fn publish_shared(&self, snapshot: Arc<PlaybackSnapshot>) -> Result<(), SnapshotError> {
        if (!snapshot.right.is_empty() && snapshot.left.len() != snapshot.right.len())
            || snapshot.sample_rate == 0
        {
            return Err(SnapshotError::InvalidGeometry);
        }
        let content = snapshot.content_fingerprint();
        let bytes = snapshot
            .storage_bytes()
            .ok_or(SnapshotError::BudgetExceeded)?;
        let mut retained = self.retained.lock_or_recover();
        self.reclaim(&mut retained);
        let total = retained
            .1
            .checked_add(bytes)
            .filter(|total| *total <= self.limit)
            .ok_or(SnapshotError::BudgetExceeded)?;
        let mut entry = Box::new(RetainedSnapshot {
            readers: AtomicUsize::new(0),
            snapshot,
        });
        let pointer = &mut *entry as *mut RetainedSnapshot;
        retained.0.push(entry);
        retained.1 = total;
        self.current.store(pointer, Ordering::SeqCst);
        self.content.store(content, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.reclaim(&mut retained);
        Ok(())
    }
    /// Revocation only swaps the atomic pointer; storage is never freed on the audio thread.
    /// Call only when this instance will never render again; host-edit invalidation uses
    /// [`Self::invalidate_generation`], or a bound instance would write pure zeros.
    pub fn clear(&self) {
        self.current.store(std::ptr::null_mut(), Ordering::SeqCst);
        self.content.store(0, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Advances only the generation, **not** `current`: the revision gates compare generations
    /// to decide "is this snapshot current", and a host edit must invalidate that without
    /// revoking the audible snapshot (see the design notes).
    pub(crate) fn invalidate_generation(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
    /// Must hold the publish lock; non-real-time threads only. A retired snapshot is freed only
    /// when the readers that read **it** are gone (per-snapshot count zero). The wait for
    /// `registering` is bounded: on timeout return and leave reclaim to the next call (no
    /// blocking, no allocation, never frees a snapshot that still has readers).
    fn reclaim(&self, retained: &mut (Vec<Box<RetainedSnapshot>>, usize)) {
        let current = self.current.load(Ordering::SeqCst);
        let mut spins = 0u32;
        while self.registering.load(Ordering::SeqCst) != 0 {
            if spins >= RECLAIM_SPIN_LIMIT {
                return;
            }
            spins += 1;
            std::hint::spin_loop();
            if spins.is_multiple_of(64) {
                std::thread::yield_now();
            }
        }
        retained.0.retain(|entry| {
            std::ptr::eq(&**entry, current) || entry.readers.load(Ordering::SeqCst) != 0
        });
        // Unknown size keeps the old total instead of writing `usize::MAX`: `storage_bytes()` fails
        // only on `usize` overflow (impossible in practice), `unwrap` would poison the lock, and
        // `usize::MAX` would permanently reject every later publish.
        let total = retained.0.iter().try_fold(0usize, |total, entry| {
            entry
                .snapshot
                .storage_bytes()
                .and_then(|bytes| total.checked_add(bytes))
        });
        if let Some(total) = total {
            retained.1 = total;
        } else {
            log::warn!(
                "[ara] snapshot byte accounting is unknown (size overflow); keeping the previous total so publishing is not wedged permanently"
            );
        }
    }
    pub fn collect_retired(&self) {
        let mut retained = self.retained.lock_or_recover();
        self.reclaim(&mut retained);
    }
    /// Real-time guard: only adjusts counters; no allocation, no free, no mutex wait. Order: load
    /// the current pointer, then bump that snapshot's reader count, with `registering` marking
    /// the window between; `reclaim` frees only when it is 0.
    fn enter(&self) -> ReadSection {
        self.registering.fetch_add(1, Ordering::SeqCst);
        let pointer = self.current.load(Ordering::SeqCst);
        if !pointer.is_null() {
            // SAFETY: the pointer comes from a live Box in `retained`; it is not reclaimed while
            // `registering` is nonzero.
            unsafe { (*pointer).readers.fetch_add(1, Ordering::SeqCst) };
        }
        self.registering.fetch_sub(1, Ordering::SeqCst);
        ReadSection { snapshot: pointer }
    }
    /// Reads by absolute project sample time (seek/loop never use an accumulated playhead).
    ///
    /// Output shapes: 1 or 2 channels. Snapshots are always stereo; mono output takes the L/R
    /// **average**. Host rates other than the native 44.1/48k are linearly resampled (a degraded
    /// path, far better than silence; see the design notes).
    ///
    /// # Safety
    /// `output` is a validated f32 SDK buffer (1 or 2 channels); non-empty planes hold
    /// at least `frames` samples.
    pub unsafe fn copy_block(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        frames: usize,
    ) -> bool {
        // SAFETY: same as `copy_block_at`; the output offset is 0.
        unsafe { self.copy_block_at(sample, rate, output, 0, frames) }
    }

    /// Writes a snapshot range at `out_offset` of the output buffer (the second half of a block
    /// split at a loop boundary must not overwrite the first half).
    ///
    /// # Safety
    /// Non-empty output planes hold at least `out_offset + frames` writable samples.
    pub unsafe fn copy_block_at(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        out_offset: usize,
        frames: usize,
    ) -> bool {
        // Any channel count is accepted (5.1/7.1 buses, see `audio_abi::validate_bus`): only the
        // first two are written, the rest keep the silence from `clear_outputs` and are marked in
        // the silence mask; rejecting the bus would get the plugin kicked out.
        if output.num_channels == 0 {
            return false;
        }
        self.last_sample.store(sample, Ordering::Relaxed);
        let read_guard = self.enter();
        // SAFETY: the snapshot registered by this read region is not reclaimed while `read_guard`
        // lives (per-snapshot reader count is nonzero).
        let snapshot = read_guard.snapshot();
        if snapshot.is_none() {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        let declared = output.num_channels;
        let channels = declared.min(2);
        // Silence mask: start with all declared channels silent (channels 3..N are zeroed by
        // `clear_outputs`), then clear bits for nonzero writes. Never `1 << declared.min(64)`:
        // `1u64 << 64` panics in debug on the audio thread. All-silent is `u64::MAX`.
        let mut silence: u64 = if declared >= 64 {
            u64::MAX
        } else {
            (1_u64 << declared) - 1
        };
        let ratio = snapshot
            .map(|snapshot| snapshot.sample_rate as f64 / rate.max(1) as f64)
            .unwrap_or(1.0);
        let resampling = (ratio - 1.0).abs() > 1e-9;
        // T21: host frames and snapshot frames must be compared in the same domain: `sample` is a
        // host frame, `origin_sample` a snapshot frame. Convert to the snapshot domain first, same
        // as `copy_block_layered_at`; both functions must read the field the same way.
        let read = |channel: usize, offset: usize| -> f32 {
            snapshot
                .and_then(|snapshot| {
                    let global = sample.checked_add(offset as i64)?;
                    let position = global as f64 * ratio - snapshot.origin_sample as f64;
                    let at = |position: f64| -> Option<f32> {
                        if position < 0.0 {
                            return None;
                        }
                        let index = usize::try_from(position as u64).ok()?;
                        if channel == 0 || snapshot.right.is_empty() {
                            snapshot.left.get(index).copied()
                        } else {
                            snapshot.right.get(index).copied()
                        }
                    };
                    if !resampling {
                        return at(position);
                    }
                    let base = position.floor();
                    let frac = (position - base) as f32;
                    let a = at(base)?;
                    let b = at(base + 1.0).unwrap_or(a);
                    Some(a + (b - a) * frac)
                })
                .unwrap_or(0.0)
        };
        for channel in 0..channels {
            let plane = output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            for offset in 0..frames {
                let value = if channels == 1 {
                    (read(0, offset) + read(1, offset)) * 0.5
                } else {
                    read(channel, offset)
                };
                // SAFETY: the host provides at least out_offset + frames writable samples.
                unsafe { plane.add(out_offset + offset).write(value) };
                if value != 0.0 {
                    silence &= !(1 << channel);
                }
            }
        }
        output.set_silence_flags(silence);
        if let Some(snapshot) = snapshot {
            let last = (sample.saturating_add(frames as i64)) as f64 * ratio
                - snapshot.origin_sample as f64;
            if last > snapshot.left.len() as f64 {
                self.past_end.fetch_add(1, Ordering::Relaxed);
            }
        }
        snapshot.is_some()
    }

    /// Like [`Self::copy_block`], but frames **outside** the snapshot coverage take the input bus.
    /// "Silence inside the range" and "outside the range" must be told apart before writing, and
    /// the decision is per frame (blocks do not align with recordings). Without a snapshot the
    /// whole block is host input, never silence.
    ///
    /// # Safety
    /// Same as [`Self::copy_block`]; each non-empty slice in `planes` holds `frames` frames.
    #[allow(dead_code)]
    pub unsafe fn copy_block_layered(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        frames: usize,
        planes: &[Option<&[f32]>; 2],
    ) -> bool {
        // SAFETY: same as `copy_block_layered_at_probed`; input/output offsets are 0.
        unsafe {
            self.copy_block_layered_at_probed(
                sample,
                rate,
                output,
                0,
                frames,
                planes,
                0,
                &mut LayeredProbe::default(),
            )
        }
    }

    /// Offset version of [`Self::copy_block_layered`] (ignores the coverage reading).
    ///
    /// `out_offset` = where to write in the output; `input_offset` = where to start reading the
    /// input plane. For the second loop segment both equal the first segment's frame count.
    ///
    /// # Safety
    /// Same as [`Self::copy_block_layered_at_probed`].
    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn copy_block_layered_at(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        out_offset: usize,
        frames: usize,
        planes: &[Option<&[f32]>; 2],
        input_offset: usize,
    ) -> bool {
        // SAFETY: guaranteed by the caller (same as `copy_block_layered_at_probed`).
        unsafe {
            self.copy_block_layered_at_probed(
                sample,
                rate,
                output,
                out_offset,
                frames,
                planes,
                input_offset,
                &mut LayeredProbe::default(),
            )
        }
    }

    /// Offset version of [`Self::copy_block_layered`] that also writes the coverage reading into
    /// `probe`.
    ///
    /// `out_offset` = where to write in the output; `input_offset` = where to start reading the
    /// input plane. For the second loop segment both equal the first segment's frame count.
    ///
    /// # Safety
    /// Same as [`Self::copy_block_layered`], and each non-empty input plane holds at least
    /// `input_offset + frames` frames, each non-empty output plane `out_offset + frames` samples.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn copy_block_layered_at_probed(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        out_offset: usize,
        frames: usize,
        planes: &[Option<&[f32]>; 2],
        input_offset: usize,
        probe: &mut LayeredProbe,
    ) -> bool {
        if output.num_channels == 0 {
            return false;
        }
        self.last_sample.store(sample, Ordering::Relaxed);
        let read_guard = self.enter();
        // SAFETY: the snapshot registered by this read region is not reclaimed while `read_guard`
        // lives (per-snapshot reader count is nonzero).
        let snapshot = read_guard.snapshot();
        if snapshot.is_none() {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        let declared = output.num_channels;
        let channels = declared.min(2);
        let mut silence: u64 = if declared >= 64 {
            u64::MAX
        } else {
            (1_u64 << declared) - 1
        };
        let ratio = snapshot
            .map(|snapshot| snapshot.sample_rate as f64 / rate.max(1) as f64)
            .unwrap_or(1.0);
        let resampling = (ratio - 1.0).abs() > 1e-9;
        let input_channels = planes.iter().filter(|plane| plane.is_some()).count();
        let input_at = |channel: usize, offset: usize| -> Option<f32> {
            let index = if input_channels <= 1 { 0 } else { channel };
            planes
                .get(index)
                .copied()
                .flatten()
                .and_then(|plane| plane.get(input_offset + offset))
                .copied()
        };
        // Snapshot read and host input stay separate: the coverage boundary needs both at once to
        // crossfade. T21: convert the host frame to the snapshot frame first, then subtract the
        // snapshot's own origin; coverage and edge bands then all live in the snapshot domain
        // `[0, left.len())`.
        let snapshot_position = |offset: usize| -> Option<f64> {
            let global = sample.checked_add(offset as i64)?;
            let origin = snapshot?.origin_sample;
            Some(global as f64 * ratio - origin as f64)
        };
        let snapshot_at = |channel: usize, offset: usize| -> Option<f32> {
            let snapshot = snapshot?;
            let position = snapshot_position(offset)?;
            let at = |position: f64| -> Option<f32> {
                if position < 0.0 {
                    return None;
                }
                let index = usize::try_from(position as u64).ok()?;
                if channel == 0 || snapshot.right.is_empty() {
                    snapshot.left.get(index).copied()
                } else {
                    snapshot.right.get(index).copied()
                }
            };
            let inside = |position: f64| position >= 0.0 && position < snapshot.left.len() as f64;
            if !resampling {
                return inside(position).then(|| at(position).unwrap_or(0.0));
            }
            if !inside(position) {
                return None;
            }
            let base = position.floor();
            let frac = (position - base) as f32;
            let a = at(base).unwrap_or(0.0);
            let b = at(base + 1.0).unwrap_or(a);
            Some(a + (b - a) * frac)
        };
        // T-S1-2: coverage edges are computed in the snapshot frame domain, anchored on the real
        // first/last covered frame (not the snapshot start, which a start-up bridge hole can put
        // 0.4~0.7 s earlier), so the ramp lands on the "original -> processed" switch.
        let snapshot_frame = |offset: usize| -> i64 {
            let global = sample.saturating_add(offset as i64);
            (global as f64 * ratio).round() as i64
        };
        let (coverage_start, coverage_end) = snapshot.map_or((i64::MAX, i64::MIN), |snapshot| {
            let origin = snapshot.origin_sample;
            let mut start = origin;
            let mut end = origin.saturating_add(snapshot.left.len() as i64);
            if let (Some(first), Some(last)) = (snapshot.covered.first(), snapshot.covered.last()) {
                start = start.max(first.start);
                end = end.min(last.end);
            }
            (start, end)
        });
        // T16: the two edges use different widths and equal-power weights. The start edge switches
        // between uncorrelated signals (a linear mix dips -3.9 dB: a click) and may be 20 ms;
        // the end/internal edges stay 64 frames. The start edge is clamped to half the snapshot
        // length and the end edge to a quarter, so a stable middle section remains.
        let span = coverage_end.saturating_sub(coverage_start).max(0);
        let short = span <= SHORT_SNAPSHOT_FRAMES;
        let start_edge = COVERAGE_START_FADE_FRAMES.min(span / 2).max(1);
        let end_edge = COVERAGE_EDGE_FADE_FRAMES.min(span / 4).max(1);
        // T1: real coverage edges. Without coverage only the first/last edges exist; with it every
        // "uncovered -> covered" flip is an edge, and only "original -> processed" flips are
        // faded. Fixed stack buffer, not `Vec`: this is the audio thread, and `covered` has at most
        // `COVERAGE_SLOTS = 8` ranges, so at most 7 holes.
        const MAX_HOLES: usize = 8;
        let mut holes: [std::ops::Range<i64>; MAX_HOLES] = std::array::from_fn(|_| 0..0);
        let mut hole_count = 0_usize;
        if let Some(snapshot) = snapshot {
            for pair in snapshot.covered.windows(2) {
                let (left, right) = (&pair[0], &pair[1]);
                if left.end < right.start && hole_count < MAX_HOLES {
                    holes[hole_count] = left.end..right.start;
                    hole_count += 1;
                }
            }
        }
        let edge_gain = |position: i64| -> (f32, f32) {
            let start = start_edge;
            let end = end_edge;
            if coverage_start == i64::MAX {
                return (1.0, 0.0);
            }
            if short {
                // Snapshot shorter than two fade bands: no stable middle to keep, fading would
                // attenuate it all, so hard-cut. Affects only takes under 128 frames (2.7 ms at
                // 48 kHz), inaudible; adding a fade regressed the "replace only the recorded span"
                // contract (see the design notes).
                return if position >= coverage_start && position < coverage_end {
                    (0.0, 1.0)
                } else {
                    (1.0, 0.0)
                };
            }
            // Fade bands go inward, not across the boundary: there are no snapshot samples outside
            // coverage. Ramp from 0 at `coverage_start` to full at `+ start`, down to 0 at
            // `coverage_end`; outside is always (1, 0), pure host original.
            if position < coverage_start || position >= coverage_end {
                return (1.0, 0.0);
            }
            if position < coverage_start + start {
                let t = ((position - coverage_start) as f32 / start as f32).clamp(0.0, 1.0);
                return crate::render::crossfade::equal_power(t);
            }
            if position >= coverage_end - end {
                let t = ((coverage_end - position) as f32 / end as f32).clamp(0.0, 1.0);
                return crate::render::crossfade::equal_power(t);
            }
            // B4: both sides of a hole fade. The entry ramp sits **before** the hole (inside
            // coverage): pure processed at `hole.start - end`, pure original at `hole.start`.
            for hole in &holes[..hole_count] {
                let width = hole.end - hole.start;
                // T-A1-3: hole width picks the ramps. Wide holes (>= 2 bands) get one ramp per
                // side. Narrow holes (2 frames ~ 2 bands) use one U-shaped equal-power curve across
                // the hole (two ramps would overlap into a valley louder than a hard cut).
                // Holes of 1 frame or less are not faded.
                if width <= 1 {
                    continue;
                }
                if width >= end.saturating_mul(2) {
                    if position >= hole.end && position < hole.end + end {
                        let t = ((position - hole.end) as f32 / end as f32).clamp(0.0, 1.0);
                        return crate::render::crossfade::equal_power(t);
                    }
                    if position >= hole.start - end && position < hole.start {
                        let t = ((hole.start - position) as f32 / end as f32).clamp(0.0, 1.0);
                        return crate::render::crossfade::equal_power(t);
                    }
                } else {
                    let half = (end / 2).max(1);
                    let from = hole.start - half;
                    let to = hole.end + half;
                    if position >= from && position < to {
                        let span = (to - from).max(1) as f32;
                        let t = ((position - from) as f32 / span).clamp(0.0, 1.0);
                        let w = 1.0 - (t * std::f32::consts::PI).sin();
                        return (1.0 - w, w);
                    }
                }
            }
            (0.0, 1.0)
        };
        // T1: does this frame really belong to us? Uncovered => return the host original. Empty
        // `covered` = whole snapshot covered (ARA path and old fixtures unchanged).
        let is_covered = |frame: i64| -> bool {
            let Some(snapshot) = snapshot else {
                return false;
            };
            if snapshot.covered.is_empty() {
                return true;
            }
            let index = snapshot.covered.partition_point(|range| range.end <= frame);
            snapshot
                .covered
                .get(index)
                .is_some_and(|range| range.start <= frame)
        };
        let mix = |channel: usize, offset: usize| -> f32 {
            let old = input_at(channel, offset).unwrap_or(0.0);
            if snapshot.is_none() {
                return old;
            }
            // T1: ask coverage first, then the snapshot; no coverage => host original. The table is
            // in the snapshot frame domain, so convert this frame first (see `snapshot_frame`).
            let frame = snapshot_frame(offset);
            if !is_covered(frame) {
                return old;
            }
            // Without a snapshot sample, return the input directly instead of mixing with input as
            // `current`: equal-power gains sum to sqrt(2) at the midpoint and would amplify the
            // host original by 1.41x (linear mixing has a+b == 1).
            let Some(current) = snapshot_at(channel, offset) else {
                return old;
            };
            let (out_gain, in_gain) = edge_gain(frame);
            if in_gain <= 0.0 {
                old
            } else if out_gain <= 0.0 {
                current
            } else {
                old * out_gain + current * in_gain
            }
        };
        // B0: coverage reading (frames not ours, host input signal). Scanned outside the mix loop:
        // coverage is per frame and channel-independent, and in the inner loop `uncovered` would be
        // doubled or halved.
        probe.uncovered = 0;
        probe.input_peak = None;
        probe.edge = false;
        if snapshot.is_some() {
            let mut peak = 0.0_f32;
            let mut previous: Option<bool> = None;
            for offset in 0..frames {
                let covered = is_covered(snapshot_frame(offset));
                if !covered {
                    probe.uncovered += 1;
                    if let Some(value) = input_at(0, offset) {
                        peak = peak.max(value.abs());
                    }
                }
                if previous.is_some_and(|known| known != covered) {
                    probe.edge = true;
                }
                previous = Some(covered);
            }
            if probe.uncovered > 0 {
                probe.input_peak = Some(peak);
            }
        } else {
            // No snapshot => the whole block is host original, with no coverage edge. The peak is
            // still reported: signal means we replaced it (real problem), no signal means it was
            // silent anyway (false positive).
            probe.uncovered = frames;
            let mut peak = 0.0_f32;
            for offset in 0..frames {
                if let Some(value) = input_at(0, offset) {
                    peak = peak.max(value.abs());
                }
            }
            probe.input_peak = Some(peak);
        }
        for channel in 0..channels {
            let plane = output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            for offset in 0..frames {
                let value = if channels == 1 {
                    (mix(0, offset) + mix(1, offset)) * 0.5
                } else {
                    mix(channel, offset)
                };
                // SAFETY: the host provides at least out_offset + frames writable samples.
                unsafe { plane.add(out_offset + offset).write(value) };
                if value != 0.0 {
                    silence &= !(1 << channel);
                }
            }
        }
        output.set_silence_flags(silence);
        // Past-end accounting matches `copy_block_at`: for bound instances `layered` is always
        // true and past-end frames fall back to host input, but the reading must still record that
        // the block ran past the published end.
        if let Some(snapshot) = snapshot {
            let last = (sample.saturating_add(frames as i64)) as f64 * ratio
                - snapshot.origin_sample as f64;
            if last > snapshot.left.len() as f64 {
                self.past_end.fetch_add(1, Ordering::Relaxed);
            }
        }
        snapshot.is_some()
    }
}

/// Fade length (host frames) at snapshot coverage boundaries (snapshot start/end, both sides of a
/// hole): 20 ms at 48 kHz. Both sides are uncorrelated signals, so a 1.3 ms linear mix is an
/// energy dip, not a fade (see the design notes).
const COVERAGE_EDGE_FADE_FRAMES: i64 = 960;

/// Mix width (host frames) of the snapshot **start** edge: 20 ms at 48 kHz. A separate constant
/// because the start edge is also clamped to the snapshot length (see `start_edge` in `edge_gain`).
const COVERAGE_START_FADE_FRAMES: i64 = 960;

/// Snapshots shorter than this (host frames; 128 = 2.7 ms at 48 kHz) have no stable section and
/// are hard-cut; only test fixtures or tiny clips are this short.
const SHORT_SNAPSHOT_FRAMES: i64 = 128;
/// Guard of one real-time read region: the snapshot it registered is not reclaimed while held.
struct ReadSection {
    snapshot: *const RetainedSnapshot,
}
impl ReadSection {
    /// Immutable snapshot registered by this read region; `None` = none was published on entry.
    fn snapshot(&self) -> Option<&PlaybackSnapshot> {
        if self.snapshot.is_null() {
            return None;
        }
        // SAFETY: while this guard lives the Box behind `snapshot` is not reclaimed.
        Some(unsafe { (*self.snapshot).snapshot.as_ref() })
    }
}
impl Drop for ReadSection {
    fn drop(&mut self) {
        if !self.snapshot.is_null() {
            // SAFETY: `enter` registered this snapshot; the guard drops only once.
            unsafe { (*self.snapshot).readers.fetch_sub(1, Ordering::SeqCst) };
        }
    }
}

#[cfg(test)]
mod tests;
