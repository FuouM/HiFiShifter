//! Per-entry extension ownership. Strong references are kept by the entry builder and do not
//! dangle on component destruction.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/mod.md

use super::ownership::{region_owners, RegionKey};
use ara2_bridge::core::{ApiGeneration, AraError};
use ara2_bridge::plugin::{ExtensionBinding, ExtensionRoles};
use hifishifter_capture::recorder::{
    BlockContext, BlockSplit, PositionSource, ProcessStream, SubBlock, TransportPhase,
};
use hifishifter_plugin_core::sync::MutexExt;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering,
};
use std::sync::{Arc, Mutex};

// Moved code keeps the pre-split `super::document` spelling (`super` was `render`); re-bind
// the sibling modules here.
use super::{document, input, ownership, preparation, transport};

mod ara;
mod binding;
mod binding_retry;
mod capture;
mod declick;
mod diagnostics;
mod host_clock;
mod host_link;
mod lifecycle;
mod playback;
mod processing_pass;
mod render_block;
mod restore;
mod roles;
mod rt_cell;
mod rt_events;
mod session;
mod stream;
mod timebase;
mod trace;
mod types;

// Value types and diagnostic-ring readouts are re-exported here; submodules and tests use bare names.
use binding_retry::*;
use processing_pass::*;
use restore::*;
use rt_cell::RtCell;
use rt_events::*;
use stream::*;
use trace::*;
use types::*;

// Already `pub(crate)` (other modules use `render::extension::X`): re-export here so the
// visibility does not silently narrow.
pub use render_block::RenderOutcome;
// BlockEvidence / InstanceMode are part of the shells' process/test API (capture_observe /
// render_block signatures and audio-boundary tests), so they are `pub` with the methods.
pub(crate) use types::{
    classify_host_audio, CaptureOutput, CaptureStage, HostAudioFacts, HostAudioReading,
    HostAudioState, HostAudioStatus, RestoreIdentityVerdict, ScopeSource, SnapshotSource,
};
pub use types::{BlockEvidence, InstanceMode};
pub(crate) use types::{RepeatRenderGate, RepeatVerdict};
// Only tests count this cap (`bound_tests` runs the "missing source" rounds through a full gate).
#[cfg(test)]
pub(crate) use types::REPEAT_RENDER_LIMIT;

/// Native interfaces and read-only metadata belong to the real component; caches are not reused
/// across its document / assignment / host changes.
#[derive(Default)]
pub struct ExtensionOwner {
    pub(crate) startup: crate::startup::StartupTrace,
    binding: Mutex<Option<ExtensionBinding>>,
    /// Retired extension instance storage. Not dropped at once: the host may still hold the old
    /// `ARAPlugInExtensionInstance*` and send final `removePlaybackRegion` calls after the next
    /// bind (use-after-free); freed when the owner is destroyed.
    retired: Mutex<Vec<ExtensionBinding>>,
    /// Host self-reported identity `(name, version)` from the entry (VST3 `IHostApplication`,
    /// CLAP `clap_host_t`). Diagnostic fact only, one reader path (`ExtensionOwner::host_app_name`);
    /// never branch on the host name.
    host_self_report: Mutex<Option<(String, String)>>,
    /// Document id of the latest bind (diagnostics only; `0` = never bound). Kept apart from
    /// `document`, which is cleared when the document closes.
    bound_document_id: AtomicU64,
    document: Mutex<Option<std::sync::Weak<super::document::DocumentSession>>>,
    /// This instance has ever bound an ARA document successfully (monotonic: once true it never
    /// falls back). Separates "host never bound" from "bound, document destroyed" so the error
    /// wording is truthful; `document_closed()` deliberately does not clear it.
    bound_once: std::sync::atomic::AtomicBool,
    assignments: Mutex<HashMap<i32, Vec<RegionKey>>>,
    sequences: Mutex<HashMap<i32, Vec<u64>>>,
    /// Version of this instance's assignment: advanced only by this instance's assignment
    /// observer. Instance-level on purpose: the document-level `DocumentSession::scope_revision`
    /// would tie up to 52 unrelated instances together and let one instance's assignment churn
    /// revoke another's host enumeration authorization. Atomic: read on audio-adjacent paths.
    assignment_revision: AtomicU64,
    role: AtomicI32,
    roles: AtomicI32,
    /// Run mode of this instance (`InstanceMode::raw()`). Atomic because
    /// `audio_process_inner` reads it per block on the audio thread (no locks). Monotonic: both
    /// values are facts about the past; the only exception is a host binding after `setActive`,
    /// where `Ara` overwrites and rightly wins.
    binding_mode: AtomicI32,
    /// After an ARA bind, an already open view needs a fresh bootstrap (the window may open
    /// before binding when `hostKind` could only say `ara_only`/`capture`); the view timer pushes
    /// `plugin_bootstrap_changed` when it sees this flag.
    bootstrap_changed: AtomicBool,
    /// Times the companion layer's "already bound" state was reset and rebuilt (diagnostics).
    /// Normally once per project lifetime; steady growth means the host keeps rebinding.
    companion_resets: std::sync::atomic::AtomicU64,
    /// Result of the last "restore host persisted state" (`RESTORE_*`), so the UI and the
    /// diagnostics bundle can say whether parameters were read back (a merge failure used to
    /// leave only one `log::warn!`).
    restore_status: std::sync::atomic::AtomicU8,
    /// Real cause of the latest restore failure (bounded; cleared on success).
    restore_error: Mutex<Option<String>>,
    /// The component channel already wrote a complete state (this instance). The controller's
    /// `getState` would otherwise write the same payload a second time (field: one 251 KB JSON
    /// twice in the project file); it writes a 1-byte marker instead and recognizes it on read.
    /// Per instance, not process-global, so one project's save never excuses another's.
    component_state_saved: std::sync::atomic::AtomicBool,
    /// Readable reason the restore payload is still pending but not yet mergeable (cleared on
    /// success/failure). "Document not ready" is not a failure; the UI reports `restore_pending`.
    restore_pending_reason: Mutex<Option<String>>,
    /// Times a persisted state was merged successfully (diagnostics).
    restore_applied_generation: std::sync::atomic::AtomicU64,
    /// Whether another instance on the document holds the `PLAYBACK_RENDERER` role. An atomic
    /// because `is_editor_only()` is evaluated lock-free on the audio thread
    /// (`vst3.rs::audio_process`); the document pushes it on each bind/assignment change.
    /// REAPER (editor + playback instances) => true => keep passing through; Cubase with a single
    /// `[editor, view]` instance => false => this instance takes over rendering.
    playback_covered: std::sync::atomic::AtomicBool,
    /// Times the instance rebound to another document after a close (diagnostics; verifies T6:
    /// stays 0 without rebinding).
    rebind_generation: std::sync::atomic::AtomicU64,
    /// Times the instance was promoted to renderer because no instance held the playback role
    /// (diagnostics; verifies T11, since the matching WARN is rate limited).
    promoted_to_renderer: std::sync::atomic::AtomicU64,
    closed: std::sync::atomic::AtomicBool,
    writer_id: AtomicU64,
    /// Current editing backend; `None` = no native extension bound yet (unlike
    /// `HostBackend::AraOnly`, "host explicitly gives ARA only"). Stored as
    /// [`crate::host::adapter::HostBackend`], not `Arc<NativeHost>`, so the generic layer does not
    /// depend on REAPER types and callers must call `reaper()` and handle `None`.
    host: Mutex<Option<crate::host::adapter::HostBackend>>,
    host_geometry: Mutex<Option<CachedHostGeometry>>,
    /// Region -> host item binding evidence and backoff (WP-9). Per instance, not per document,
    /// so one instance's failure does not stall 53 unrelated ones (same rule as
    /// `assignment_revision`).
    binding_retry: Mutex<BindingRetry>,
    /// Effective mute of each real single-region playback instance; `process` reads only the
    /// atomic and never queries the host or clears parameters.
    host_item_muted: std::sync::atomic::AtomicBool,
    /// Whether the host currently routes this instance's audio through the signal chain
    /// ([crate::host::reaper::FxBypass] encoding). Atomic: `prepare` may fire from any thread and
    /// must not lock to read a tri-state. Default 0 (unknown) keeps pre-change behaviour (render
    /// as usual). A flip also invalidates the render input, done in one place by
    /// [Self::sample_host_bypass]. Only definite readings are stored; a failed read keeps the last
    /// verdict and staleness is decided by `host_bypass_verdict_ms` / [Self::fresh_host_bypass].
    host_bypass: AtomicU8,
    /// Time of the last definite bypass verdict (ms since process start; `0` = never). A
    /// timestamp, not a bool: "was read" differs from "still valid" (see [Self::fresh_host_bypass]).
    host_bypass_verdict_ms: AtomicU64,
    /// Time of the last attempt to sample the bypass reading (ms; `0` = never). Throttled
    /// separately: enumeration backs off to 4 s, but a user bypass must be seen within a UI tick.
    host_bypass_sample_ms: AtomicU64,
    /// Test only: age the bypass reading by this many ms (`0` = none). A separate offset because
    /// a timestamp cannot be moved before process start, so "aging by 60 s" would saturate.
    #[cfg(test)]
    bypass_age_override_ms: AtomicU64,
    /// Sample rate declared by the host in `setupProcessing` (Hz; `0` = not declared). The
    /// snapshot is chosen by this authoritative rate; non-native rates are linearly resampled by
    /// `PlaybackSnapshot::copy_block` (`process` once rejected rates other than 44.1/48k).
    setup_sample_rate: AtomicI32,
    /// Speaker arrangement negotiated in `setBusArrangements` (`kMono` = 1 / `kStereo` = 3);
    /// default `kStereo`. `getBusArrangement` must report it instead of always `kStereo`.
    bus_arrangement: AtomicU64,
    prepared: Mutex<Option<PreparedVersion>>,
    /// The published snapshot really exists (true on publish, false when the input is actually
    /// revoked). Separate from `prepared` ("which input version"): "input temporarily revoked" and
    /// "content changed" need opposite handling, and it is not derived from
    /// `snapshot.is_ready()`, which `clear()` and "never renders again" both rewrite (see the
    /// version gate in `prepare_job`).
    published_once: AtomicBool,
    /// Consecutive "save request arrived before the host graph was ready" count. Counted because
    /// every normal load hits it once (81 noise lines in the field); a streak still raises one
    /// WARN, since then users keep saving the previous snapshot.
    save_before_ready: AtomicU32,
    /// Consecutive "this round does not count" count (see `ExtensionOwner::defer_round`). A
    /// monotonic streak with no `published` is the evidence of a stall ("slow" resets to 0).
    /// Per instance: a document-level count would average a stalled instance away.
    defer_streak: AtomicU32,
    /// Reason of the previous Deferred: the same reason repeating escalates to WARN (WP-7).
    defer_reason: Mutex<Option<&'static str>>,
    /// Generation of the document's latest settle (written by
    /// [`super::document::DocumentSession::publish_generation`]); `fetch_max` semantics.
    pending_generation: AtomicU64,
    /// Generation up to which this instance has refreshed host geometry/bypass/assembly (a
    /// generation, not a bool, so a generation arriving mid-refresh is handled; same rule as
    /// `presentation_revision`).
    refreshed_generation: AtomicU64,
    /// Version seen by the last decision, whether or not that round rendered. Separate from
    /// `prepared` (advances only on publish): a superseded round would otherwise advance nothing
    /// and every decision would say "changed", making real edits look like retries.
    last_decision: Mutex<Option<PreparedVersion>>,
    /// Gate against rendering the same version repeatedly (I8). Per instance: self-excitation
    /// is per instance and each instance has its own `PreparedVersion` components.
    repeat_gate: Mutex<RepeatRenderGate>,
    /// Test only: times `prepare()` really entered re-queueing. Incremented after
    /// `renders_playback()`, so a test can assert the playback instance was notified when the
    /// editor instance triggers.
    #[cfg(test)]
    prepare_requests: AtomicU64,
    pub snapshots: [super::snapshot::SnapshotPublisher; 2],
    /// MIDI audition schedule (read-only; lock-free and allocation-free on every audio thread,
    /// see `RtCell`), rebuilt by the background preparation from the timeline.
    pub midi_preview: RtCell<hifishifter_kernel::midi_preview::MidiPreviewSchedule>,
    /// Audio-thread diagnostics queued for the heartbeat (pass boundary lines; see `rt_events`).
    rt_events: RtEventRing<RtLogEvent>,
    /// Latest-wins "no project mapping" note (`0` = none; see `encode_no_mapping`).
    pending_no_mapping: AtomicU8,
    /// Unprocessed PCM of the active Capture take, shaped like the result (a `PlaybackSnapshot`).
    /// Gives the output fallback order "processed -> raw -> passthrough outside range", so any
    /// intermediate state has sound. Separate from `snapshots`: the processed result is reissued
    /// per curve edit, the raw tape only when the take changes.
    pub raw_tape: super::snapshot::SnapshotPublisher,
    /// Stable token of this block's output source (kind + snapshot generation); the audio thread
    /// detects source switches with it. Per stream, same granularity as `declick`, because
    /// prefetch and realtime blocks alternate.
    output_token: [AtomicU64; 3],
    /// Output seam state of each process stream.
    declick: [OutputDeclickState; 3],
    /// B0: block ledger of output seams (audio thread writes atomics, the UI thread prints
    /// `[click]`). A ledger, not a counter: the five click mechanisms (false silence, empty
    /// fallback, linear crossfade, first block as-is, position jump) are told apart only by
    /// several readings on the same block.
    click: crate::render::click::ClickLedger,
    /// Merger of `[click]` readouts (non-realtime thread). State lives here because the merge
    /// window must span timer ticks (see `capture::log_click_report`).
    click_readout: Mutex<capture::ClickReadout>,
    /// B0: coverage readout of this block's layered copy (written by the audio thread, consumed
    /// by `apply_output_declick`). Per stream, since prefetch and realtime alternate.
    layered_probe: [LayeredProbeCell; 3],
    /// Material generation of the published processed result (`0` = never). Explicit rather
    /// than unpacked from `capture_prepared` (`revision ^ (edit << 32)`), which breaks if the
    /// generation grows past 32 bits.
    capture_ready_revision: AtomicU64,
    /// Material generation of the published raw tape (`0` = never).
    raw_tape_revision: AtomicU64,
    /// Material generation already warned about "material but no processed result" (`0` = none).
    /// A state, not an event: warn once per generation instead of every 100 ms heartbeat.
    pending_reported_revision: AtomicU64,
    /// Block geometry of each process stream. NEVER compare across streams: the SDK allows
    /// `kRealtime` and `kPrefetch` to alternate on one instance (`ivstaudioprocessor.h:138-143`),
    /// and a shared `last_block_start` would make a repeated realtime block look like an advance
    /// (the gate then replays a short segment, "the first 0.7 s repeats") and split capture's
    /// `expected_next` into one segment per block.
    streams: [StreamGeometry; 3],
    /// Latest advance verdict of the realtime stream only (old tests / diagnostics; always false
    /// on ARA instances).
    realtime_flow: AtomicBool,
    /// Range the realtime stream last actually wrote content for; suppresses same-range repeats at
    /// a stopped cursor.
    rt_last_emitted_start: AtomicI64,
    /// T3: position the realtime stream last actually read from the snapshot (detects read-cursor jumps).
    rt_last_read_position: AtomicI64,
    /// T3: frames actually read last time; the expected continuation is "previous start + its
    /// frames", else every normal advance counts as a jump.
    rt_last_read_frames: AtomicU32,
    /// This block requires a forced seam fade (read-position jump inside one source).
    force_declick: [AtomicBool; 3],
    /// Pass number (`StreamGeometry::pass`) of the last write. `read_position_jump` compares
    /// against "previous start + frames"; across passes that difference is not a read-cursor jump
    /// and the previous tail belongs to another position, so crossfading it would add a click.
    rt_last_read_pass: AtomicU64,
    rt_last_emitted_frames: AtomicU32,
    rt_last_emitted_valid: AtomicBool,
    /// Previous block's `kRecording` bit per process stream (rising-edge overwrite).
    stream_recording: [AtomicBool; 3],
    /// Block-level diagnostic counts: blocks received, `kPlaying` blocks, blocks whose position
    /// advanced without the playing bit, blocks cleared by the gate.
    blocks_seen: AtomicU64,
    blocks_playing: AtomicU64,
    blocks_flow_without_playing: AtomicU64,
    gate_cleared: AtomicU64,
    /// Times the gate closed on a block while the transport was rolling
    /// (`TransportPhase::Rolling`). `gate_cleared` rises every block on stop (correct), so it is no
    /// defect evidence; "position moving but whole block zeroed" is structural error and this
    /// should stay 0 (the gate must be open when `emit_allowed` holds).
    gate_cleared_rolling: AtomicU64,
    /// Gate for grabbing the first snapshot: reset on success, exponential backoff on failure
    /// (see [`FirstSnapshotGate`]).
    first_snapshot_gate: Mutex<FirstSnapshotGate>,
    /// A `prepare_job` of this instance is running or pending (notification merge gate). Not
    /// derived from `worker.state().0`, the mailbox busy flag, which counts any queued work and
    /// could silently drop a real dirtying; only own jobs count.
    prepare_inflight: AtomicBool,
    /// This instance's render input is marked dirty (to recompute). Document-level changes only
    /// notify and never wait: true => someone will recompute this round; false => the version gate
    /// says "up to date". Read by diagnostics and tests.
    render_dirty: AtomicBool,
    /// Reason of the latest dirtying ([`RenderDirtyReason`] code; diagnostics).
    render_dirty_reason: AtomicU8,
    /// Whether the offline pass's first-block wait was already spent (reset at each
    /// `setProcessing(true)`). Offline preparation is asynchronous and the first offline block often
    /// lands before the snapshot is published (it used to be zeros: a silent export); waiting a
    /// few seconds once is right, and not again, so a never-converging session cannot hang the export.
    offline_first_block_waited: AtomicBool,
    /// Re-queue gate after a version is superseded (see the `Retry` branch of `prepare_job`);
    /// without it an import firing many region updates makes `prepare_job` spin
    /// ("published -> version changed -> re-queue -> ..."). Holds the next allowed retry time in
    /// monotonic ms (`0` = none pending): a time, not a count, so the 20 ms tick asks with one
    /// atomic read.
    retry_at_ms: AtomicU64,
    /// Current backoff tier (see [`PREPARE_RETRY_BACKOFF_MS`]).
    retry_step: AtomicU32,
    /// Blocks where an ARA instance fell back to layered (host audio) because the snapshot was
    /// not ready: times host audio replaced our sound. Should stay 0 after T9/T10; a rise means
    /// snapshot clearing / synthesis dropping is back.
    bound_snapshot_fallback: AtomicU64,
    /// The same counts, per process stream.
    stream_blocks: [AtomicU64; 3],
    stream_playing_blocks: [AtomicU64; 3],
    stream_flow_without_playing: [AtomicU64; 3],
    stream_gate_cleared: [AtomicU64; 3],
    /// Per-stream phase counts and position-source counts (diagnostics).
    stream_resting_blocks: [AtomicU64; 3],
    stream_rolling_blocks: [AtomicU64; 3],
    continuous_used: AtomicU64,
    music_used: AtomicU64,
    /// I-2: previous output arbitration tier and whether it was recorded (`0` encodes `Untouched`,
    /// so it cannot also mean "never recorded").
    rung_previous: AtomicU32,
    rung_valid: AtomicBool,
    /// Total tier switches / ends of the latest switch / switches within this pass.
    rung_switches: AtomicU64,
    rung_last_from: AtomicU32,
    rung_last_to: AtomicU32,
    pass_switches: AtomicU64,
    /// I-2: content source locked for this pass (`0` = unlocked). Latched because per-block
    /// arbitration let `Raw -> Processed` switch mid-music (a click, heard 0.4-0.7 s after
    /// starting playback); now one playback has one source and a switch happens only at a pass boundary.
    rung_locked: AtomicU8,
    /// Pass number the latch belongs to (same as `StreamGeometry::pass`).
    rung_pass: AtomicU64,
    /// Capture / take generation the latch belongs to (issue 3: a tier from an older session must not apply).
    rung_capture_epoch: AtomicU64,
    rung_take_epoch: AtomicU64,
    position_resyncs: AtomicU64,
    cycle_wraps: AtomicU64,
    cycle_wrap_unknown: AtomicU64,
    cycle_splits: AtomicU64,
    /// Realtime blocks suppressed as "same range repeated".
    /// T3: times the read cursor was corrected (pass boundary, host-corrected bookkeeping, stream
    /// handoff). Output reads the snapshot by block-start `position` while capture has its own
    /// `expected_next`; a few frames of difference makes the cursor jump (back = replay, forward =
    /// skip), so record it to answer "how many frames" next time.
    position_corrections: AtomicU64,
    /// T3: frame difference (absolute) of the latest correction.
    max_correction_frames: AtomicU64,
    /// T-S1-6: in the latest publish, holes (count and frames) of sources carrying coverage info.
    /// Makes "is there a hole" readable instead of judged by ear: `holes=0` means the hole
    /// hypothesis for the 0.4-0.7 s start click does not hold.
    tape_holes: AtomicU64,
    tape_hole_frames: AtomicU64,
    /// Material coverage readout printed last time (dedup).
    last_tape_diag: Mutex<Option<String>>,
    /// Dedup fingerprints of the `[capture] pass` / `[capture] clock` lines (non-realtime thread).
    last_pass_diag: Mutex<Option<String>>,
    last_clock_diag: Mutex<Option<String>>,
    /// Per stream: cumulative "position rewinds" already reported (see `log_clock_line`). A rewind
    /// is an event, not a reading; without this baseline `rewinds > 0` would re-report every tick.
    clock_rewinds_seen: [AtomicU64; 3],
    /// Dedup fingerprint of `[capture] ctx` and its last print time (non-realtime thread). The
    /// fingerprint has no position, so an unchanged shape still gets a line every `CONTEXT_SUMMARY_MS`.
    last_ctx_diag: Mutex<Option<(String, std::time::Instant)>>,
    /// Readouts of the output-fully-written audit (high level; atomics only on the audio thread).
    buffer_audit_channels: AtomicU32,
    buffer_audit_frames: AtomicU32,
    buffer_audit_unwritten: AtomicU64,
    /// Non-finite samples zeroed after a missed write (see the audit in `render_block`). Atomics
    /// only: the audio thread is most time-critical right then, and the log lock / file I/O would
    /// amplify the failure; `log_buffer_audit` emits it on its periodic line.
    buffer_audit_scrubbed: AtomicU64,
    /// Output planes skipped because they share memory with input planes (see `AudioBlock::poison_outputs`).
    buffer_audit_aliased: AtomicU32,
    /// Whether this block's input and output are the same bus (in-place host).
    buffer_audit_in_place: AtomicBool,
    buffer_audit_active: AtomicBool,
    last_buffer_diag: Mutex<Option<String>>,
    repeats_suppressed: AtomicU64,
    /// Consecutive blocks judged "should be silent" (stopped / repeated range). Per-block
    /// judging would turn a single Resting block (scheduling jitter, host reusing a range) into a
    /// `apply_gate_fade_out` (about 1.3 ms drop to zero, random clicks mid-playback); two in a
    /// row is the boundary (10 ms more sound after a real stop).
    gate_resting_run: AtomicU32,
    /// Per-block maximum declared by the host in `setupProcessing` (`0` = not declared).
    max_samples_per_block: AtomicI32,
    /// Set by the audio thread on a start window worth recording; the actor heartbeat consumes it and logs once.
    trace_wanted: AtomicBool,
    /// Whether this suspicious start window was already logged (no repeating trace every 100 ms).
    trace_logged: AtomicBool,
    /// Preallocated block-level ring (initialized off the audio thread; the audio thread only writes).
    block_trace: std::sync::OnceLock<Box<BlockTraceRing>>,
    /// Set by the audio thread when there is material but the processed result is not the current
    /// generation; the actor heartbeat consumes it and re-queues a render (see
    /// [`Self::capture_stage`]). The audio thread only sets the flag; synthesis (seconds, locks,
    /// allocation) stays in the session actor, which has in-flight checks, cancellation and retry budget.
    render_wanted: AtomicBool,
    /// Whether an offline preparation worker is already running (see
    /// `ExtensionOwner::prepare_offline_now`); only one is allowed, since hosts call
    /// `setupProcessing` and `setProcessing(true)` in quick succession.
    offline_prepare_worker: AtomicBool,
    pub(crate) edits: Arc<Mutex<crate::state_channel::EditState>>,
    pending_restore: Mutex<Option<crate::state_channel::EditState>>,
    /// Wait ledger: start and signature (see [`RestoreProgress`]); the only time source.
    restore_progress: Mutex<RestoreProgress>,
    /// Next retry time after reporting "did not arrive" (`None` = not backing off).
    restore_next_attempt: Mutex<Option<std::time::Instant>>,
    /// Merge attempts so far (diagnostics only; no longer part of any budget).
    restore_attempts: std::sync::atomic::AtomicU32,
    /// T-D5: digest of the payload last merged successfully. The host hands the same save back
    /// repeatedly; same digest and no unmerged payload => treat as merged, skipping a redundant
    /// reconcile (which could relight the banner on failure).
    restore_applied_digest: Mutex<Option<u64>>,
    /// Bytes of the last successfully encoded ARA `EditState`. The host may call `getState` after
    /// the document closed (`bound_once == true && document == None`); the last good payload is
    /// returned instead of an empty `EditState` that would overwrite the user's ARA edits.
    last_ara_state: Mutex<Option<Vec<u8>>>,
    /// Background preparation queue. Replaceable, not a `OnceLock`: `stop_editor()` closes it
    /// permanently and `get_or_init` would return the same dead queue after a rebind (no
    /// snapshot could ever be queued: empty timeline and silent playback after reopening).
    preparation: Mutex<Option<Arc<super::preparation::PreparationQueue>>>,
    prepare_owner: Mutex<Option<std::sync::Weak<ExtensionOwner>>>,
    pub(crate) clock: std::sync::OnceLock<Arc<super::transport::TransportClock>>,
    /// `I_FOLDERDEPTH` of this instance's track (value of the latest inventory enumeration). An
    /// instance fact cached so the per-tick publish path
    /// ([`ExtensionOwner::publish_host_audio_status`]) needs no host call; `None` is not "not a
    /// folder parent": classification falls back to "still waiting" (see [`HostAudioState`]).
    host_folder_depth: Mutex<Option<i32>>,
    /// `(total passes, time)` of the last per-stream pass summary: now summarized every 30 s on
    /// the host tick instead of one `log::debug!` per pass on the audio thread (328 lines in the field).
    last_pass_report: Mutex<Option<(u64, std::time::Instant)>>,
    /// Time of the last heavy host enumeration (geometry + inventory). The clock stays at 20 ms
    /// while enumeration drops to [`HOST_ENUMERATION_INTERVAL`] (<= 100 ms latency): even with
    /// generation caches each tick costs host calls (`GetProjectStateChangeCount`...) and would
    /// contend with the actor/render thread for the document transaction.
    last_enumeration: Mutex<Option<std::time::Instant>>,
    /// Time of the last view-timer tick (see [`Self::refresh_host_transport_tick`]). A gap far
    /// above 20 ms is local evidence of "just returned to the foreground" (the timer is throttled
    /// in the background), independent of `setActive` and `WM_ACTIVATEAPP` (this `WS_CHILD`
    /// window never receives it).
    last_view_tick: Mutex<Option<std::time::Instant>>,
    /// Whether the host really created an editor view for this instance. Document-level
    /// heartbeats (transport sampling, inventory enumeration, model settle) need exactly one
    /// driver per document; the leader prefers the instance with a view, with the role
    /// (`is_non_playback`) as fallback (Cubase 15 gives one `[editor, view]` instance, where
    /// "non-playback" and "playback" are the same object).
    view_attached: std::sync::atomic::AtomicBool,
    /// Binding readout last reported (see [`BindingReport`]).
    binding_report: Mutex<Option<BindingReport>>,
    /// Consecutive structural binding failures (see [`ExtensionOwner::enumeration_interval`]).
    /// Backoff is required: the 100 ms `HOST_ENUMERATION_INTERVAL` is tuned for "host just
    /// changed geometry", and on a never-succeeding retry it enumerates the whole host project
    /// every 110 ms (about 22,000 times in 35 minutes).
    enumeration_backoff: std::sync::atomic::AtomicU32,
    /// Host geometry generation seen at the last structural failure: a generation change resets
    /// the tier at once, so backoff never costs responsiveness (a dragged item shows immediately).
    last_failed_revision: Mutex<Option<Option<i32>>>,
    /// Editor session of the Capture mode (the one without an ARA document). On the owner because
    /// a Capture instance never has a document; same type as the ARA session, differing only in
    /// `SessionBacking` (see `editor::session`).
    capture_session:
        std::sync::OnceLock<Result<Arc<crate::editor::session::EditorSession>, String>>,
    /// Capture user edits restored from component state before any session exists.
    /// `IComponent::setState` may arrive before the editor was ever opened and `getState` must not
    /// create a session (actor + file I/O), so the bytes wait here until [`Self::capture_session`]
    /// creates the session and redelivers them.
    pending_capture_edits: Mutex<Option<Vec<u8>>>,
    /// Time of the host's `setActive(true)` (`None` = not activated). ARA allows
    /// `bindToDocumentControllerWithRoles` only BEFORE `setActive`, so no binding after it
    /// confirms the host treats this as a plain insert, i.e. Capture mode (see [`InstanceMode`]).
    set_active_at: Mutex<Option<std::time::Instant>>,
    /// Whether the "no ARA binding after activation" diagnostic was already reported (one-shot).
    ara_binding_absent_reported: std::sync::atomic::AtomicBool,
    /// Capture store of the Capture path. Per instance: two instances on one document (one
    /// recording, one playing) would overwrite each other's takes in a shared store.
    capture: hifishifter_capture::CaptureStore,
    /// Local cursor of an offline / frozen preview pass (each pass starts at 0).
    processing_pass: ProcessingPass,
    /// Instance-level fact: absolute project start of the Event FX's event (`0` = unknown; stored
    /// value is origin + 1). Kept across transport sessions, lock-free on the audio thread, and
    /// persisted in the component state.
    event_origin_samples: AtomicI64,
    /// Confidence of the event origin (`0` unknown / `1` provisional / `2` confirmed): copy/paste
    /// brings the previous event's origin, so component state and confirmed domain switches
    /// overwrite with 2.
    event_origin_confidence: AtomicU8,
    /// Globally monotonic pass number shared by transport sessions and processing passes
    /// (separate counters would collide, see `PROCESSING_PASS_BIT`).
    pass_sequence: AtomicU64,
    /// Transport generation advanced by `reset_transport_session` / `capture_start`. Not the
    /// capture epoch, which stays the same across stop-and-replay in one capture session while
    /// output arbitration must recognize "this block belongs to the previous pass".
    transport_generation: AtomicU64,
    /// Process mode declared by the latest setupProcessing.
    setup_process_mode: AtomicI32,
    /// Take number of the latest snapshot published for Capture (`0` = none). A gate:
    /// `prepare()` runs every 20 ms and one synthesis takes seconds, so without it the same
    /// recording would be queued repeatedly, hogging the CPU.
    capture_prepared: AtomicU64,
}

/// Accepted domain of the host sample rate (one criterion for both formats). Snapshots render
/// at 44.1/48k and other rates are linearly resampled by `PlaybackSnapshot::copy_block`; below
/// 44.1k is un-anti-aliased downsampling and above 48k upsampling, both audible and diagnosable,
/// while rejecting makes most hosts kick the plug-in out of the chain. One constant: VST3 used
/// to hard-code 8000.0..=384000.0 and CLAP checked nothing.
pub const SUPPORTED_SAMPLE_RATE: std::ops::RangeInclusive<f64> = 8000.0..=384_000.0;
/// Grace time after `setActive(true)` for an ARA binding to appear (see
/// [`ExtensionOwner::note_editor_tick`]). Not 0: some hosts bind within milliseconds around
/// `setActive`; 5 s covers every measured host.
const ARA_BINDING_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Throttle interval of host geometry/inventory enumeration (see `ExtensionOwner::last_enumeration`).
const HOST_ENUMERATION_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// Longest interval before the host inventory is force-resampled (see
/// `DocumentSession::ui_inventory_sampled_at`). Needed independent of the change count: direction
/// (reverse) / channel mode are take/item-level and the host may not advance the project change
/// count, so a token early return would skip sampling ("waveform changed, sound did not"). 1 s
/// bounds the worst-case latency and idle full enumeration to 1 Hz.
pub(crate) const FACTS_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// Longest the `Connecting` state may last. "Attaching k/n" is self-healing, but if the instance
/// count stalls halfway (host cancelled creations, an instance failed) it would become a
/// permanent lie; 30 s is nearly eight times a full load of the reference project (3.8 s).
pub(crate) const CONNECTING_WATCHDOG: std::time::Duration = std::time::Duration::from_secs(30);

/// No successful full sample for this long means the UI timer stalled (background/suspended).
/// `resume_resync` hangs only on `setActive(true)`, which hosts do not call on a mere focus
/// change; without this the first round back in the foreground would early-return and leave
/// `ui_tracks` / `region_items` stale. Same order as `FACTS_REFRESH_INTERVAL`.
const STALE_SAMPLE_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// A gap between two view-timer ticks beyond this means the timer stalled (host in the
/// background). 500 ms = 25 periods of 20 ms: separates scheduling jitter from process
/// suspension yet triggers a resync on the first frame back. Unlike `STALE_SAMPLE_GRACE` (stale
/// data), this means the event source itself stopped, which only the first tick afterwards can notice.
const FOREGROUND_RESUME_GAP: std::time::Duration = std::time::Duration::from_millis(500);

/// Consecutive "not advancing" blocks required before the gate may silence (see
/// `ExtensionOwner::gate_resting_run`). 2: a real stop satisfies the test continuously, a
/// scheduling jitter hits a single block; costs about one block (10 ms) of extra sound after a stop.
const GATE_SETTLE_BLOCKS: u32 = 2;

/// Longest wait for background preparation in the VST3 offline `setupProcessing`. 15 s is an
/// upper bound, not shorter, because offline rendering bakes whatever is audible then into the
/// product (too short => silence, a correctness failure); not longer, because 180 s would freeze
/// the host UI. Non-convergence exits early via the attempt cap of
/// [`ExtensionOwner::prepare_offline_until`].
pub(crate) const OFFLINE_PREPARE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Backoff table (ms) after `prepare_job` gives up. 8 ms first: transient jitter inside a host
/// edit transaction disappears within one audio block (10.7 ms); each step x4, capped at 2 s. No
/// attempt cap on purpose: a cap is silent abandonment under another name (the defect fixed was
/// "no retry after a skip"); persistent failures show in `[render] deferred reason=... streak=N`.
pub(crate) const PREPARE_RETRY_BACKOFF_MS: [u64; 5] = [8, 32, 128, 512, 2000];

/// Process-level monotonic milliseconds, the time base of `retry_at_ms`. Not `Instant`, which
/// cannot live in an atomic (a lock would make an atomic read a cross-thread contention).
pub(crate) fn monotonic_ms() -> u64 {
    static BASE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    BASE.get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Ledger of render verdict reasons (WP-1). The `(reason, bucket)` rate-limited readouts show
/// only "changed or not"; this accumulates deferred / retry per reason and
/// `flush_render_reason_totals` prints a total every 5 s.
struct RenderReasonTotals {
    deferred: HashMap<&'static str, u64>,
    retry: HashMap<&'static str, u64>,
    last_flush: std::time::Instant,
}

static RENDER_REASON_TOTALS: std::sync::OnceLock<std::sync::Mutex<RenderReasonTotals>> =
    std::sync::OnceLock::new();

fn render_reason_totals() -> &'static std::sync::Mutex<RenderReasonTotals> {
    RENDER_REASON_TOTALS.get_or_init(|| {
        std::sync::Mutex::new(RenderReasonTotals {
            deferred: HashMap::new(),
            retry: HashMap::new(),
            last_flush: std::time::Instant::now(),
        })
    })
}

/// Counts one `[render] deferred reason=...`.
pub(crate) fn note_render_deferred(reason: &'static str) {
    let mut totals = render_reason_totals().lock_or_recover();
    *totals.deferred.entry(reason).or_insert(0) += 1;
}

/// Counts one `[render] retry reason=...`.
pub(crate) fn note_render_retry(reason: &'static str) {
    let mut totals = render_reason_totals().lock_or_recover();
    *totals.retry.entry(reason).or_insert(0) += 1;
}

/// Prints the reason ledger every 5 s (called from the 20 ms tick of `service_render_retries`;
/// no extra thread for one counter).
pub(crate) fn flush_render_reason_totals() {
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
    let now = std::time::Instant::now();
    let (deferred, retry) = {
        let mut totals = render_reason_totals().lock_or_recover();
        if now.duration_since(totals.last_flush) < WINDOW {
            return;
        }
        totals.last_flush = now;
        (
            std::mem::take(&mut totals.deferred),
            std::mem::take(&mut totals.retry),
        )
    };
    for (reason, count) in deferred {
        log::info!("[render] deferred total reason={reason} count={count}");
    }
    for (reason, count) in retry {
        log::info!("[render] retry total reason={reason} count={count}");
    }
}

/// Three-valued verdict of `prepare_job`. `Ok(())` used to mean both "published" and "this round
/// did not run" (seven branches), and the scheduler read `Ok` as "done" and cleared the dirty bit,
/// cancelling the only retry ("curve drawn, sometimes no sound at all"). `Published`: dirty bit
/// may clear; `Deferred`: keep it and re-queue by the backoff table; `Superseded`: keep it and
/// re-queue (finished but the product is void).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrepareOutcome {
    /// This version finished and published, or confirmed up to date.
    Published,
    /// This round finished without a new product (repeat gate, no renderable clip, expected
    /// silence); the field is the `reason=` of `[render] settled`.
    Settled(&'static str),
    /// This round did not run; the field is also the `reason=` of `[render] deferred`.
    Deferred(&'static str),
    /// Finished but the world changed, product void.
    Superseded,
}

impl PrepareOutcome {
    /// Whether the dirty bit may clear (this version really finished, or confirmed to have nothing to produce).
    pub(crate) fn clears_dirty(self) -> bool {
        matches!(self, Self::Published | Self::Settled(_))
    }

    /// Short name for diagnostics.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Published => "published",
            Self::Settled(reason) => reason,
            Self::Deferred(reason) => reason,
            Self::Superseded => "superseded",
        }
    }
}

/// Reason a render input was marked dirty. An enum, not booleans: document-level changes only
/// notify ([`DocumentSession::notify_render_input_changed`]) and each instance decides whether
/// to compute (walking all instances was O(N^2) with 52 instances), so the reason travels with
/// the notification for diagnostics and rate-limit keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderDirtyReason {
    /// This instance's assignment changed (host re-sent assignments).
    Assignment,
    /// Host-side resync (foreground resume / `setActive`).
    HostResync,
    /// Document model settled (`endEditing` / save merge).
    ModelSettled,
    /// Host re-published the source PCM (or revoked access).
    SourcePublished,
    /// `render_epoch` advanced (host changed inventory facts that alter the render).
    RenderEpoch,
    /// User edit (write-back / split / clipboard / parameter commit).
    UserEdit,
    /// Document-level retry tick due (see `DocumentSession::service_render_retries`). Only one
    /// re-queue reason on purpose: a second one ("dirtied meanwhile") would blur "new edit" and
    /// "still waiting for the model" in the `[render] deferred` histogram.
    Retry,
}

impl RenderDirtyReason {
    /// Short name for diagnostic lines and logs.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Assignment => "assignment",
            Self::HostResync => "host-resync",
            Self::ModelSettled => "model-settled",
            Self::SourcePublished => "source-published",
            Self::RenderEpoch => "render-epoch",
            Self::UserEdit => "user-edit",
            Self::Retry => "retry",
        }
    }

    /// Code -> short name; `0` (never dirtied) and unknown codes answer `"none"`. A raw number
    /// (`dirty_reason=1`) forced readers to look up the source, and this is the only clue to "who
    /// bumps the version every tick".
    pub(crate) fn name_of_code(code: u8) -> &'static str {
        match code {
            1 => "assignment",
            2 => "host-resync",
            3 => "model-settled",
            4 => "source-published",
            5 => "render-epoch",
            6 => "user-edit",
            7 => "retry",
            _ => "none",
        }
    }

    /// Encoding stored in the `AtomicU8` (diagnostics; `0` = never dirtied).
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Assignment => 1,
            Self::HostResync => 2,
            Self::ModelSettled => 3,
            Self::SourcePublished => 4,
            Self::RenderEpoch => 5,
            Self::UserEdit => 6,
            Self::Retry => 7,
        }
    }
}

/// Gate for grabbing the first snapshot: reset on success, exponential backoff on failure. The
/// old one-shot `swap(true)` gate re-grabbed and re-warned every 20 ms tick (4,134 "did not
/// finish within 250 ms" lines in 7 s). Minimum interval 250 ms (not 0): about the host
/// pre-render window (REAPER ~225 ms), so it still wins before the first block without asking
/// every tick (`has_pending_render_sources()` takes three tables).
pub(crate) struct FirstSnapshotGate {
    last_attempt: Option<std::time::Instant>,
    backoff: std::time::Duration,
}

impl Default for FirstSnapshotGate {
    fn default() -> Self {
        Self {
            last_attempt: None,
            backoff: std::time::Duration::ZERO,
        }
    }
}

impl FirstSnapshotGate {
    /// Minimum interval, overridable with `HFS_FIRST_SNAPSHOT_MS` (`0` = no throttle, grab only
    /// on notification). The old meaning was "wait this long on the host thread"; the new one is
    /// "at least this long between grabs" and no wait remains on that thread.
    fn minimum_interval() -> std::time::Duration {
        static INTERVAL: std::sync::OnceLock<std::time::Duration> = std::sync::OnceLock::new();
        *INTERVAL.get_or_init(|| {
            std::env::var("HFS_FIRST_SNAPSHOT_MS")
                .ok()
                .and_then(|raw| raw.trim().parse::<u64>().ok())
                .map_or(std::time::Duration::from_millis(250), |ms| {
                    std::time::Duration::from_millis(ms.min(4_000))
                })
        })
    }

    /// Backoff cap: wait at most this long after a failure before retrying.
    const MAX_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);

    /// Whether this grab is allowed; `true` records the attempt and doubles the backoff.
    pub(crate) fn allow(&mut self, now: std::time::Instant) -> bool {
        let wait = if self.backoff.is_zero() {
            Self::minimum_interval()
        } else {
            self.backoff.max(Self::minimum_interval())
        };
        if self
            .last_attempt
            .is_some_and(|at| now.duration_since(at) < wait)
        {
            return false;
        }
        self.last_attempt = Some(now);
        self.backoff = if self.backoff.is_zero() {
            Self::minimum_interval().max(std::time::Duration::from_millis(250))
        } else {
            (self.backoff * 2).min(Self::MAX_BACKOFF)
        };
        true
    }

    /// Snapshot published: gate reset, the next failure starts from the minimum interval again.
    pub(crate) fn satisfied(&mut self) {
        self.last_attempt = None;
        self.backoff = std::time::Duration::ZERO;
    }
}
/// A valid empty `EditState` byte block; on encode failure an empty block (`restore` treats it as a no-op).
fn default_edit_state_bytes() -> Vec<u8> {
    crate::state_channel::EditState::default()
        .encode()
        .unwrap_or_default()
}

#[cfg(test)]
mod anchor_probe_tests;
#[cfg(test)]
mod assigned_timeline_tests;
#[cfg(test)]
mod bound_tests;
#[cfg(test)]
mod capture_output_tests;
#[cfg(test)]
mod editor_document_tests;
#[cfg(test)]
mod extension_roles_tests;
#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod host_audio_state_tests;
#[cfg(test)]
mod host_geometries_tests;
#[cfg(test)]
mod host_sequence_tests;
#[cfg(test)]
mod region_geometry_match_tests;

#[cfg(test)]
mod dirty_reason_tests {
    use super::*;

    /// **The code table and the name table must correspond one to one.** They are two hand-written
    /// `match` tables; updating only one shows up as `none` in the diagnostic line, which looks
    /// like "not dirty" and gets skipped.
    #[test]
    fn every_reason_round_trips_through_its_code() {
        for reason in [
            RenderDirtyReason::Assignment,
            RenderDirtyReason::HostResync,
            RenderDirtyReason::ModelSettled,
            RenderDirtyReason::SourcePublished,
            RenderDirtyReason::RenderEpoch,
            RenderDirtyReason::UserEdit,
            RenderDirtyReason::Retry,
        ] {
            assert_ne!(reason.code(), 0, "0 保留给\"从未置脏\"：{reason:?}");
            assert_eq!(
                RenderDirtyReason::name_of_code(reason.code()),
                reason.as_str(),
                "编码与名字两张表必须同源：{reason:?}"
            );
        }
    }

    /// Unknown codes and `0` answer `none`, never panic: a bad atomic must not make the diagnostic line vanish.
    #[test]
    fn an_unknown_code_reports_none() {
        assert_eq!(RenderDirtyReason::name_of_code(0), "none");
        assert_eq!(RenderDirtyReason::name_of_code(200), "none");
    }
}

#[cfg(test)]
mod prepare_retry_tests {
    use super::*;

    /// The backoff table is non-decreasing and bounded: no dozens of re-queues in a millisecond, no infinite wait.
    #[test]
    fn the_backoff_table_is_monotonic_and_bounded() {
        for pair in PREPARE_RETRY_BACKOFF_MS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "退避必须递增：{:?}",
                PREPARE_RETRY_BACKOFF_MS
            );
        }
        assert_eq!(*PREPARE_RETRY_BACKOFF_MS.last().unwrap(), 2000);
        assert!(
            PREPARE_RETRY_BACKOFF_MS[0] >= 8,
            "第一档不得短于一次音频块的一半"
        );
    }

    /// **Invariant I-9: no silent abandonment.** The three-valued verdict exists so that "this
    /// round did not run" and "this version finished" cannot be confused at the type level.
    #[test]
    fn only_a_published_or_settled_round_may_clear_the_dirty_flag() {
        assert!(PrepareOutcome::Published.clears_dirty());
        assert!(PrepareOutcome::Settled("repeat-suppressed").clears_dirty());
        assert!(PrepareOutcome::Settled("nothing-to-render").clears_dirty());
        assert!(PrepareOutcome::Settled("silence-expected").clears_dirty());
        assert!(!PrepareOutcome::Superseded.clears_dirty());
        assert!(!PrepareOutcome::Deferred("model-not-settled").clears_dirty());
        assert_eq!(
            PrepareOutcome::Settled("repeat-suppressed").as_str(),
            "repeat-suppressed"
        );
        assert_eq!(
            PrepareOutcome::Deferred("model-not-settled").as_str(),
            "model-not-settled"
        );
    }

    /// The monotonic time base must really be monotonic (the `retry_at_ms` expiry test relies on it).
    #[test]
    fn the_retry_clock_never_goes_backwards() {
        let first = monotonic_ms();
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(monotonic_ms() >= first);
    }
}
