//! Capture store: in hosts without ARA, records the audio the host plays into the plugin's
//! own timeline. Holds session state, take management, render inputs and diagnostics.
//!
//! Design notes: docs/backend/hifishifter-capture/store.md

use crate::recorder::{
    BlockContext, Capture, CaptureOutcome, CapturePhase, ClosedReason, ProcessStream, Segment,
};
use crate::sidecar;
use crate::timeline;
use crate::timeline::ProjectionTake;
use crate::types::CapturePcm;
use crate::types::CaptureTape;
use hifishifter_plugin_core::sync::MutexExt;
// Re-exported separately: editor-session tests feed audio blocks (`on_block`) in their real
// shape, and `capture` is a private submodule.
pub use crate::recorder::InputBlock;
use hifishifter_kernel::state::TimelineState;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// Segment capacity in seconds (8, not the host per-block maximum 6; see the design notes).
const SEGMENT_SECONDS: f64 = 8.0;

/// Number of resident spare buffers (the audio thread needs at least one between "seal" and
/// "take next"; two give the non-audio refill one failure of slack). When none is available,
/// capture stops with a reason; never block, never allocate.
const SPARE_BUFFERS: usize = 2;

/// Default maximum project duration (seconds) of one recording; captured PCM stays resident
/// until the take is discarded, so an accidental press must not eat the whole process budget.
const DEFAULT_MAX_DURATION_SEC: f64 = 600.0;

/// Capture options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptureOptions {
    /// Maximum project duration of one recording in seconds. **`0` = unlimited**; negative and
    /// non-finite values fall back to 1 second so a typo cannot silently disable the limit.
    pub max_duration_sec: f64,
    pub segment_sec: f64,
    /// Whether to pass the input through for monitoring while recording (`false` = output is
    /// silent, only the processed result is heard).
    pub monitor: bool,
    /// Whether the host's original audio passes through **outside** the material coverage
    /// (`false` = silent outside the range). Default is pass-through so that a 10 s recording
    /// does not silence the whole track.
    pub outside_passthrough: bool,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            max_duration_sec: DEFAULT_MAX_DURATION_SEC,
            segment_sec: SEGMENT_SECONDS,
            monitor: true,
            outside_passthrough: true,
        }
    }
}

/// Result of one recording.
pub struct CaptureTake {
    pub id: u64,
    /// Capture generation that produced this take (`CaptureStore::capture_epoch`).
    pub epoch: u64,
    pub sample_rate: u32,
    /// Content identity (derived from PCM; `take_id` does not take part).
    pub content_id: String,
    pub content_hash: [u8; 32],
    pub segments: Vec<Segment>,
    /// Summary of this recording (used by the panel's take list). No per-take timeline is
    /// kept: projection spans all takes, and a per-take copy would hold PCM twice.
    pub summary: timeline::TimelineSummary,
    /// Frames by which leading silence extended the segment head in this recording
    /// (diagnostic). Saved per take because it cannot be recovered from the segments later.
    pub pre_roll_frames: u64,
    /// Where the PCM was persisted (`None` = not written, not recoverable after restart).
    pub sidecar: Option<PathBuf>,
}

/// Captured audio that is **in the manifest but cannot be read locally**. A product
/// behaviour, not a diagnostic: sidecars live in the local cache while the manifest travels
/// with the host project, so the UI can say how much audio is missing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MissingCapture {
    pub id: u64,
    /// Frame count of the take as recorded in the manifest (cannot be queried once the file
    /// is gone).
    pub frames: u64,
    pub start_sec: Option<f64>,
    pub end_sec: Option<f64>,
    pub sample_rate: u32,
}

/// Readings while recording (for the status bar).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecordingStatus {
    pub captured_frames: u64,
    pub sealed_segments: usize,
    /// Current project position (frames).
    pub position: i64,
    /// Peak (left, right).
    pub peak: [f32; 2],
    pub gaps: u64,
    /// Spare buffers left (`0` means recording is about to stop).
    pub spares: usize,
}

/// Project geometry while recording (for the live recording band on the timeline).
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureSpan {
    /// Project range covered so far (union). Kept as a fallback for old readings and so the
    /// frontend can compute the right edge while the current segment is still being written.
    pub start_frame: i64,
    pub end_frame: i64,
    /// Content write head: the right end of what is in the material (project frames). Not the
    /// cursor: VEGAS feeds ahead of its UI cursor, and the capture band ends at `uiPlayheadFrame`
    /// (see `StatusExtras::ui_playhead_frame`).
    pub position_frame: i64,
    /// Frames of the latest block (diagnostics only).
    pub block_frames: u32,
    pub sample_rate: u32,
    /// **List** of covered ranges (ascending, disjoint, adjacent ones merged). The union
    /// above would lie after a seek; see `Recorder::covered_runs`. Not `Copy` because of the
    /// `Vec`; this type is only used in status projection, never on a hot path.
    pub runs: Vec<Range<i64>>,
}

/// Summary of the active material. Separates the causes of "recorded but the timeline is
/// empty": `captured_frames > 0 && clips == 0` can only mean "all silent".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialSummary {
    /// Clips projected (fully silent ranges produce no clips).
    pub clips: usize,
    /// Project frames captured (including silent blocks).
    pub captured_frames: u64,
    /// Project frames covered by clips (excluding silent holes).
    pub covered_frames: u64,
    /// Project frames spanned by the whole material (including holes).
    pub spanned_frames: u64,
    pub sample_rate: u32,
    /// Frames by which leading silence extended segment heads, over all takes (diagnostic).
    /// Zero means the coverage start is dangling; non-zero means the evidence was obtained
    /// and a "click within 0.7 s of start" bug lies downstream (see the design notes).
    pub pre_roll_frames: u64,
}

impl MaterialSummary {
    /// Something was recorded but there is no audible content. The test is "covered frames
    /// are zero", not "clip count is zero": silence now stays inside clips (see the
    /// `timeline.rs` module header), so "has clips" no longer implies "has sound".
    pub fn is_silent(&self) -> bool {
        self.captured_frames > 0 && self.covered_frames == 0
    }
}

/// Read-only manifest entry of one take.
#[derive(Debug, Clone, PartialEq)]
pub struct TakeSummary {
    pub id: u64,
    pub active: bool,
    pub clips: usize,
    /// Project-second span (`None` = no clips).
    pub span_sec: Option<(f64, f64)>,
}

/// Project span of promoted material (for auto-locating "where the recording landed").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialSpan {
    pub start_frame: i64,
    pub end_frame: i64,
    pub sample_rate: u32,
}

/// Externally visible status.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureStatus {
    /// `"empty"` / `"standby"` / `"recording"` / `"ready"`.
    pub state: &'static str,
    /// Capture's own phase (standby/starting/recording/paused/stopped).
    pub phase: &'static str,
    /// Armed but the host has not played yet: **waiting for the user to press play**, not
    /// accumulating material. Kept apart from `state == "recording"` so standby does not look
    /// like a failure.
    pub standby: bool,
    pub recording: Option<RecordingStatus>,
    /// Range growing during recording (`None` = not recording).
    pub capture: Option<CaptureSpan>,
    /// Summary of the active material (`None` = no take).
    pub material: Option<MaterialSummary>,
    /// Whether there is renderable material (same definition as
    /// [`CaptureStore::has_material`]).
    pub has_material: bool,
    /// Project span of the active material (`None` = no clips).
    pub span: Option<MaterialSpan>,
    pub takes: Vec<TakeSummary>,
    pub options: CaptureOptions,
    pub take_count: usize,
    pub active_take: Option<u64>,
    /// The host has declared the project rate (= it really runs this instance, see
    /// [`CaptureStore::note_project_rate`]). Earlier evidence than `saw_context`: the first
    /// audio block may never arrive while stopped.
    pub host_ready: bool,
    /// The host gave a usable `ProcessContext` (without it the timeline cannot be aligned).
    pub saw_context: bool,
    pub saw_input: bool,
    /// The host ran `kOffline` (bounce / export).
    pub saw_offline: bool,
    /// Whether the host is playing **right now** (live, not "has played").
    pub host_playing: bool,
    /// The host runs this instance in non-32-bit float (the plugin is silent by design).
    pub unsupported_precision: bool,
    /// Less than 10 s left to the single-recording limit.
    pub limit_warning: bool,
    /// Why the last recording stopped **by itself** (`None` = never, or the user stopped it).
    /// The causes (limit, memory, sample-rate change) need different remedies, so they are
    /// reported separately.
    pub stopped_reason: Option<&'static str>,
}

/// Capture store, one per plugin instance (not per process: two instances on one document
/// may record and play at the same time).
///
/// One projection result, cached by material generation (see the design notes).
struct ProjectionCache {
    revision: u64,
    timeline: TimelineState,
    summary: timeline::TimelineSummary,
    sources: HashMap<String, Arc<CapturePcm>>,
    fingerprints: HashMap<String, u64>,
}

pub struct CaptureStore {
    armed: AtomicBool,
    /// The host has declared the project rate (see [`CaptureStore::note_project_rate`]).
    host_ready: AtomicBool,
    /// Whether this capture has **already received host-played audio** (`false` = standby).
    /// Atomic mirror of `Capture::is_started()` so the audio thread need not take the
    /// `capture` lock; written by the audio thread in `on_block`, elsewhere by non-audio paths.
    capture_started: AtomicBool,
    /// Whether this block is really being written (audio-thread mirror; cleared at once when
    /// playback stops).
    recording_active: AtomicBool,
    /// Capture state. The audio thread only `try_lock`s (on failure it defers the block and
    /// counts it), **never blocks**. Non-audio threads hold it for refill/seal/promote.
    capture: Mutex<Capture>,
    takes: Mutex<Vec<CaptureTake>>,
    /// Projection result cached by material generation (see `ProjectionCache`).
    projection_cache: Mutex<Option<ProjectionCache>>,
    /// Tape-frame to project-frame segment map (lock-free; read on every audio block). Kept
    /// out of `ProjectionCache` (a `Mutex`) so it is published independently.
    project_map: crate::project_map::ProjectMapCell,
    /// Takes that could **not be read** at the last restore (see [`MissingCapture`]); written
    /// only in `restore_manifest`.
    missing: Mutex<Vec<MissingCapture>>,
    next_take_id: AtomicU64,
    /// O(1) "renderable material exists" reading. Audio thread: `capture_output()` asks this,
    /// so it is maintained at change points (promote / delete / clear / restore) instead of
    /// projecting on demand.
    material_present: AtomicBool,
    /// Material generation: **any** take change (add / delete / clear / restore) advances it.
    /// Projection spans all takes, so the active take number is not a valid version.
    revision: AtomicU64,
    /// Capture epoch: incremented on every `start()`; output arbitration uses it to reject the
    /// previous take.
    capture_epoch: AtomicU64,
    /// Raw position of the first authoritative block of this take (`i64::MIN` = unknown).
    capture_origin_raw: AtomicI64,
    /// Whether this epoch has written samples yet (decides "standby" vs "has material").
    capture_epoch_has_samples: AtomicBool,
    /// Epoch of the newest take (0 = no take).
    material_epoch: AtomicU64,
    /// Whether a frozen preview pass is active (status bar and frontend band).
    preview_active: AtomicBool,
    options_max_duration_bits: AtomicU64,
    options_segment_bits: AtomicU64,
    options_monitor: AtomicBool,
    options_outside_passthrough: AtomicBool,
    /// Project rate declared by the host in `setupProcessing` (`0` = not declared yet).
    project_rate: AtomicI32,
    saw_context: AtomicBool,
    saw_input: AtomicBool,
    saw_offline: AtomicBool,
    /// Whether the host is playing **right now**, **per process stream**. Not shareable:
    /// `kPrefetch` blocks with `kPlaying == 0` would overwrite the realtime stream's `1`. The
    /// panel reads the OR, output arbitration reads the **current capture stream**.
    stream_playing: [AtomicBool; 3],
    /// Process stream currently feeding capture (`0` = not elected yet; see
    /// `ProcessStream::code`). Written by the audio thread under the capture lock, read
    /// lock-free by output arbitration.
    capture_stream: AtomicU8,
    /// The host runs this instance in **non-32-bit float** (`kSample64`): the plugin can
    /// neither capture nor pass through, output is silent by design. Reported separately; the
    /// user remedy is to switch host processing precision back to 32-bit float.
    unsupported_precision: AtomicBool,
    /// Whether the one-shot "host gave a position but never any input" diagnostic was already
    /// reported. The audio thread cannot log (file IO), so the session actor checks it in its
    /// heartbeat (see [`CaptureStore::report_missing_input_once`]).
    missing_input_reported: AtomicBool,
    /// Why the last recording stopped **by itself** (`0` = never). An atomic u8 because the
    /// audio thread writes it and must not take a lock contended with the UI.
    last_closed: AtomicU8,
    /// T19: bypass slots that park audio blocks on lock contention (audio thread writes,
    /// capture thread consumes). Fixed-size slot array: the audio thread must not allocate.
    bypass: Mutex<BypassSlots>,
    /// T19: blocks really dropped because all bypass slots were full (diagnostic).
    blocks_dropped: AtomicU64,
    /// T19: blocks rescued by the bypass and replayed by the next thread to take the lock
    /// (diagnostic).
    blocks_replayed: AtomicU64,
}

impl Default for CaptureStore {
    fn default() -> Self {
        Self {
            armed: AtomicBool::new(false),
            host_ready: AtomicBool::new(false),
            capture_started: AtomicBool::new(false),
            recording_active: AtomicBool::new(false),
            capture: Mutex::new(Capture::default()),
            takes: Mutex::new(Vec::new()),
            projection_cache: Mutex::new(None),
            project_map: crate::project_map::ProjectMapCell::default(),
            missing: Mutex::new(Vec::new()),
            next_take_id: AtomicU64::new(1),
            material_present: AtomicBool::new(false),
            revision: AtomicU64::new(0),
            capture_epoch: AtomicU64::new(0),
            capture_origin_raw: AtomicI64::new(i64::MIN),
            capture_epoch_has_samples: AtomicBool::new(false),
            material_epoch: AtomicU64::new(0),
            preview_active: AtomicBool::new(false),
            options_max_duration_bits: AtomicU64::new(DEFAULT_MAX_DURATION_SEC.to_bits()),
            options_segment_bits: AtomicU64::new(SEGMENT_SECONDS.to_bits()),
            options_monitor: AtomicBool::new(true),
            options_outside_passthrough: AtomicBool::new(true),
            project_rate: AtomicI32::new(0),
            saw_context: AtomicBool::new(false),
            saw_input: AtomicBool::new(false),
            saw_offline: AtomicBool::new(false),
            stream_playing: std::array::from_fn(|_| AtomicBool::new(false)),
            capture_stream: AtomicU8::new(0),
            unsupported_precision: AtomicBool::new(false),
            missing_input_reported: AtomicBool::new(false),
            last_closed: AtomicU8::new(0),
            bypass: Mutex::new(BypassSlots::new()),
            blocks_dropped: AtomicU64::new(0),
            blocks_replayed: AtomicU64::new(0),
        }
    }
}

/// Number of bypass slots. One lock contention lasts a few ms and blocks are ms-sized, so 4
/// cover a full non-audio critical section; when full, drop and expose the drop counter.
const BYPASS_SLOTS: usize = 4;

/// A parked audio block (owning copy). `InputBlock` borrows the host buffer, which the next
/// `process` overwrites, so it is copied into **preallocated** planes (see [`BypassSlots`]):
/// `copy_from_slice` only, no allocation on the audio thread.
struct DeferredBlock {
    /// Project position of the block start (plugin bookkeeping domain).
    start: i64,
    frames: usize,
    sample_rate: u32,
    planes: [Vec<f32>; 2],
    ctx: BlockContext,
}

/// Fixed-size bypass slots: one slot per block, prepared at instance creation.
struct BypassSlots {
    slots: Vec<Option<DeferredBlock>>,
    /// Plane reuse pool: replayed blocks keep only their two `Vec<f32>` planes (capacity),
    /// popped by `defer_block` (see `pop_spare_planes` and `recycle`).
    spare: Vec<DeferredBlock>,
}

impl BypassSlots {
    fn new() -> Self {
        let mut slots = Vec::with_capacity(BYPASS_SLOTS);
        slots.resize_with(BYPASS_SLOTS, || None);
        Self {
            slots,
            spare: Vec::new(),
        }
    }

    /// Index of a free slot; `None` when all are full. Returns an index, not `&mut`, because
    /// `defer_block` still borrows `self` mutably for the reuse pool after claiming the slot.
    fn free_index(&self) -> Option<usize> {
        self.slots.iter().position(|slot| slot.is_none())
    }

    /// Pops one block from the reuse pool and takes its planes for the next parking. Key to
    /// zero audio-thread allocation: pool planes usually already have block capacity; only an
    /// empty pool (first contention) returns empty `Vec`s for the caller to allocate once.
    fn pop_spare_planes(&mut self) -> [Vec<f32>; 2] {
        match self.spare.pop() {
            Some(block) => block.planes,
            None => [Vec::new(), Vec::new()],
        }
    }

    /// Moves all **pending** slot blocks, ordered by **block start ascending**, into the
    /// caller's fixed array (consumed = cleared). Audio thread: no `Vec` return (it would
    /// allocate). Ordered because capture's `expected_next` needs project order, else
    /// contiguous audio is judged a Gap. Only slots are taken, never the reuse pool: its blocks
    /// are already replayed, and redelivering them would inflate `blocks_replayed`.
    fn drain_into(&mut self, out: &mut [Option<DeferredBlock>; BYPASS_SLOTS]) -> usize {
        let mut count = 0_usize;
        for slot in &mut self.slots {
            if let Some(block) = slot.take() {
                out[count] = Some(block);
                count += 1;
            }
        }
        // Insertion sort for N = 4 (no allocation, no function pointer).
        for index in 1..count {
            let mut cursor = index;
            while cursor > 0 {
                let left = out[cursor - 1].as_ref().map(|block| block.start);
                let right = out[cursor].as_ref().map(|block| block.start);
                let swap = match (left, right) {
                    (Some(left), Some(right)) => left > right,
                    _ => false,
                };
                if swap {
                    out.swap(cursor - 1, cursor);
                    cursor -= 1;
                } else {
                    break;
                }
            }
        }
        count
    }

    fn pending(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }
}
/// Stable content id from the PCM content hash.
pub fn content_id_for_hash(hash: &[u8; 32]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in hash {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("capture://blake3:{hex}")
}

/// Content fingerprint of a take (first 8 bytes of the content hash); separate from
/// `content_id` (see the design notes).
fn content_fingerprint_of_take(take: &CaptureTake) -> u64 {
    u64::from_le_bytes(
        take.content_hash[..8]
            .try_into()
            .expect("content hash is 32 bytes"),
    )
}

fn parse_content_hash(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    let mut bytes = [0_u8; 32];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        let text = std::str::from_utf8(pair).ok()?;
        bytes[index] = u8::from_str_radix(text, 16).ok()?;
    }
    Some(bytes)
}

impl CaptureStore {
    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    /// Current capture epoch (incremented on every `start()`).
    pub fn capture_epoch(&self) -> u64 {
        self.capture_epoch.load(Ordering::Acquire)
    }

    /// Epoch of the newest take (0 = no take).
    pub fn current_material_epoch(&self) -> u64 {
        self.material_epoch.load(Ordering::Acquire)
    }

    pub fn capture_origin_raw(&self) -> Option<i64> {
        let value = self.capture_origin_raw.load(Ordering::Acquire);
        (value != i64::MIN).then_some(value)
    }

    /// Records the first authoritative block of this take (written once).
    pub fn note_capture_origin(&self, raw: i64) {
        if raw < 0 {
            return;
        }
        let _ = self.capture_origin_raw.compare_exchange(
            i64::MIN,
            raw,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// Whether this epoch has written samples.
    #[allow(dead_code)]
    pub fn capture_epoch_has_samples(&self) -> bool {
        self.capture_epoch_has_samples.load(Ordering::Acquire)
    }

    pub fn preview_active(&self) -> bool {
        self.preview_active.load(Ordering::Acquire)
    }

    pub fn set_preview_active(&self, active: bool) {
        self.preview_active.store(active, Ordering::Release);
    }

    pub fn clear_stream_flags(&self) {
        for flag in &self.stream_playing {
            flag.store(false, Ordering::Release);
        }
        self.capture_stream.store(0, Ordering::Release);
        self.recording_active.store(false, Ordering::Release);
        self.capture_started.store(false, Ordering::Release);
    }

    /// Whether this capture has **already received host-played audio** (audio thread, lock-free).
    /// Armed-but-host-not-playing is standby: no material is produced, so output arbitration
    /// must not treat it as recording (see `ExtensionOwner::capture_output`).
    pub fn capture_started(&self) -> bool {
        self.capture_started.load(Ordering::Acquire)
    }

    /// Whether this block is really being written; unlike `capture_started` (monotonic) it
    /// turns false at once when playback stops.
    pub fn recording_active(&self) -> bool {
        self.recording_active.load(Ordering::Acquire)
    }

    /// Whether the host is playing **right now** (panel reading; OR over streams so a prefetch
    /// `kPlaying == 0` cannot override the realtime stream). Output arbitration uses the
    /// stricter [`Self::capture_stream_playing`].
    pub fn host_playing(&self) -> bool {
        // Offline is a separate export, not "playing now"; counting it would leave the panel
        // on "playing" after the export ends.
        self.stream_playing[ProcessStream::Realtime.index()].load(Ordering::Acquire)
            || self.stream_playing[ProcessStream::Prefetch.index()].load(Ordering::Acquire)
    }

    /// Playing flag of the current capture stream (output arbitration). Not an OR: a stale
    /// prefetch `1` after stopping would keep `is_recording` true forever.
    pub fn capture_stream_playing(&self) -> bool {
        self.capture_stream()
            .is_some_and(|stream| self.stream_playing[stream.index()].load(Ordering::Acquire))
    }

    /// Process stream currently feeding capture (`None` = not elected yet).
    pub fn capture_stream(&self) -> Option<ProcessStream> {
        ProcessStream::from_code(self.capture_stream.load(Ordering::Acquire))
    }

    /// Whether it is **really recording** now (armed and the host has started playing).
    /// "Or host_playing" is needed because playback is the stronger, earlier fact: otherwise
    /// an in-place host's output would be written into the input buffer and recorded by the
    /// next block. "Recorded but not stopped" cannot occur: `stop`/`cancel`/`clear` and the
    /// capture stopping itself in `on_block` all clear `armed`. `#[cfg(test)]` thin wrapper:
    /// production uses `is_recording_with_evidence`.
    #[cfg(test)]
    pub fn is_recording(&self) -> bool {
        self.is_recording_with_flow(false)
    }

    /// Same as [`Self::is_recording`], but block flow counts as start-of-playback evidence.
    /// The first block (`flow == true && had_previous == false`) is not evidence: it would let
    /// the first block of a host still pinned at the cursor pass through once.
    #[cfg(test)]
    pub fn is_recording_with_flow(&self, flow: bool) -> bool {
        self.is_armed() && (self.recording_active() || self.capture_stream_playing() || flow)
    }

    /// Material generation (`0` = never any take). Render version gate: must **not take the
    /// takes lock** (held during multi-second synthesis, while `prepare()` polls every 20 ms).
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Take number of the latest recording (`None` = no take). **Derived** reading for the UI
    /// only: projection uses all takes, so it is just the largest take number.
    pub fn latest_take(&self) -> Option<u64> {
        self.takes
            .lock_or_recover()
            .iter()
            .map(|take| take.id)
            .max()
    }

    /// Whether renderable material exists (decides `SignalSource`): any take may contribute.
    pub fn has_material(&self) -> bool {
        self.material_present.load(Ordering::Acquire)
    }

    /// Recomputes [`Self::has_material`] (**non-audio threads only**: takes the takes lock).
    /// Existence is answered by "is there a take", not by the clip count after projection: an
    /// all-silent recording has `clips == 0` but must not fall back to host pass-through.
    fn refresh_material_present(&self) {
        let present = self
            .takes
            .lock_or_recover()
            .iter()
            .any(|take| !take.segments.is_empty());
        self.material_present.store(present, Ordering::Release);
    }

    /// Projects under the lock: `f` receives the projection input spanning all takes. A
    /// closure, not a `Vec<ProjectionTake>`, so the borrowed PCM cannot outlive the lock.
    pub fn with_projection<T>(&self, f: impl FnOnce(&[ProjectionTake<'_>]) -> T) -> T {
        let takes = self.takes.lock_or_recover();
        let input: Vec<ProjectionTake<'_>> = takes
            .iter()
            .map(|take| ProjectionTake {
                id: take.id,
                segments: &take.segments,
                content_fingerprint: Some(content_fingerprint_of_take(take)),
            })
            .collect();
        f(&input)
    }

    /// Reads the projection cached by material generation; builds once on a miss. No callback
    /// under the cache lock: it is held only briefly to avoid cache/takes lock inversion.
    fn with_projection_cache<T>(&self, f: impl FnOnce(&ProjectionCache) -> T) -> T {
        let revision = self.revision.load(Ordering::Acquire);
        {
            let cached = self.projection_cache.lock_or_recover();
            if let Some(cache) = cached.as_ref().filter(|cache| cache.revision == revision) {
                return f(cache);
            }
        }
        let built = self.build_projection_cache();
        let result = f(&built);
        *self.projection_cache.lock_or_recover() = Some(built);
        result
    }

    /// Builds one full projection (timeline + source PCM + content fingerprints).
    fn build_projection_cache(&self) -> ProjectionCache {
        // Read the revision before taking the takes lock: delete/restore advance it after
        // releasing that lock, and reading afterwards could stamp an old snapshot as new.
        let revision = self.revision.load(Ordering::Acquire);
        let takes = self.takes.lock_or_recover();
        let input: Vec<ProjectionTake<'_>> = takes
            .iter()
            .map(|take| ProjectionTake {
                id: take.id,
                segments: &take.segments,
                content_fingerprint: Some(content_fingerprint_of_take(take)),
            })
            .collect();
        // Build once: timeline, sources and fingerprints derive from the same `tapes`.
        let (tapes, dropped) = timeline::build_tapes(&input);
        let (timeline, summary) = timeline::project_tapes(&tapes, dropped, 120.0);
        let sources = timeline::sources_from_tapes(&tapes);
        let fingerprints = timeline::fingerprints_from_tapes(&tapes);
        // Publish map and projection together (both derive from `resolved_pieces`); apart,
        // the map could lag the snapshot by one generation and give wrong read positions.
        self.project_map
            .publish(revision, &timeline::project_map(&tapes));
        ProjectionCache {
            revision,
            timeline,
            summary,
            sources,
            fingerprints,
        }
    }

    /// Records this block's sample precision (`ProcessData::symbolic_sample_size`).
    pub fn note_precision(&self, symbolic_sample_size: i32) {
        self.unsupported_precision
            .store(symbolic_sample_size != 0, Ordering::Release);
    }

    /// Whether the host uses non-32-bit float (the plugin is silent by design then).
    pub fn precision_unsupported(&self) -> bool {
        self.unsupported_precision.load(Ordering::Acquire)
    }

    /// Project sample rate of this instance (0 = not declared); needed for render and for
    /// frame/second conversion.
    pub fn project_rate(&self) -> f64 {
        f64::from(self.project_rate.load(Ordering::Acquire).max(0))
    }

    /// Records the project rate the host declared (`setupProcessing` / CLAP `activate`). It also
    /// sets `host_ready`: the first evidence the host runs this instance, earlier than the
    /// first audio block (some hosts send none while stopped).
    pub fn note_project_rate(&self, rate: f64) {
        if rate.is_finite() && rate > 0.0 {
            self.project_rate
                .store(rate.round() as i32, Ordering::Release);
            self.host_ready.store(true, Ordering::Release);
        }
    }

    /// Whether the host has declared the project rate (= it really runs this instance).
    pub fn host_ready(&self) -> bool {
        self.host_ready.load(Ordering::Acquire)
    }

    /// Records that the host runs offline processing (bounce / export).
    pub fn note_offline(&self) {
        self.saw_offline.store(true, Ordering::Release);
    }

    /// Options snapshot. **Lock-free**: read by the audio thread every block (see `capture_stage`).
    pub fn options(&self) -> CaptureOptions {
        CaptureOptions {
            max_duration_sec: f64::from_bits(
                self.options_max_duration_bits.load(Ordering::Acquire),
            ),
            segment_sec: f64::from_bits(self.options_segment_bits.load(Ordering::Acquire)),
            monitor: self.options_monitor.load(Ordering::Acquire),
            outside_passthrough: self.options_outside_passthrough.load(Ordering::Acquire),
        }
    }

    pub fn set_options(&self, options: CaptureOptions) {
        // Clamp here, not in the caller: the limit sets memory use, the segment length latency.
        // `0` means unlimited, but typos (negative / non-finite) fall back to the product
        // default (600 s), not 1 s, so a typo cannot fake a very short limit.
        let limit = options.max_duration_sec;
        let limit = if limit == 0.0 {
            0.0
        } else if limit.is_finite() {
            limit.clamp(1.0, 3600.0)
        } else {
            DEFAULT_MAX_DURATION_SEC
        };
        // Each field is an independent atomic write; the audio thread may see a transient mix
        // of old limit and new segment length, but every value is in range and no pairing
        // can blow up allocation.
        self.options_max_duration_bits
            .store(limit.to_bits(), Ordering::Release);
        self.options_segment_bits.store(
            options.segment_sec.clamp(1.0, 60.0).to_bits(),
            Ordering::Release,
        );
        self.options_monitor
            .store(options.monitor, Ordering::Release);
        self.options_outside_passthrough
            .store(options.outside_passthrough, Ordering::Release);
    }

    /// Starts recording. Returns the failure reason (no segment capacity without a host
    /// project rate). It only enters standby: the first material frame is decided by the
    /// host starting playback, so "record then play" costs nothing.
    pub fn start(&self) -> Result<(), String> {
        // Discard bypass blocks left by the previous recording first (see `discard_bypass`).
        self.discard_bypass();
        if self.is_armed() {
            // Pressing record again is not an idempotent no-op: a take that already wrote
            // material must be finished/promoted first, or the new pass extends the old one.
            // Only pure standby may reset idempotently.
            let has_material = self.recording_active()
                || self.capture_started()
                || self.capture.lock_or_recover().is_started();
            if has_material {
                let _ = self.stop();
            } else {
                *self.capture.lock_or_recover() = Capture::default();
                self.capture_started.store(false, Ordering::Release);
                self.recording_active.store(false, Ordering::Release);
                self.capture_stream.store(0, Ordering::Release);
                self.armed.store(false, Ordering::Release);
            }
        }
        self.finish_auto_stopped();
        let rate = self.project_rate.load(Ordering::Acquire);
        if rate <= 0 {
            return Err(
                "the host has not declared a sample rate yet; start playback once so \
                 setupProcessing runs"
                    .into(),
            );
        }
        let options = self.options();
        let capacity = ((options.segment_sec * rate as f64).round() as usize).max(1);
        // Convert the limit to frames here only: the audio thread compares integer frames, and
        // a single conversion point cannot drift.
        let max_frames = (options.max_duration_sec * rate as f64).round().max(0.0) as u64;
        // Log the effective limit: "stopped at 1 s" is ambiguous between a short host play, a
        // user limit and an internal early close; only `start()` knows the frames in effect.
        // Once per session.
        log::warn!(
            "[capture] armed: maxDurationSec={} maxFrames={} rate={} segmentSec={}",
            options.max_duration_sec,
            max_frames,
            rate,
            options.segment_sec
        );
        let spares = (0..SPARE_BUFFERS)
            .map(|_| allocate_spare(capacity, 2))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| "not enough PCM budget for the capture buffers".to_owned())?;
        // Lookbehind candidate blocks are two **extra** blocks (realtime / prefetch): they do
        // not use spares. When the budget is short, only that stream's lookbehind is disabled
        // (not recording).
        let pendings = [allocate_spare(capacity, 2), allocate_spare(capacity, 2)];
        if pendings.iter().any(Option::is_none) {
            log::warn!(
                "[capture] no PCM budget for one of the lookbehind buffers; \
                 the first block of a lagging transport start may be lost on that stream"
            );
        }
        // Capture epoch: arbitration reads only the current one; a mismatching previous take
        // must never keep playing its processed snapshot at start of playback.
        let epoch = self.capture_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.capture_origin_raw.store(i64::MIN, Ordering::Release);
        self.capture_epoch_has_samples
            .store(false, Ordering::Release);
        self.preview_active.store(false, Ordering::Release);
        self.capture
            .lock_or_recover()
            .start(2, capacity, spares, pendings, max_frames, epoch);
        // New recording: the previous stop reason no longer matters to the user.
        self.last_closed.store(0, Ordering::Release);
        self.clear_stream_flags();
        self.armed.store(true, Ordering::Release);
        Ok(())
    }

    pub fn pause(&self) {
        self.clear_stream_flags();
        self.preview_active.store(false, Ordering::Release);
        // setProcessing may run on the audio thread: without the lock only the atomic readings
        // are withdrawn; the real phase freezes on the next transport_active=false block.
        if let Ok(mut capture) = self.capture.try_lock() {
            capture.pause();
        }
    }

    pub fn stop(&self) -> Result<u64, String> {
        self.armed.store(false, Ordering::Release);
        self.clear_stream_flags();
        self.preview_active.store(false, Ordering::Release);
        self.discard_bypass();
        let segments = self.capture.lock_or_recover().finish(ClosedReason::Stopped);
        let result = self.promote(segments);
        // Session boundary: the next take must decide its origin afresh, or `choose_origin`
        // would use an absolute start belonging to the previous pass.
        self.capture_origin_raw.store(i64::MIN, Ordering::Release);
        self.capture_epoch_has_samples
            .store(false, Ordering::Release);
        result
    }

    /// Ends a frozen preview pass: promotes the recorded segments and stays armed for the next
    /// preview (not `stop()`: VEGAS calls setProcessing(false) between chunks).
    pub fn end_preview(&self) -> Result<u64, String> {
        let was_armed = self.is_armed();
        self.armed.store(false, Ordering::Release);
        self.clear_stream_flags();
        self.preview_active.store(false, Ordering::Release);
        self.discard_bypass();
        let segments = self.capture.lock_or_recover().finish(ClosedReason::Stopped);
        let result = self.promote(segments);
        self.capture_origin_raw.store(i64::MIN, Ordering::Release);
        self.capture_epoch_has_samples
            .store(false, Ordering::Release);
        if was_armed {
            if let Err(error) = self.start() {
                log::warn!("[capture] could not re-arm after a preview pass: {error}");
            }
        }
        result
    }

    /// Drops all bypass-slot blocks **not yet replayed**. Called at every lifecycle entry: they
    /// belong to the previous take's positions and would otherwise be replayed at the head of
    /// the next one.
    fn discard_bypass(&self) {
        if let Some(mut slots) = hifishifter_plugin_core::sync::try_lock_or_recover(&self.bypass) {
            let mut drained: [Option<DeferredBlock>; BYPASS_SLOTS] = Default::default();
            let count = slots.drain_into(&mut drained);
            for block in drained.into_iter().take(count).flatten() {
                self.recycle(block);
            }
        }
    }

    pub fn cancel(&self) {
        self.armed.store(false, Ordering::Release);
        self.clear_stream_flags();
        self.preview_active.store(false, Ordering::Release);
        self.capture_epoch_has_samples
            .store(false, Ordering::Release);
        self.discard_bypass();
        let mut capture = self.capture.lock_or_recover();
        let _ = capture.finish(ClosedReason::Stopped);
        *capture = Capture::default();
        self.capture_origin_raw.store(i64::MIN, Ordering::Release);
        self.last_closed.store(0, Ordering::Release);
    }

    /// Discards all takes (including on-disk copies).
    pub fn clear(&self) {
        self.armed.store(false, Ordering::Release);
        self.clear_stream_flags();
        self.preview_active.store(false, Ordering::Release);
        self.capture_epoch_has_samples
            .store(false, Ordering::Release);
        self.discard_bypass();
        *self.capture.lock_or_recover() = Capture::default();
        for take in self.takes.lock_or_recover().drain(..) {
            // Delete the on-disk copy permanently: a sidecar is a discardable cache (see
            // `sidecar::remove`).
            if let Some(path) = take.sidecar {
                sidecar::remove(&path);
            }
        }
        self.capture_origin_raw.store(i64::MIN, Ordering::Release);
        self.material_present.store(false, Ordering::Release);
        self.material_epoch.store(0, Ordering::Release);
        self.bump_revision();
    }

    /// Captured audio unreadable at the last restore (empty = all restored).
    pub fn missing_captures(&self) -> Vec<MissingCapture> {
        self.missing.lock_or_recover().clone()
    }

    /// Capture manifest for the component state: paths and geometry only, never PCM (see
    /// `sidecar.rs`).
    pub fn manifest(&self) -> serde_json::Value {
        let takes = self.takes.lock_or_recover();
        let latest = takes.iter().map(|take| take.id).max();
        let entries: Vec<_> = takes
            .iter()
            .map(|take| {
                // Record geometry, not just the path: the sidecar is local while the manifest
                // travels with the project, and these numbers are known only at record time.
                let frames: u64 = take.segments.iter().map(|s| s.filled as u64).sum();
                let rate = take.sample_rate.max(1) as f64;
                // Take extrema as integers first: `f64` is not `Ord`.
                let start_sec = take
                    .segments
                    .iter()
                    .map(|s| s.origin)
                    .min()
                    .map(|origin| origin as f64 / rate);
                let end_sec = take
                    .segments
                    .iter()
                    .map(|s| s.origin + s.filled as i64)
                    .max()
                    .map(|end| end as f64 / rate);
                serde_json::json!({
                    "id": take.id,
                    "epoch": take.epoch,
                    "sidecar": take.sidecar.as_ref().map(|path| path.to_string_lossy()),
                    // Kept: part of the manifest format (old projects have it), meaning
                    // "latest recording"; display only on read-back.
                    "active": Some(take.id) == latest,
                    "sampleRate": take.sample_rate,
                    "contentId": take.content_id,
                    "contentHash": take.content_hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
                    "frames": frames,
                    "startSec": start_sec,
                    "endSec": end_sec,
                })
            })
            .collect();
        serde_json::json!({ "version": 1, "takes": entries })
    }

    /// Restores takes from the manifest. A failing entry is skipped, not fatal: the other
    /// takes are still good (per-entry degradation, as on the render path).
    pub fn restore_manifest(&self, manifest: &serde_json::Value) -> Result<(), String> {
        let Some(entries) = manifest["takes"].as_array() else {
            return Ok(());
        };
        let mut highest = 0_u64;
        let mut highest_epoch = 0_u64;
        let mut restored = 0_usize;
        let mut missing: Vec<MissingCapture> = Vec::new();
        for entry in entries {
            let Some(id) = entry["id"].as_u64() else {
                continue;
            };
            highest = highest.max(id);
            let epoch = entry["epoch"].as_u64().unwrap_or(0);
            highest_epoch = highest_epoch.max(epoch);
            let Some(path) = entry["sidecar"].as_str().map(PathBuf::from) else {
                continue;
            };
            if self
                .takes
                .lock_or_recover()
                .iter()
                .any(|take| take.id == id)
            {
                continue;
            }
            let (mut segments, read_hash) = match sidecar::read_with_hash(&path) {
                Ok(value) => value,
                Err(error) => {
                    log::warn!("[capture] take {id} could not be restored: {error}");
                    // Report the failure too: the usual cause is a project copied to another
                    // machine. Record the manifest geometry so the UI can say what is missing.
                    missing.push(MissingCapture {
                        id,
                        frames: entry["frames"].as_u64().unwrap_or(0),
                        start_sec: entry["startSec"].as_f64(),
                        end_sec: entry["endSec"].as_f64(),
                        sample_rate: entry["sampleRate"].as_u64().unwrap_or(0) as u32,
                    });
                    continue;
                }
            };
            // A zero segment count must not panic: `sidecar::read` returns an empty `Vec` for
            // a header-complete, empty-table file, and this runs on the host's setState thread
            // across the C ABI. Record it as missing and continue.
            let Some(first) = segments.first() else {
                log::warn!("[capture] take {id} restored zero segments; treating it as missing");
                missing.push(MissingCapture {
                    id,
                    frames: entry["frames"].as_u64().unwrap_or(0),
                    start_sec: entry["startSec"].as_f64(),
                    end_sec: entry["endSec"].as_f64(),
                    sample_rate: entry["sampleRate"].as_u64().unwrap_or(0) as u32,
                });
                continue;
            };
            let sample_rate = first.sample_rate;
            let content_hash = entry["contentHash"]
                .as_str()
                .and_then(parse_content_hash)
                .unwrap_or(read_hash);
            let content_id = entry["contentId"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| content_id_for_hash(&content_hash));
            for segment in &mut segments {
                segment.source_key = Some(content_id.clone());
            }
            let (_, summary) = timeline::build(&segments, id, 120.0);
            self.takes.lock_or_recover().push(CaptureTake {
                id,
                epoch,
                sample_rate,
                content_id,
                content_hash,
                segments,
                summary,
                // The sidecar format carries no pre-roll count, so restored takes report 0:
                // "unknown", not "confirmed zero". The T11 warning fires only on promote.
                pre_roll_frames: 0,
                sidecar: Some(path),
            });
            restored += 1;
        }
        // The take id allocator must skip restored ids, or the next recording would overwrite
        // an existing file.
        if highest > 0 {
            self.next_take_id.fetch_max(highest + 1, Ordering::AcqRel);
        }
        if restored > 0 {
            self.material_epoch.store(highest_epoch, Ordering::Release);
            // Advance the revision: restore changed the material, so timeline and render must
            // restart.
            self.refresh_material_present();
            self.bump_revision();
        }
        *self.missing.lock_or_recover() = missing;
        Ok(())
    }

    /// Deletes one take. Its on-disk copy is removed outright (same as [`Self::clear`]).
    /// There is no "select take": projection spans all takes (latest wins), so to change what
    /// is heard, delete the take covering it.
    pub fn delete_take(&self, id: u64) -> Result<(), String> {
        let mut takes = self.takes.lock_or_recover();
        let Some(index) = takes.iter().position(|take| take.id == id) else {
            return Err(format!("unknown capture take {id}"));
        };
        let take = takes.remove(index);
        let material_epoch = takes.iter().map(|take| take.epoch).max().unwrap_or(0);
        drop(takes);
        self.material_epoch.store(material_epoch, Ordering::Release);
        if let Some(path) = take.sidecar {
            sidecar::remove(&path);
        }
        self.refresh_material_present();
        self.bump_revision();
        Ok(())
    }

    /// Advances the material generation (every action that changes the take set must call
    /// it). The segment map is published here too, as a derived quantity, so there is no path
    /// that forgets to publish it (the symptom would be "output falls back to pass-through").
    fn bump_revision(&self) {
        let revision = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        let segments = self.with_projection(timeline::project_map_from_takes);
        self.project_map.publish(revision, &segments);
    }

    /// Audio-thread entry: records what the host actually did and, when armed, captures this
    /// block. Observation and capture share one function because they read the same block
    /// view and the order matters (`saw_context` gates the record button and must update before
    /// capture). The whole logic runs inside `try_lock`: failing to get it means a non-audio
    /// thread holds it, and the only correct choice is to skip the block, never block.
    /// Observation is independent of arming, otherwise the button would stay grey forever.
    /// `#[cfg(test)]` wrapper: production uses `observe_with_stream`.
    pub fn observe(&self, block: &InputBlock<'_>) {
        self.observe_with_stream(block, ProcessStream::Realtime);
    }

    /// Same as [`Self::observe`], but writes the playing flag to **this stream's** slot.
    /// Returns the **rising edge** of `kPlaying` (previous false, this true); capture uses it
    /// to overwrite between the stop block and the real first play block.
    pub fn observe_with_stream(&self, block: &InputBlock<'_>, stream: ProcessStream) -> bool {
        if block.sample_rate.is_finite() && block.sample_rate > 0.0 {
            self.saw_context.store(true, Ordering::Release);
        }
        if block.has_audio() {
            self.saw_input.store(true, Ordering::Release);
        }
        let was = self.stream_playing[stream.index()].swap(block.playing, Ordering::AcqRel);
        block.playing && !was
    }

    /// Reports once "host gave a position but never any input". Non-audio threads only (it
    /// logs); worth a log line because the UI symptom is just "nothing moves".
    pub fn report_missing_input_once(&self) {
        if self.saw_input.load(Ordering::Acquire) || !self.saw_context.load(Ordering::Acquire) {
            return;
        }
        if self.missing_input_reported.swap(true, Ordering::AcqRel) {
            return;
        }
        log::warn!(
            "[capture] the host supplies a playhead but this instance has never received an \
             audio input bus; Capture cannot record anything and the plug-in has nothing to \
             pass through. Put the plug-in on the track whose audio you want, and check that \
             the host routes that track into it."
        );
    }

    /// `#[cfg(test)]` wrapper: production uses `on_block_with_context`.
    pub fn on_block(&self, block: InputBlock<'_>) -> CaptureBlockOutcome {
        self.on_block_with_context(block, BlockContext::realtime(false))
    }

    /// Audio-thread entry with process-stream and block-flow evidence.
    pub fn on_block_with_context(
        &self,
        block: InputBlock<'_>,
        ctx: BlockContext,
    ) -> CaptureBlockOutcome {
        if !self.is_armed() {
            // Unarmed: withdraw any leftover "writing" flag; offline preview must reach the
            // processed-result branch of arbitration, not be mistaken for recording.
            self.recording_active.store(false, Ordering::Release);
            return CaptureBlockOutcome::Idle;
        }
        // The first authoritative block of this take is recorded by `note_stream_geometry`
        // from the host raw reading before HostClock; do not record `block.start` again.
        // T19: replay blocks left by the previous contention only after taking the lock, in
        // fixed order (old first, then new). `try`, not wait: the other holder is a non-audio
        // diagnostic read, and blocking would open a priority-inversion window; on failure the
        // deferred blocks stay in their slots for the next block.
        let mut deferred: [Option<DeferredBlock>; BYPASS_SLOTS] = Default::default();
        let deferred_count = match hifishifter_plugin_core::sync::try_lock_or_recover(&self.bypass)
        {
            Some(mut slots) => slots.drain_into(&mut deferred),
            None => 0,
        };
        if deferred_count > 0 {
            // Replay needs the same lock; on failure put the blocks back (retry next round),
            // never lose a whole segment to one failed replay.
            if let Ok(mut capture) = self.capture.try_lock() {
                for slot in deferred.iter_mut().take(deferred_count) {
                    let Some(block) = slot.take() else { continue };
                    let input = crate::recorder::InputBlock {
                        start: block.start,
                        frames: block.frames,
                        sample_rate: f64::from(block.sample_rate),
                        planes: [Some(&block.planes[0]), Some(&block.planes[1])],
                        playing: block.ctx.playing,
                    };
                    let _ = capture.on_block_with_context(input, block.ctx);
                    self.blocks_replayed.fetch_add(1, Ordering::Relaxed);
                    // Return the whole block to the pool; its planes are reused later (no
                    // allocation).
                    self.recycle(block);
                }
            } else {
                // Edge case: the lock was taken again during replay; put the block back.
                self.requeue(&mut deferred, deferred_count);
            }
        }
        let Ok(mut capture) = self.capture.try_lock() else {
            // T19: park, do not drop. While a non-audio thread holds `capture`, copy the block
            // into a bypass slot; the next lock holder replays in block order. Drop (and count)
            // only when all slots are full.
            if self.defer_block(&block, ctx) {
                return CaptureBlockOutcome::Busy;
            }
            self.blocks_dropped.fetch_add(1, Ordering::Relaxed);
            return CaptureBlockOutcome::Busy;
        };
        if capture.is_stopped() {
            // Capture has ended (spares exhausted / rate change / limit); wait for promote.
            self.armed.store(false, Ordering::Release);
            self.capture_stream.store(0, Ordering::Release);
            return CaptureBlockOutcome::Stopped;
        }
        let ctx = BlockContext {
            capture_epoch: self.capture_epoch.load(Ordering::Acquire),
            ..ctx
        };
        let outcome = capture.on_block_with_context(block, ctx);
        // Give output arbitration a lock-free reading of the election result.
        if let Some(stream) = capture.elected_stream() {
            self.capture_stream.store(stream.code(), Ordering::Release);
        }
        match outcome {
            CaptureOutcome::Captured | CaptureOutcome::SilentInput => {
                // Mirror "recording has started" for lock-free readers (output arbitration).
                self.capture_started.store(true, Ordering::Release);
                self.recording_active.store(true, Ordering::Release);
                self.capture_epoch_has_samples
                    .store(true, Ordering::Release);
                CaptureBlockOutcome::Capturing
            }
            CaptureOutcome::NoPosition => CaptureBlockOutcome::NoPosition,
            // Standby or paused: nothing written, **no state change** ("stopping playback does
            // not end recording").
            CaptureOutcome::NotPlaying => {
                // Writing and monitoring are separate: a Resting block at start of playback
                // writes no samples (avoids duplicates) but still belongs to this pass, so
                // output must monitor the input, not the old take.
                if ctx.transport_active || ctx.start_window {
                    self.capture_started.store(true, Ordering::Release);
                    self.recording_active.store(true, Ordering::Release);
                } else {
                    self.recording_active.store(false, Ordering::Release);
                }
                CaptureBlockOutcome::NotPlaying
            }
            // Same range delivered twice: not new material, but not "host not playing" either.
            CaptureOutcome::Repeated => {
                if ctx.transport_active || ctx.start_window {
                    self.recording_active.store(true, Ordering::Release);
                }
                CaptureBlockOutcome::Repeated
            }
            CaptureOutcome::RateChanged
            | CaptureOutcome::OutOfSpares
            | CaptureOutcome::LimitReached => {
                // Record the reason: all three are "not a user stop" with different remedies
                // (change rate / free memory / raise limit). The audio thread cannot log.
                let reason = capture
                    .stopped_reason()
                    .unwrap_or(ClosedReason::RateChanged);
                if reason.is_notable() {
                    self.last_closed.store(reason.code(), Ordering::Release);
                }
                self.armed.store(false, Ordering::Release);
                self.capture_stream.store(0, Ordering::Release);
                CaptureBlockOutcome::Stopped
            }
        }
    }

    /// T19: parks one block in a bypass slot (audio thread: copy only, no allocation).
    /// Returns `false` when full (the caller counts it in `blocks_dropped`). Planes shorter
    /// than the declared frames are malformed input and treated as full, since growing them
    /// would allocate on the audio thread.
    fn defer_block(&self, block: &InputBlock<'_>, ctx: BlockContext) -> bool {
        let frames = block.frames;
        let enough = block
            .planes
            .iter()
            .any(|plane| plane.is_some_and(|plane| plane.len() >= frames));
        if !enough {
            return false;
        }
        // As above: the audio thread never waits; on failure count the block as dropped.
        let mut slots = match hifishifter_plugin_core::sync::try_lock_or_recover(&self.bypass) {
            Some(slots) => slots,
            None => return false,
        };
        let Some(free_index) = slots.free_index() else {
            return false;
        };
        // Zero-allocation key: planes come from the reuse pool (returned by `recycle`), so
        // capacity usually fits. Only an empty pool allocates once; a length shortfall happens
        // only when the block size changes. Malformed short planes count as full.
        let mut planes = slots.pop_spare_planes();
        for (index, plane) in block.planes.iter().enumerate() {
            match plane {
                Some(source) if source.len() >= frames => {
                    if planes[index].len() < frames {
                        planes[index].resize(frames, 0.0);
                    }
                    planes[index][..frames].copy_from_slice(&source[..frames]);
                }
                _ => {
                    if planes[index].len() < frames {
                        planes[index].resize(frames, 0.0);
                    } else {
                        planes[index][..frames].fill(0.0);
                    }
                }
            }
        }
        slots.slots[free_index] = Some(DeferredBlock {
            start: block.start,
            frames,
            sample_rate: block.sample_rate.round().max(0.0) as u32,
            planes,
            ctx,
        });
        true
    }

    /// T19: returns a replayed block (with its planes) to the reuse pool. The whole block is
    /// returned; when the pool is full (capacity = slot count) it is dropped.
    fn recycle(&self, block: DeferredBlock) {
        // No lock (rare: a diagnostic read holds it): skip the pool and free the planes, the
        // same degradation as a full pool.
        if let Some(mut slots) = hifishifter_plugin_core::sync::try_lock_or_recover(&self.bypass) {
            if slots.spare.len() < BYPASS_SLOTS {
                slots.spare.push(block);
            }
        }
    }

    /// T19: puts a block back in a slot after a failed replay (retried next round).
    fn requeue(&self, blocks: &mut [Option<DeferredBlock>; BYPASS_SLOTS], count: usize) {
        for slot in blocks.iter_mut().take(count) {
            let Some(block) = slot.take() else { continue };
            if let Some(mut slots) =
                hifishifter_plugin_core::sync::try_lock_or_recover(&self.bypass)
            {
                if let Some(index) = slots.free_index() {
                    slots.slots[index] = Some(block);
                }
            }
            // No lock: the block is dropped. The recorder treats it as a Gap, preferable to
            // making the audio callback wait on a lock.
        }
    }

    /// T19: blocks pending replay in the bypass slots (diagnostic).
    pub fn bypass_pending(&self) -> usize {
        self.bypass.lock_or_recover().pending()
    }

    /// T19: bypass counters, dropped and rescued blocks (diagnostic; used by test assertions).
    #[cfg(test)]
    pub fn bypass_counters(&self) -> (u64, u64) {
        (
            self.blocks_dropped.load(Ordering::Acquire),
            self.blocks_replayed.load(Ordering::Acquire),
        )
    }
    /// Non-audio thread: refills spare buffers, collects sealed segments and promotes a capture
    /// that **stopped by itself** into a take. Driven periodically by the caller because the
    /// audio thread cannot allocate. It must also run when unarmed (the capture stops itself
    /// at limit / spares exhausted / rate change, with no user action; an early exit would turn
    /// "auto stop" into "auto discard"), but it must not refill spares then, or an idle
    /// instance would hold `SPARE_BUFFERS` buffers (about 6 MB) forever.
    pub fn service(&self) {
        if !self.is_armed() {
            self.finish_auto_stopped();
            return;
        }
        let options = self.options();
        let rate = self.project_rate.load(Ordering::Acquire);
        if rate <= 0 {
            return;
        }
        let capacity = ((options.segment_sec * rate as f64).round() as usize).max(1);
        // T19: allocate outside the lock. Allocating up to `SPARE_BUFFERS` 8 s stereo buffers
        // (about 6 MB, zeroed) under the lock made every audio `try_lock` fail meanwhile and
        // lose whole blocks. Prepare the missing buffers first; under the lock only push them.
        let mut prepared = Vec::new();
        {
            let capture = self.capture.lock_or_recover();
            // Capture ended (spares exhausted / rate change / user stop): no refill, await promote.
            if capture.is_stopped() {
                return;
            }
            let missing = SPARE_BUFFERS.saturating_sub(capture.spare_count());
            drop(capture);
            prepared.reserve(missing);
            for _ in 0..missing {
                let Some(spare) = allocate_spare(capacity, 2) else {
                    // Budget short: not a silent failure; `status()` readings and the segment
                    // close reason report it.
                    break;
                };
                prepared.push(spare);
            }
        }
        if prepared.is_empty() {
            return;
        }
        let mut capture = self.capture.lock_or_recover();
        if capture.is_stopped() {
            // Capture ended before the prepared buffer was used: hand it back (drop returns the
            // budget).
            return;
        }
        for spare in prepared {
            if capture.spare_count() >= SPARE_BUFFERS {
                break;
            }
            capture.push_spare(spare);
        }
    }

    /// Promotes a capture that stopped by itself into a take (**non-audio threads only**: takes
    /// locks and writes disk). Returns whether it did. A user `stop()` does not come here.
    fn finish_auto_stopped(&self) -> bool {
        let (reason, segments) = {
            let mut capture = self.capture.lock_or_recover();
            if !capture.is_stopped() {
                return false;
            }
            let reason = capture.stopped_reason().unwrap_or(ClosedReason::Stopped);
            let segments = capture.finish(reason);
            capture.reset_after_promote();
            (reason, segments)
        };
        self.capture_stream.store(0, Ordering::Release);
        if segments.is_empty() {
            return false;
        }
        if self.promote(segments).is_err() {
            return false;
        }
        log::warn!(
            "[capture] self-stopped capture promoted into a take: reason={} armed={}",
            reason.as_str(),
            self.is_armed()
        );
        true
    }

    /// All capture readings in one lock acquisition (non-audio thread). One read, not three:
    /// each `capture` lock makes an audio `try_lock` fail, and a single snapshot is also
    /// self-consistent.
    fn capture_readings(&self) -> CaptureReadings {
        if !self.is_armed() {
            // Unarmed: skip the lock; nothing is recording and `capture` cannot grow.
            return CaptureReadings::default();
        }
        let capture = self.capture.lock_or_recover();
        let span = capture.span();
        let sample_rate = capture.sample_rate();
        let started = capture.is_started();
        CaptureReadings {
            started,
            phase: capture.phase(),
            limit_warning: capture.limit_warning(),
            // No recording readings in standby: they are all zero before playback, and "0.0 s
            // recorded" makes standby look like a failure.
            recording: started.then(|| RecordingStatus {
                captured_frames: capture.captured_frames(),
                sealed_segments: capture.sealed_len(),
                position: capture.last_position().unwrap_or(0),
                peak: capture.peak(),
                gaps: capture.gaps,
                spares: capture.spare_count(),
            }),
            span: span.map(|span| CaptureSpan {
                start_frame: span.start,
                end_frame: span.end,
                position_frame: capture.last_position().unwrap_or(span.end),
                block_frames: capture.last_block_frames(),
                sample_rate,
                runs: capture.covered_runs(),
            }),
        }
    }

    /// Summary of the material (the **projection** across all takes). Clips are counted from
    /// the projection, not summed per take: covered parts are no longer visible.
    pub fn material_summary(&self) -> Option<MaterialSummary> {
        let (captured_frames, sample_rate, pre_roll_frames) = {
            let takes = self.takes.lock_or_recover();
            if takes.iter().all(|take| take.segments.is_empty()) {
                return None;
            }
            let captured_frames: u64 = takes
                .iter()
                .flat_map(|take| take.segments.iter())
                .map(|segment| segment.filled as u64)
                .sum();
            let sample_rate = takes
                .iter()
                .flat_map(|take| take.segments.iter())
                .map(|segment| segment.sample_rate)
                .max()
                .unwrap_or(0);
            let pre_roll_frames = takes
                .iter()
                .map(|take| take.pre_roll_frames)
                .fold(0_u64, u64::saturating_add);
            (captured_frames, sample_rate, pre_roll_frames)
        };
        let summary = self.with_projection_cache(|cache| cache.summary.clone());
        Some(MaterialSummary {
            clips: summary.clips,
            captured_frames,
            covered_frames: summary.covered_frames,
            spanned_frames: summary.spanned_frames,
            sample_rate,
            pre_roll_frames,
        })
    }

    /// Read-only list of all takes (panel take list and "where is the recording" locating).
    pub fn take_summaries(&self) -> Vec<TakeSummary> {
        let takes = self.takes.lock_or_recover();
        let latest = takes.iter().map(|take| take.id).max();
        takes
            .iter()
            .map(|take| {
                let rate = take.sample_rate.max(1) as f64;
                let span = take.summary.spanned_frames;
                TakeSummary {
                    id: take.id,
                    active: Some(take.id) == latest,
                    clips: take.summary.clips,
                    span_sec: (span > 0).then(|| {
                        let start = take
                            .segments
                            .iter()
                            .map(|segment| segment.origin.max(0))
                            .min()
                            .unwrap_or(0);
                        (start as f64 / rate, (start + span as i64) as f64 / rate)
                    }),
                }
            })
            .collect()
    }

    /// Project span of the material (to move the viewport to the recording). The union over
    /// all takes: the latest take alone would jump to a short re-record.
    pub fn material_span(&self) -> Option<MaterialSpan> {
        self.with_projection(|input| {
            let mut start = i64::MAX;
            let mut end = i64::MIN;
            let mut sample_rate = 0_u32;
            for segment in input.iter().flat_map(|take| take.segments.iter()) {
                if segment.span().is_empty() || segment.has_nonfinite() {
                    continue;
                }
                let segment_start = segment.origin.max(0);
                let segment_end = segment.origin.saturating_add(segment.filled as i64);
                if segment_end <= segment_start {
                    continue;
                }
                start = start.min(segment_start);
                end = end.max(segment_end);
                sample_rate = sample_rate.max(segment.sample_rate);
            }
            (start < end).then_some(MaterialSpan {
                start_frame: start,
                end_frame: end,
                sample_rate,
            })
        })
    }

    /// Capture-side diagnostic snapshot (**try_lock**; non-audio thread). Not a blocking lock:
    /// diagnostics must never make the audio thread skip a block.
    pub fn capture_diagnostics(&self) -> Option<crate::recorder::CaptureDiagnostics> {
        self.capture
            .try_lock()
            .ok()
            .map(|capture| capture.diagnostics())
    }

    pub fn status(&self) -> CaptureStatus {
        let armed = self.is_armed();
        let take_count = self.takes.lock_or_recover().len();
        let readings = self.capture_readings();
        // "Standby" is its own state: armed but the host has not played; unlike "recording" it
        // waits for the user to press play.
        let preview = self.preview_active();
        let phase = if armed {
            readings.phase
        } else if take_count > 0 {
            CapturePhase::Stopped
        } else {
            CapturePhase::Standby
        };
        let phase_str = if preview { "preview" } else { phase.as_str() };
        let state = if preview {
            "recording"
        } else if armed {
            if phase.is_recording() {
                "recording"
            } else {
                "standby"
            }
        } else if take_count > 0 {
            "ready"
        } else {
            "empty"
        };
        CaptureStatus {
            state,
            phase: phase_str,
            standby: armed && !phase.is_recording() && !preview,
            recording: readings.recording,
            capture: readings.span,
            material: self.material_summary(),
            has_material: self.has_material(),
            span: self.material_span(),
            takes: self.take_summaries(),
            options: self.options(),
            take_count,
            active_take: self.latest_take(),
            host_ready: self.host_ready(),
            saw_context: self.saw_context.load(Ordering::Acquire),
            saw_input: self.saw_input.load(Ordering::Acquire),
            saw_offline: self.saw_offline.load(Ordering::Acquire),
            host_playing: self.host_playing(),
            unsupported_precision: self.precision_unsupported(),
            limit_warning: readings.limit_warning,
            stopped_reason: ClosedReason::from_code(self.last_closed.load(Ordering::Acquire))
                .filter(|reason| reason.is_notable())
                .map(ClosedReason::as_str),
        }
    }

    /// Render input of all material: `(timeline, regions, sources)`, the same types as the ARA
    /// path, so downstream is shared. `None` when there is nothing renderable (an empty
    /// timeline there means "not recorded yet"). Production uses
    /// `ExtensionOwner::capture_render_input` (which merges user curves); this geometry-only
    /// version serves tests and diagnostics.
    pub fn render_input(&self) -> Option<CaptureRenderInput> {
        let (timeline, sources) =
            self.with_projection_cache(|cache| (cache.timeline.clone(), cache.sources.clone()));
        if timeline.clips.is_empty() {
            return None;
        }
        // T14: the coverage start must be at the **earliest captured segment start**; later
        // means leading silence was dropped in projection (a source switch at playback).
        self.with_projection(|input| note_coverage_start_gap(input, &timeline));
        Some((timeline.clone(), regions_for(&timeline), sources))
    }

    /// Timeline + material for the session (does **not** build the render region). Before any
    /// recording the editor gets an **empty** timeline, not `None`.
    pub fn session_timeline(&self) -> (TimelineState, HashMap<String, Arc<CapturePcm>>) {
        self.with_projection_cache(|cache| (cache.timeline.clone(), cache.sources.clone()))
    }

    /// Builds the render region from the **given** timeline (the session's carries user
    /// curves, the store's has only geometry: render uses the former's curves and the latter's
    /// PCM).
    pub fn regions_for_timeline(
        &self,
        timeline: &TimelineState,
    ) -> Vec<crate::types::CaptureRegion> {
        regions_for(timeline)
    }

    pub fn material_sources(&self) -> HashMap<String, Arc<CapturePcm>> {
        self.with_projection_cache(|cache| cache.sources.clone())
    }

    /// Content id to stable analysis fingerprint (first 8 BLAKE3 bytes).
    pub fn content_fingerprints(&self) -> HashMap<String, u64> {
        self.with_projection_cache(|cache| cache.fingerprints.clone())
    }

    /// Project anchor of this feed stream (**lock-free**, callable from the audio thread). `hint`
    /// is the position the host reported on this block: the playhead in a preview, the previous one
    /// in Render As. So `Auto` does not anchor at it in the pinned domain: without a content match
    /// it returns `None` and the caller passes through instead of guessing.
    pub fn feed_anchor(
        &self,
        hint: i64,
        policy: crate::project_map::AnchorPolicy,
    ) -> Option<crate::project_map::FeedAnchor> {
        self.project_map.anchor(hint, policy)
    }

    /// Same as [`Self::feed_anchor`], but this block's samples are looked up in the tape index.
    /// `candidate_zeros` are the caller's live candidates; the continuations answer them one by
    /// one. In the `Pinned` domain `Auto` does not anchor at `hint`.
    pub fn feed_anchor_alignment_probe(
        &self,
        hint: i64,
        policy: crate::project_map::AnchorPolicy,
        block: Option<crate::tape_index::ProbeBlock<'_>>,
        domain: crate::project_map::AnchorPositionDomain,
        candidate_zeros: &[i64],
    ) -> crate::project_map::AnchorOutcome {
        self.project_map
            .alignment_probe(hint, policy, block, domain, candidate_zeros)
    }

    /// Checks a final content anchor against this block: the samples must still agree.
    pub fn alignment_continuation(
        &self,
        block: &crate::tape_index::ProbeBlock<'_>,
        zero: i64,
    ) -> Option<f32> {
        self.project_map.alignment_continuation(block, zero)
    }

    /// Project frame of a content origin. The origin has no end; the segment table says what is
    /// covered.
    pub fn project_frame_for_origin(
        &self,
        origin: &crate::project_map::AnchorOrigin,
        feed_tape: i64,
    ) -> Option<i64> {
        self.project_map.project_frame_for_origin(origin, feed_tape)
    }

    /// Publishes the content index (**not on the audio thread**, together with `raw_tape`).
    pub fn publish_tape_probe(&self, samples: Arc<dyn crate::tape_index::TapeSamples>) {
        self.project_map
            .publish_probe(crate::tape_index::TapeProbe::new(samples).map(Arc::new));
    }

    /// Publishes an index that is built already (together with `raw_tape`).
    pub fn publish_tape_probe_object(&self, probe: Arc<crate::tape_index::TapeProbe>) {
        self.project_map.publish_probe(Some(probe));
    }

    /// Withdraws the content index (material cleared / before a take change).
    pub fn clear_tape_probe(&self) {
        self.project_map.publish_probe(None);
    }

    /// Generation of the current map (diagnostic; `0` = never published).
    pub fn project_map_revision(&self) -> u64 {
        self.project_map.revision()
    }
    /// **Diagnostics / tests only**: publishes a map directly (production derives it via
    /// [`Self::publish_project_map`]). Not `#[cfg(test)]` because cross-crate tests compile
    /// this crate as a normal dependency; `for_test` and `#[doc(hidden)]` mark the boundary.
    #[doc(hidden)]
    pub fn publish_project_map_for_test(
        &self,
        revision: u64,
        segments: &[crate::project_map::ProjectMapSegment],
    ) {
        self.project_map.publish(revision, segments);
    }

    /// Recomputes and publishes the map at once (call after `promote` / `restore_manifest`).
    /// Explicit because the audio thread never builds the projection cache; waiting for a
    /// non-audio caller would leave the first preview unmapped (pass-through).
    pub fn publish_project_map(&self) {
        let revision = self.revision.load(Ordering::Acquire);
        let segments = self.with_projection(timeline::project_map_from_takes);
        self.project_map.publish(revision, &segments);
    }

    /// The material's **unprocessed** PCM as a ready-to-publish snapshot ("raw tape"), shaped
    /// like `CaptureTape` so the audio thread has a single branch. Laid out in `timeline` with
    /// the projection's coverage rules; allocated on the publisher side (not real-time).
    pub fn raw_tape(&self) -> Option<CaptureTape> {
        self.with_projection(timeline::raw_tape)
    }

    /// Promotes sealed segments into a take.
    fn promote(&self, segments: Vec<Segment>) -> Result<u64, String> {
        let mut capture = self.capture.lock_or_recover();
        let mut all = segments;
        all.extend(capture.drain_sealed());
        // Read before `reset_after_promote`: the pre-roll and parked counts are zeroed by it.
        let diagnostics = capture.diagnostics();
        let epoch = capture.epoch();
        capture.reset_after_promote();
        drop(capture);
        self.capture_stream.store(0, Ordering::Release);
        if all.is_empty() {
            return Err("nothing was captured".into());
        }
        let id = self.next_take_id.fetch_add(1, Ordering::AcqRel);
        let sample_rate = all[0].sample_rate;
        if all.iter().any(|segment| segment.sample_rate != sample_rate) {
            log::error!(
                "[capture] take {id}: segments disagree on sample rate; using {sample_rate} Hz \
                 for the take. This should be impossible (the recorder stops on rate change)."
            );
        }
        let content_hash = sidecar::content_hash(&all);
        let content_id = content_id_for_hash(&content_hash);
        for segment in &mut all {
            segment.source_key = Some(content_id.clone());
        }
        // Needed log (see the design notes): `pre_roll_frames == 0` after a start window means
        // the coverage start sits at the content start, so playback switches from host audio
        // to the processed result there. I-1 reading: is there a false hole in this recording?
        //   * `frames` / `rate`: material length;
        //   * `coverage`: ranges really copied; `gaps` are the holes between them;
        //   * `lead_in`: offset of the first frame that is ours (must be 0 or a real loss).
        // `lead_in` near `first_signal_at` means the coverage table is right; clearly larger
        // means a real recording was declared a hole.
        let lead_in = timeline::lead_in(&all);
        let rate = sample_rate.max(1) as f64;
        let (coverage_ranges, coverage_gaps) = coverage_shape(&all);
        // False hole: non-zero samples before `lead_in` mean a real recording was declared a
        // hole (playback falls back to host audio there). ERROR level: the fault is in the
        // coverage table.
        if lead_in.falsified {
            log::error!(
                "[capture] take {id}: FALSIFIED LEAD-IN — coverage claims the first {} frame(s) \
                 are not ours, but the first non-zero sample is at {} ({:.3}s). Playback will fall \
                 back to host audio there and switch sources at the boundary (that is the click)",
                lead_in.synthetic_frames,
                lead_in.first_signal_sec.unwrap_or(0.0) * rate,
                lead_in.first_signal_sec.unwrap_or(0.0),
            );
        }
        log::warn!(
            "[capture] take {id}: frames={} ({:.3}s) rate={} coverage={} gaps={} \
             lead_in={} ({:.3}s) first_signal_at={} pre_roll_frames={} pending_stashed={} \
             bridged_window_blocks={} resync_bridged_frames={} counted_blocks={} \
             counted_frames={} rebases={} rebased_frames={} falsified_lead_in={}",
            all.iter().map(|segment| segment.filled as u64).sum::<u64>(),
            all.iter().map(|segment| segment.filled as u64).sum::<u64>() as f64 / rate,
            sample_rate,
            coverage_ranges,
            coverage_gaps,
            lead_in.synthetic_frames,
            lead_in.synthetic_frames as f64 / rate,
            lead_in
                .first_signal_sec
                .map(|sec| format!("{sec:.3}s"))
                .unwrap_or_else(|| "none".to_owned()),
            diagnostics.pre_roll_frames,
            diagnostics.pending_stashed,
            diagnostics.bridged_window_blocks,
            diagnostics.resync_bridged_frames,
            diagnostics.counted_blocks,
            diagnostics.counted_frames,
            diagnostics.rebases,
            diagnostics.rebased_frames,
            u8::from(lead_in.falsified),
        );
        if diagnostics.pre_roll_frames == 0
            && (diagnostics.pending_stashed > 0 || diagnostics.bridged_window_blocks > 0)
        {
            log::warn!(
                "[capture] take {id}: the start window was observed ({} stashed block(s), \
                 {} bridged window block(s)) but no silent lead-in was recorded; \
                 the snapshot starts at the content start, not at the playback start",
                diagnostics.pending_stashed,
                diagnostics.bridged_window_blocks
            );
        }
        let (_, summary) = timeline::build(&all, id, 120.0);
        // Persist at promote, not in `getState`: a one-off write of tens of MB must not repeat
        // at every host autosave.
        let sidecar = sidecar::default_dir().and_then(|dir| {
            match sidecar::write_with_hash(&dir, id, &content_hash, &all) {
                Ok(path) => Some(path),
                Err(error) => {
                    // A failed write must not lose the recording: memory still holds it, only
                    // restart recovery is lost.
                    log::warn!("[capture] take {id} was not persisted: {error}");
                    None
                }
            }
        });
        let take = CaptureTake {
            id,
            epoch,
            sample_rate,
            content_id,
            content_hash,
            segments: all,
            summary,
            pre_roll_frames: diagnostics.pre_roll_frames,
            sidecar,
        };
        let mut takes = self.takes.lock_or_recover();
        // Keep old takes so the user can compare; memory is bounded by `max_duration_sec` and
        // the global budget, explicit cleanup by `clear()`.
        takes.push(take);
        drop(takes);
        self.material_epoch.store(epoch, Ordering::Release);
        // Advance the revision: timeline, raw tape and synthesis all restart.
        self.refresh_material_present();
        self.bump_revision();
        Ok(id)
    }
}

/// All capture readings from one lock acquisition (see [`CaptureStore::capture_readings`]).
#[derive(Debug, Clone, Default, PartialEq)]
struct CaptureReadings {
    /// Whether the host has played at least one block (`false` = standby).
    started: bool,
    phase: crate::recorder::CapturePhase,
    /// Less than 10 s to the single-recording limit.
    limit_warning: bool,
    /// Recording readings (`None` when unarmed).
    recording: Option<RecordingStatus>,
    span: Option<CaptureSpan>,
}

/// Outcome of this block on the Capture path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureBlockOutcome {
    Idle,
    Capturing,
    Busy,
    NoPosition,
    /// Host not playing: block not written (standby or paused).
    NotPlaying,
    Repeated,
    /// Capture ended (awaiting promote).
    Stopped,
}

impl CaptureBlockOutcome {
    /// Stable code (diagnostics only). **Append only, never change.**
    pub fn code(self) -> u8 {
        match self {
            CaptureBlockOutcome::Idle => 0,
            CaptureBlockOutcome::Capturing => 1,
            CaptureBlockOutcome::Busy => 2,
            CaptureBlockOutcome::NoPosition => 3,
            CaptureBlockOutcome::NotPlaying => 4,
            CaptureBlockOutcome::Stopped => 5,
            CaptureBlockOutcome::Repeated => 6,
        }
    }
}

/// Allocates an empty segment buffer charged to the global PCM budget; returns `None` when
/// the reservation fails (an exhausted budget must stop recording, not OOM).
fn allocate_spare(capacity: usize, channels: u8) -> Option<Segment> {
    let bytes = capacity.checked_mul(channels as usize)?.checked_mul(4)?;
    let reservation = hifishifter_plugin_core::budget::global_budget().reserve(bytes)?;
    Some(Segment {
        origin: 0,
        sample_rate: 0,
        planes: vec![vec![0.0; capacity]; channels as usize],
        filled: 0,
        loss: crate::recorder::SegmentLoss::First,
        loop_start: None,
        loop_end: None,
        pass_id: 0,
        source_key: None,
        peak: [0.0; 2],
        closed: ClosedReason::Full,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: Some(reservation),
    })
}

/// Take segments to source PCM: **one source per take** (keyed by [`timeline::source_id`]);
/// a clip can span segments (see `timeline.rs`). Render input of captured material:
/// timeline + 1:1 regions + source PCM table. A type alias so the order of the three return
/// values (a contract of this path) cannot be swapped silently.
pub type CaptureRenderInput = (
    TimelineState,
    Vec<crate::types::CaptureRegion>,
    HashMap<String, Arc<CapturePcm>>,
);

/// Coverage shape of one recording: `(range count, hole count)`. One range and no holes is
/// healthy; more ranges mean holes, each side a host-audio/processed switch (random clicks).
/// `lead_in` covers only the start of the first range; this counts the holes in the middle.
fn coverage_shape(segments: &[crate::recorder::Segment]) -> (usize, usize) {
    let mut ranges = 0_usize;
    let mut gaps = 0_usize;
    for segment in segments {
        if segment.coverage_overrun || segment.coverage_len == 0 {
            // No record (old file / slots exhausted) = whole segment captured: one range, no hole.
            ranges += 1;
            continue;
        }
        let len = segment.coverage_len.min(segment.coverage.len());
        ranges += len;
        // Gaps between adjacent ranges, plus those before the segment head and after its tail.
        let mut previous_end = 0_usize;
        for range in &segment.coverage[..len] {
            if range.start > previous_end {
                gaps += 1;
            }
            previous_end = range.end;
        }
        if previous_end < segment.filled {
            gaps += 1;
        }
    }
    (ranges, gaps)
}
/// Logs when the projected coverage start is later than the **earliest captured segment
/// start** (leading silence was dropped in projection). Read-only diagnostic (T14).
fn note_coverage_start_gap(takes: &[ProjectionTake<'_>], timeline: &TimelineState) {
    let earliest_segment = takes
        .iter()
        .flat_map(|take| take.segments.iter())
        .filter(|segment| !segment.span().is_empty() && !segment.has_nonfinite())
        .map(|segment| segment.origin.max(0))
        .min();
    let Some(segment_start) = earliest_segment else {
        return;
    };
    let rate = takes
        .iter()
        .flat_map(|take| take.segments.iter())
        .map(|segment| segment.sample_rate)
        .max()
        .unwrap_or(0);
    if rate == 0 {
        return;
    }
    let Some(clip_start_sec) = timeline
        .clips
        .iter()
        .map(|clip| clip.start_sec)
        .reduce(f64::min)
    else {
        return;
    };
    let clip_start = (clip_start_sec * rate as f64).round() as i64;
    // One block (20 ms); below it is alignment error, not worth reporting.
    let grace = (rate as i64 / 50).max(1);
    if clip_start > segment_start.saturating_add(grace) {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "capture.coverage-start-gap",
            format_args!(
                "[capture] the earliest captured segment starts at frame {segment_start} but \
                 the published coverage starts at {clip_start} ({} frames later); the silent \
                 lead-in was dropped during projection, so playback will switch sources there",
                clip_start.saturating_sub(segment_start)
            ),
        );
    }
}

/// Synthesizes ARA-shaped playback regions from the timeline. Reuses `AraPlaybackRegion`
/// because capture clips map 1:1 to it, so the downstream render path needs no change.
fn regions_for(timeline: &TimelineState) -> Vec<crate::types::CaptureRegion> {
    timeline
        .clips
        .iter()
        .filter_map(|clip| {
            let take = clip.active_take();
            let source = take.source_path.clone()?;
            Some(crate::types::CaptureRegion {
                name: Some(clip.name.clone()),
                audio_source_persistent_id: source,
                audio_modification_persistent_id: clip.id.clone(),
                region_sequence_index: Some(0),
                // The capture timeline has a single synthetic sequence and no host handle.
                sequence_model_ref: None,
                start_in_modification_time: take.source_start_sec,
                duration_in_modification_time: take.source_end_sec - take.source_start_sec,
                start_in_playback_time: clip.start_sec,
                duration_in_playback_time: clip.length_sec,
                is_timestretch_enabled: false,
                has_content_based_fade_at_head: false,
                has_content_based_fade_at_tail: false,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
