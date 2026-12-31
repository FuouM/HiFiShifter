//! Command actor shared by the real ARA document; the UI only enqueues, and analysis, file I/O
//! and offline rendering never run in the audio or UI callbacks.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/session.md
use crate::render::document::{ApplyOutcome, DocumentSession};
use hifishifter_kernel::editor::{
    history,
    host_pcm::{materialize_with_byte_limit, PcmView},
    midi_import::MidiImportHost,
    ParamHost,
};
use hifishifter_kernel::param_blocks::projection::clip_audible_source_window as clip_audible_window;
use hifishifter_kernel::state::*;
use hifishifter_plugin_core::sync::{self, MutexExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::{Duration, Instant};

#[path = "session_link_edits.rs"]
mod link_edits;

// `impl EditorSession` blocks split by domain; child modules see this module's private
// fields. This file holds the type truth; behaviour tests are in `session/*_tests.rs`.
mod actor;
mod analysis;
mod host;
mod import;
pub(crate) mod mcp_edit;
pub(crate) mod mcp_render;
mod params;
mod publish;
mod render;
mod slow_dispatch;

/// Consecutive real render failures before auto render backs off and leaves the error on the
/// status bar. Only real errors count; "pitch analysis pending" is bounded by time instead.
const RENDER_RETRY_BUDGET: u32 = 8;

/// Retry interval once the budget is exhausted (0.2 Hz); still a retry, never a terminal state.
const RENDER_RETRY_BACKOFF: Duration = Duration::from_secs(5);

const RENDER_RETRY_INTERVAL: Duration = Duration::from_millis(150);

/// Minimum duration of a render round before it is worth showing on the status bar.
const RENDER_VISIBLE_AFTER_MS: u64 = 250;

/// The three answers of the waveform authorization check (`EditorSession::check_source`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SourceCheck {
    Ready,
    /// Just imported by us and not yet authorized by the host: answer with an empty payload.
    NotYetAuthorized,
    /// Unrelated to every host item of this session: a security boundary, refuse.
    Denied,
}

/// How long a pending import may go unclaimed by ARA before the user is told the audio is late.
const IMPORT_STALL_AFTER: Duration = Duration::from_secs(60);

/// Absolute cap on "pitch analysis pending": past it the render proceeds without that root.
const ANALYSIS_PENDING_CEILING: Duration = Duration::from_secs(60);

/// Retry interval for "pitch analysis pending" (slower than 150 ms to avoid starving the actor).
const ANALYSIS_PENDING_RETRY: Duration = Duration::from_secs(1);

/// Stable wording of the terminal error for a syllable result rejected by the current
/// Clip/Take identity. The producer and the classifier must share this constant.
const STALE_SYLLABLE_ANALYSIS: &str = "stale syllable analysis result";

/// Local auto-render retry state (actor loop only, not shared across threads).
struct RetryState {
    /// Last seen `submitted`; a user edit advances it, which resets the budget.
    submitted: u64,
    /// Consecutive **real** errors.
    streak: u32,
    /// Since when "pitch analysis pending" has lasted (cleared on progress).
    analysis_pending_since: Option<Instant>,
}

/// Disposition after a failed render attempt; there is only "retry later".
enum RenderAction {
    Retry(Duration),
}

impl RetryState {
    fn new(submitted: u64) -> Self {
        Self {
            submitted,
            streak: 0,
            analysis_pending_since: None,
        }
    }

    /// New user edit or analysis progress: reset the budget and re-arm.
    fn rearm(&mut self) {
        self.streak = 0;
        self.analysis_pending_since = None;
    }

    /// Classify one failure.
    fn classify(&mut self, session: &EditorSession, error: String) -> RenderAction {
        if error == "pitch analysis pending" {
            // In flight is normal: bounded by time, not counted against the budget.
            let since = *self.analysis_pending_since.get_or_insert_with(Instant::now);
            if since.elapsed() > ANALYSIS_PENDING_CEILING {
                // Stuck analysis: stop waiting for it, not rendering; later renders skip this
                // root via `analysis_abandoned`.
                for root in session.pending_analysis_roots() {
                    session.analysis_abandoned.lock_or_recover().insert(root);
                }
                log::warn!(
                    "[ara] pitch analysis did not produce a line after {:?}; rendering without it \
                     instead of freezing (workers in flight: {})",
                    since.elapsed(),
                    session.analysis_in_flight()
                );
                self.analysis_pending_since = None;
                return RenderAction::Retry(RENDER_RETRY_INTERVAL);
            }
            return RenderAction::Retry(ANALYSIS_PENDING_RETRY);
        }
        self.analysis_pending_since = None;
        // "Superseded" is not an error: reschedule at once; counting it would back off
        // continuous editing to 5 s rounds.
        if error == "automatic apply superseded"
            || error == "Conflict: workspace changed during automatic apply"
        {
            self.streak = 0;
            session.clear_render_error();
            return RenderAction::Retry(RENDER_RETRY_INTERVAL);
        }
        self.streak = self.streak.saturating_add(1);
        // Within budget: fast retry (a host edit transaction usually settles within 1.2 s).
        if self.streak < RENDER_RETRY_BUDGET {
            if error != "automatic apply superseded" {
                session.note_render_error(RenderErrorCode::RenderFailed, &error, error.clone());
            }
        } else {
            // Budget exhausted: back off, do not give up (see `RENDER_RETRY_BACKOFF`).
            if self.streak == RENDER_RETRY_BUDGET {
                log::warn!(
                    "[ara] automatic render is backing off after {} attempts (every {:?}): {error}",
                    self.streak,
                    RENDER_RETRY_BACKOFF
                );
            }
            session.note_render_error(RenderErrorCode::RenderFailed, &error, error.clone());
        }
        render_retry_action(self.streak)
    }
}

/// Disposition after a **real** error: fast retry within budget, backoff beyond it. Pure so
/// tests can pin "exhausted budget only backs off".
fn render_retry_action(streak: u32) -> RenderAction {
    if streak < RENDER_RETRY_BUDGET {
        RenderAction::Retry(RENDER_RETRY_INTERVAL)
    } else {
        RenderAction::Retry(RENDER_RETRY_BACKOFF)
    }
}

#[derive(Clone)]
pub struct UiSink {
    pub view_id: String,
    pub reply: mpsc::Sender<Value>,
    pub events: mpsc::SyncSender<Value>,
    pub closed: Arc<AtomicBool>,
}
impl UiSink {
    /// The only receipt exit (shared by the actor and the slow lane).
    pub(crate) fn response(&self, value: Value) {
        if !self.closed.load(Ordering::Acquire) {
            let _ = self.reply.send(value);
        }
    }
    pub(crate) fn event(&self, value: Value) {
        if !self.closed.load(Ordering::Acquire) {
            let _ = self.events.try_send(value);
        }
    }
}
/// Reply handle for an external (non-view) request submitted through
/// [`EditorSession::submit_external`]. Dropping it marks the sink closed so a
/// late reply is discarded instead of blocking a disconnected caller.
pub struct ExternalReply {
    receiver: mpsc::Receiver<Value>,
    closed: Arc<AtomicBool>,
}

impl ExternalReply {
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Value, mpsc::RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }
    pub fn try_recv(&self) -> Result<Value, mpsc::TryRecvError> {
        self.receiver.try_recv()
    }
}

impl Drop for ExternalReply {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

pub struct UiRequest {
    pub id: u64,
    pub command: String,
    pub args: Value,
    pub sink: UiSink,
    pub link: Option<Arc<super::routing::EditorLink>>,
}
enum Job {
    Request(UiRequest, Option<u64>),
    /// GUI request from ARA/VST3: the actor freezes a snapshot first; the worker only gets
    /// owned data. Do not submit to the slow lane from `enqueue` (it would touch session
    /// locks on the UI thread).
    EnqueueSyllableAnalysis(UiRequest, Option<u64>),
    /// Pitch-curve MIDI export: the actor freezes the timeline, the slow lane replies directly.
    EnqueuePitchMidiExport(UiRequest, Option<u64>),
    Barrier(mpsc::Sender<()>),
    /// Results of a finished syllable batch; may only be committed on the actor.
    SyllableAnalysisBatch(Box<SyllableAnalysisBatchCompletion>),
    /// Wakes the actor to the loop top; carries no command and advances no ticket.
    Wake,
    Close,
}

/// Immutable snapshot of one analysis request; the actor validates identity on commit.
pub(crate) struct SyllableAnalysisRequest {
    pub clip_id: String,
    pub take_id: String,
    pub source_path: String,
    pub source_digest: String,
    pub frame_period_ms: f64,
    pub root_track_id: String,
    /// Audible source window for this analysis request.
    pub source_window: (f64, f64),
    /// Owned timeline snapshot for the worker; only this Clip's geometry and source.
    pub snapshot: TimelineState,
}

impl Clone for SyllableAnalysisRequest {
    fn clone(&self) -> Self {
        Self {
            clip_id: self.clip_id.clone(),
            take_id: self.take_id.clone(),
            source_path: self.source_path.clone(),
            source_digest: self.source_digest.clone(),
            frame_period_ms: self.frame_period_ms,
            root_track_id: self.root_track_id.clone(),
            source_window: self.source_window,
            snapshot: self.snapshot.clone(),
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct SyllableAnalysisCompletion {
    pub request: SyllableAnalysisRequest,
    pub result: Result<Value, String>,
}

/// A finished batch on its way back to the actor. The slow-lane worker only
/// computes; every state mutation (flight removal, take write, block view,
/// response) happens on the actor thread.
pub(crate) struct SyllableAnalysisBatchCompletion {
    pub id: u64,
    pub sink: UiSink,
    pub batched: bool,
    pub slots: Vec<SyllableBatchSlot>,
    pub results: Vec<Result<Value, String>>,
}

/// One in-flight analysis per Clip/Take; duplicate requests share its sink.
struct SyllableAnalysisWaiter {
    id: u64,
    sink: UiSink,
    /// True when the waiter is one slot of a batch command. Batch waiters are
    /// answered **once** with a results array after every slot is settled;
    /// single waiters keep the historical one-response-per-clip shape.
    batch: bool,
}

/// One slot of a batch analysis request, in the caller's original order.
pub(crate) enum SyllableBatchSlot {
    /// Already current; no slow-lane work is needed.
    Immediate(serde_json::Value),
    /// Frozen request that will run on the syllable slow lane.
    Request(Box<SyllableAnalysisRequest>),
    /// The same command id is already waiting on an in-flight analysis. This
    /// only happens for a duplicated batch invocation; report it per clip
    /// instead of leaving that promise unanswered.
    AlreadyRunning { clip_id: String },
}

struct SyllableAnalysisFlight {
    source_path: String,
    source_digest: String,
    waiters: Vec<SyllableAnalysisWaiter>,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyllableAnalysisWorkerResult {
    clip_id: String,
    take_id: String,
    #[serde(default)]
    source_spans_sec: Vec<hifishifter_kernel::pitch_analysis::SyllableSpan>,
    analyzed_window_sec: [f64; 2],
    algorithm: String,
    algorithm_version: u32,
    analyzed: bool,
}

/// Digest of a take's source identity. An authorized PCM filename already contains a content
/// hash, and its temporary parent directory changes per session, so only the name is hashed;
/// other paths hash the full path. The digest takes no part in path authorization.
pub(super) fn syllable_source_digest(
    source_path: &str,
    take: &hifishifter_kernel::state::ClipTake,
    frame_period_ms: f64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"take_syllable_v3");
    let filename = std::path::Path::new(source_path)
        .file_name()
        .and_then(|name| name.to_str());
    let content_name = filename.filter(|name| {
        name.strip_prefix("source-")
            .and_then(|hash| hash.strip_suffix(".wav"))
            .is_some_and(|hash| {
                hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    });
    hasher.update(content_name.unwrap_or(source_path).as_bytes());
    hasher.update(&take.duration_frames.unwrap_or(0).to_le_bytes());
    hasher.update(&take.source_sample_rate.unwrap_or(0).to_le_bytes());
    hasher.update(&((frame_period_ms.max(0.1) * 1000.0).round() as u32).to_le_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Phase of a background apply job; only `Synthesizing` reports a percentage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    Preparing,
    Synthesizing,
    Publishing,
}

impl Stage {
    fn encode(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Preparing => 1,
            Self::Synthesizing => 2,
            Self::Publishing => 3,
        }
    }

    /// Unknown encodings fall back to `Idle` (no phase, no progress).
    fn decode(raw: u8) -> Self {
        match raw {
            1 => Self::Preparing,
            2 => Self::Synthesizing,
            3 => Self::Publishing,
            _ => Self::Idle,
        }
    }

    fn as_str(self) -> Option<&'static str> {
        match self {
            Self::Idle => None,
            Self::Preparing => Some("preparing"),
            Self::Synthesizing => Some("synthesizing"),
            Self::Publishing => Some("publishing"),
        }
    }
}

/// One cancellable DSP task; the actor only receives results, the worker never touches GUI
/// history or the parameter authority.
struct RenderTask {
    ticket: u64,
    generation: u64,
    cancel: Arc<AtomicBool>,
    reply: mpsc::Receiver<Result<ApplyOutcome, String>>,
    worker: std::thread::JoinHandle<()>,
}
impl RenderTask {
    fn spawn(
        ticket: u64,
        generation: u64,
        cancel: Arc<AtomicBool>,
        work: impl FnOnce() -> Result<ApplyOutcome, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (sender, reply) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("hfs-editor-dsp".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                    .unwrap_or_else(|_| Err("automatic render panicked".into()));
                let _ = sender.send(result);
            })
            .map_err(|error| format!("create editor DSP worker: {error}"))?;
        Ok(Self {
            ticket,
            generation,
            cancel,
            reply,
            worker,
        })
    }
}
struct RegisteredView {
    sink: UiSink,
    route: Option<(Arc<super::routing::EditorLink>, u64)>,
}
impl RegisteredView {
    /// Whether this view's route is still valid: component alive, same document, same binding
    /// generation. The single criterion shared by `revoke_closed_views` and `emit`.
    fn route_is_live(&self, document: Option<&Arc<DocumentSession>>) -> bool {
        self.route.as_ref().is_none_or(|(link, lease)| {
            document.is_some_and(|document| {
                link.authorize(document)
                    .is_ok_and(|current| current == *lease)
            })
        })
    }

    /// The only cleanup when dropping a view: close its reply port.
    fn retire(&self) {
        self.sink.closed.store(true, Ordering::Release);
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenderErrorCode {
    /// No renderable clip for a while (the host published an empty model).
    NoRenderableClip,
    /// An edit did not land (replay budget exhausted / non-replayable conflict).
    EditNotApplied,
    /// The render itself failed (budget, publish, synthesis).
    RenderFailed,
}

impl RenderErrorCode {
    fn code(self) -> u32 {
        match self {
            Self::NoRenderableClip => crate::editor::errors::NO_RENDERABLE_CLIP,
            Self::EditNotApplied => crate::editor::errors::EDIT_NOT_APPLIED,
            Self::RenderFailed => crate::editor::errors::RENDER_FAILED,
        }
    }
}

/// Maximum characters of the one-line status-bar text (enforced at the producer).
const RENDER_ERROR_SHORT_MAX: usize = 120;

/// Whether this short text is new (dedup criterion of `EditorSession::note_render_error`).
fn render_error_is_new(previous: Option<&str>, short: &str) -> bool {
    previous != Some(short)
}

/// Shorten text to the status-bar length (by characters, never splitting UTF-8).
fn short_render_text(text: &str) -> String {
    if text.chars().count() <= RENDER_ERROR_SHORT_MAX {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(RENDER_ERROR_SHORT_MAX - 1).collect();
    short.push('…');
    short
}
#[derive(Default)]
struct Loaded {
    initialized: bool,
    metadata_loaded: bool,
    edit: u64,
    model: u64,
    scope: u64,
    audio: u64,
    /// The workspace view the editor last read; `None` = never read.
    view: Option<Arc<crate::render::document::WorkspaceView>>,
    reverse_paths: HashMap<String, String>,
}
/// Quiet window after the last pitch edit before auto-writing the take pitch.
const AUTO_PITCH_WRITE_QUIET: Duration = Duration::from_millis(400);

/// Maximum clips emitted per round (see [`EditorSession::service_auto_pitch_write`]). Keeps
/// the actor from being held for seconds by a big host write.
const AUTO_PITCH_WRITE_BATCH: usize = 8;

/// Yield gap between two slices so the render / command queue can interleave.
const AUTO_PITCH_WRITE_SLICE_GAP: Duration = Duration::from_millis(50);

/// Fingerprint of the "envelope cannot be computed" state; must be a fixed value.
const AUTO_PITCH_WRITE_NO_ENVELOPE: u64 = 0;

/// Bookkeeping of "auto write take pitch" (consumed in
/// [`EditorSession::service_auto_pitch_write`]). Fingerprints are kept per clip, not per track,
/// so only clips that really change are rewritten.
#[derive(Default)]
struct AutoPitchWrite {
    /// Deadline of "this edit has stopped"; `None` = nothing pending.
    due: Option<Instant>,
    /// Frames to scan (track id -> union of the frame ranges edited this round).
    windows: HashMap<String, (u32, u32)>,
    /// "Unknown what changed" (undo / redo): scan only the clips we have written.
    sweep: bool,
    /// Envelope fingerprint of the last **successful host write** (clip id -> fingerprint).
    written: HashMap<String, u64>,
    /// Clips cut by the batch limit last round (with fingerprints): sent next round unscanned.
    deferred: Vec<(String, u64)>,
}

/// Whether a change to this curve alters the pitch envelope written into the take. Child
/// track cents count too (see `compute_clip_export_pitch_offsets`).
fn is_pitch_curve_param(param: &str) -> bool {
    param == "pitch" || param.starts_with("child_pitch_offset_")
}

/// Fingerprint of the envelope a clip would write to the host right now (hash of the computed
/// envelope points, so "same bytes as last time" is the only criterion).
fn auto_pitch_write_fingerprint(
    timeline: &TimelineState,
    clip: &Clip,
    policy: &hifishifter_kernel::pitch_bridge::UnvoicedFillPolicy,
    frame_period_ms: f64,
) -> u64 {
    let Some(offsets) =
        hifishifter_kernel::pitch_editing::compute_clip_take_pitch_offsets(timeline, clip, policy)
    else {
        return AUTO_PITCH_WRITE_NO_ENVELOPE;
    };
    let points = hifishifter_kernel::pitch_bridge::build_take_pitch_points(
        &offsets,
        frame_period_ms,
        clip.length_sec.max(0.0),
        super::commands::pitch_bridge_rate(clip),
    );
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for point in points {
        hash = fnv1a_step(hash, point.time.to_bits());
        hash = fnv1a_step(hash, point.value.to_bits());
    }
    // An empty point set hashes to the non-zero FNV basis, so "nothing to write" stays
    // distinct from `AUTO_PITCH_WRITE_NO_ENVELOPE`.
    hash
}

/// FNV-1a step; only equality matters, collision resistance is not needed.
fn fnv1a_step(hash: u64, value: u64) -> u64 {
    let mut hash = hash;
    for byte in value.to_le_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Where this session's timeline and parameters come from. Capture has no ARA document but
/// its editor must still work; everything else (history, params, analysis, commands) is shared.
#[derive(Clone)]
pub(crate) enum SessionBacking {
    /// ARA document: timeline is a host projection; geometry/undo owned by the host.
    Ara(Weak<DocumentSession>),
    /// Capture: no ARA document; the timeline is built from the capture store, then owned here.
    Capture(Weak<crate::render::extension::ExtensionOwner>),
}

/// Cadence readings of play-position sampling (see `EditorSession::note_playhead_sample`).
struct PlayheadGaps {
    /// Time of the previous sample.
    last: Option<Instant>,
    /// Recent intervals in ms, for percentiles.
    recent: std::collections::VecDeque<u32>,
    /// Longest interval seen in the current report window.
    max_ms: u32,
    /// Samples in this window (enough of them before a line is worth logging).
    samples: u32,
    /// Time of the last report (one per 10 s).
    reported_at: Instant,
}

impl Default for PlayheadGaps {
    fn default() -> Self {
        Self {
            last: None,
            recent: std::collections::VecDeque::new(),
            max_ms: 0,
            samples: 0,
            reported_at: Instant::now(),
        }
    }
}

/// A clip readable from the GUI thread (see EditorSession::ui_clips). Deliberately not the
/// whole `TimelineState`: this index is rebuilt on every publish.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UiClip {
    pub(crate) id: String,
    pub(crate) track_id: String,
    pub(crate) start_sec: f64,
    pub(crate) length_sec: f64,
    pub(crate) active_take_id: Option<String>,
    /// Pitch source of the active take; kept here so the host thread never locks `timeline`.
    pub(crate) midi_pitch_source: hifishifter_kernel::midi_take::PitchSourceState,
    /// MIDI preview settings of the active take (same publish as `midi_pitch_source`).
    /// `None` = this clip has no MIDI content.
    pub(crate) midi_preview: Option<hifishifter_kernel::midi_take::MidiPreviewSettings>,
}

/// The whole read-only index for the GUI thread: clips + selected track + BPM, swapped in one
/// `Arc` so the three are always consistent.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct UiIndex {
    pub(crate) clips: Vec<UiClip>,
    pub(crate) selected_track_id: Option<String>,
    pub(crate) bpm: f64,
}

impl UiIndex {
    pub(crate) fn clip(&self, id: &str) -> Option<&UiClip> {
        self.clips.iter().find(|clip| clip.id == id)
    }
}

/// Identity of a reference curve already pushed (fingerprint + order + source window).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EmittedClipPitch {
    pub key: u64,
    pub seq: u64,
    /// Source window (seconds) this curve covers.
    pub source_window: [f64; 2],
}

/// Editor timeline lock: deliberately **not** part of the `DocumentSession` lock-order graph.
///
/// Lock order exception: command paths take this lock first and then read the document
/// (`present_host_inventory` takes `document.edits`), while the workspace path holds
/// `document.edits` and then `document.timeline`. Ranking this lock as `Timeline` would report
/// those two unrelated locks as a cycle, so it keeps the lock and poison recovery but registers
/// no rank. Do not "fix" it by adding one.
pub(crate) struct EditorTimelineLock(Mutex<TimelineState>);

impl EditorTimelineLock {
    pub(crate) fn new(value: TimelineState) -> Self {
        Self(Mutex::new(value))
    }

    /// Call-site compatibility: the rank argument is ignored (no lock-order participation).
    #[track_caller]
    pub(crate) fn lock_or_recover_ranked(
        &self,
        _rank: sync::LockRank,
    ) -> std::sync::MutexGuard<'_, TimelineState> {
        self.0.lock_or_recover()
    }

    #[track_caller]
    pub(crate) fn lock_or_recover_checked(
        &self,
    ) -> (std::sync::MutexGuard<'_, TimelineState>, bool) {
        self.0.lock_or_recover_checked()
    }

    #[allow(dead_code)]
    pub(crate) fn is_poisoned(&self) -> bool {
        self.0.is_poisoned()
    }
}

impl std::ops::Deref for EditorTimelineLock {
    type Target = Mutex<TimelineState>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

pub struct EditorSession {
    /// Timeline/parameter source ([`SessionBacking`]); read via [`Self::document`] /
    /// [`Self::require_document`].
    backing: SessionBacking,
    pub(crate) timeline: EditorTimelineLock,
    /// Capture user edits restored from component state, laid over the next timeline load.
    pub(super) pending_capture_edits: Mutex<Option<super::capture_edits::CaptureEdits>>,
    /// Latest explicit parameter-write intents; capture uses them to tell "the user wrote these
    /// frames" from "the view differs after a geometry refresh".
    pub(super) param_intents: Mutex<Vec<hifishifter_kernel::editor::ParamEditIntent>>,
    pub(super) history: Mutex<TimelineHistory>,
    pub(super) project: Mutex<ProjectState>,
    // Settings are not here: they belong to the user, and live in the process-wide
    // `crate::settings_store` (shared with the standalone app).
    loaded: Mutex<Loaded>,
    /// Process-local monotonic identity for this editor session.
    ///
    /// It is used only for MCP target identity / revisions and is never
    /// persisted: closing and reopening a session always yields a new serial.
    pub(super) session_serial: u64,
    pub(crate) namespace: String,
    pub(super) browser_roots: Mutex<Vec<PathBuf>>,
    // Clipboard MIDI payloads (Standard MIDI File), fetched by GUID; see kernel
    // `editor::midi_import`.
    pub(super) clipboard_midi: Mutex<std::collections::VecDeque<(String, Vec<u8>)>>,
    // Only GUI media metadata/paths generated after ARA authorization are kept, never the
    // real-time playback PCM.
    /// Display waveform cache: clip id -> (take GUID, last clip, consecutive absent rounds).
    /// `ui_tracks` can be incomplete, so only several consecutive complete enumerations without
    /// the item count as deletion.
    display_waveforms: Mutex<HashMap<String, (String, hifishifter_kernel::state::Clip, u8)>>,
    pcm_dir: PathBuf,
    source_files: super::source_files::SourceFiles,
    pub(super) peaks: Mutex<HashMap<String, Arc<hifishifter_kernel::hfspeaks_v2::HfsPeakFile>>>,
    queue: mpsc::SyncSender<Job>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    analysis_sender: mpsc::Sender<hifishifter_kernel::engine_command::EngineCommand>,
    analysis_updates: Mutex<mpsc::Receiver<hifishifter_kernel::engine_command::EngineCommand>>,
    analysis_cancel: Arc<AtomicBool>,
    analysis_workers: Mutex<Vec<std::thread::JoinHandle<()>>>,
    views: Mutex<HashMap<String, RegisteredView>>,
    pub(super) generation: AtomicU64,
    /// In-flight de-duplication table of syllable analysis (key = clip + take); session-scoped.
    syllable_flights: Mutex<HashMap<(String, String), SyllableAnalysisFlight>>,
    /// Analysis requests superseded by a later snapshot: their results only answer receipts and
    /// must never overwrite the current timeline.
    superseded_syllables: Mutex<HashMap<(String, String), Vec<SyllableAnalysisWaiter>>>,
    /// Timeline generation: advanced by **either** `mark_dirty` or `publish_timeline`. Only
    /// real content changes may advance it, or auto render becomes a self-exciting loop.
    timeline_revision: AtomicU64,
    /// B4 attribution: which source advanced the render version (dirty / publish / analysis).
    revision_bumps_dirty: AtomicU64,
    revision_bumps_publish: AtomicU64,
    /// Reference-curve identity last pushed to the frontend: clip id -> fingerprint (see
    /// `pitch_analysis::curve::clip_pitch_emit_key`). Stored per session, so a new timeline resends all.
    emitted_clip_pitch: Mutex<HashMap<String, EmittedClipPitch>>,
    /// Start of "original line awaiting re-assembly" (root track id -> process-monotonic ms).
    /// Kept on the session, not the parameter entry, which is rebuilt every round.
    pitch_assembly_pending: Mutex<HashMap<String, u64>>,
    /// The single source of "must parameter curves be re-fetched" (frontend `paramsEpoch`).
    /// Unlike `generation` it also counts baseline changes; written only by `mark_dirty` and
    /// `note_analysis_baseline_published`, never per frame.
    params_revision: AtomicU64,
    /// Monotonic sequence of reference-curve pushes (lets the frontend drop stale replies).
    clip_pitch_emit_seq: AtomicU64,
    syllable_revision: AtomicU64,
    derived_audio_fingerprint: Mutex<Option<u64>>,
    revision_bumps_analysis: AtomicU64,
    /// Last logged counter triple; printed only on change (the 20 ms timer would flood).
    last_revision_report: Mutex<Option<(u64, u64, u64)>>,
    /// Clip count of the published timeline (health probes, avoids the `timeline` lock).
    /// Written only by `publish_timeline`, `load_capture_timeline` and `ensure_loaded`.
    clip_count: AtomicU64,
    /// Clip index readable from the GUI thread (**the lock is held for one `Arc` swap only**).
    /// Host-thread commands must never wait on `timeline`, which the actor holds for a whole
    /// projection (that was an ABBA with the WebView pump). Never held across `post_message`.
    ui_index: Mutex<Arc<UiIndex>>,
    /// Published snapshot of the host inventory's tracks (key = host track id), for the same
    /// reason as `ui_index`: do not wait on the `document.ui_tracks` projection lock.
    host_tracks: Mutex<Arc<std::collections::BTreeMap<String, crate::host::UiTrack>>>,
    /// Root tracks whose original-line analysis wait was abandoned (see the cap branch in
    /// [`RetryState::classify`]). Cleared when the timeline is reloaded for new material.
    analysis_abandoned: Mutex<std::collections::BTreeSet<String>>,
    /// Bookkeeping of "auto write take pitch" (see [AutoPitchWrite] and
    /// [Self::service_auto_pitch_write]).
    auto_pitch_write: Mutex<AutoPitchWrite>,
    /// The import direction is writing parameter lines: auto write must **not** trigger then
    /// (its `D_PITCH = 0` would erase the item pitch offset import keeps on the host side).
    suppress_auto_pitch_write: AtomicBool,
    submitted: AtomicU64,
    processed: AtomicU64,
    pub(super) applied: AtomicU64,
    host_version: AtomicU64,
    /// Content fingerprint (`hifishifter_kernel::state::timeline_fingerprint`) of the timeline
    /// at the last GUI notification; notify on content change, not on "someone called", or the
    /// notify -> re-fetch loop runs away.
    notified_fingerprint: Mutex<Option<u64>>,
    ui_geometry_version: AtomicU64,
    /// Host MIDI workspace for the non-ARA form (the ARA form does not read it). A plain insert
    /// has no `DocumentSession`, so MIDI targets come from the NativeHost UI inventory.
    pub(super) host_midi: crate::host::HostMidiService,
    /// Last `DocumentSession::presentation_revision` projected into `self.timeline`. Separate
    /// from `ui_geometry_version`: assembly, source-state and fade changes advance only this.
    ui_presentation_version: AtomicU64,
    project_duration: AtomicU64,
    pub(super) error: Mutex<Option<String>>,
    /// Status-bar red text (**short sentence**, at most 120 chars); written only via
    /// `note_render_error`.
    render_error: Mutex<Option<String>>,
    /// Protocol code of that error (`hifishifter_host_link::error_code`, append-only).
    render_error_code: Mutex<Option<u32>>,
    /// Full diagnostic of that error: log and tooltip only, never the status-bar main line.
    render_error_detail: Mutex<Option<String>>,
    render_requested: AtomicBool,
    /// Monotonic sequence for audio render requests. A request can arrive
    /// while a render is already in flight; the actor compares this counter
    /// with the request it acknowledged so a completed render cannot clear
    /// a newer request (or start an unrequested redundant render).
    render_request_seq: AtomicU64,
    /// Counts render tasks actually installed by the actor (tests pin that one
    /// edit produces exactly one automatic render, not a stale follow-up).
    #[cfg(any(test, feature = "test-support"))]
    render_starts: AtomicU64,
    /// Cumulative `rearm_render` calls (diagnostic / regression reading; `render_requested`
    /// is cleared too quickly for other threads to observe).
    #[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
    rearm_requests: AtomicU64,
    /// Last logged "bypass gate verdict" (`0` = never / `1` = render as usual / `2` = skip job);
    /// only changes are logged.
    bypass_gate_logged: AtomicU8,
    /// Cadence readings of play-position sampling (see `note_playhead_sample`).
    playhead_gaps: Mutex<PlayheadGaps>,
    /// Observation start of "playing but position frozen for a second" (`note_transport_stall`).
    transport_stall: Mutex<Option<(f64, Instant)>>,
    /// Since when `pending` has been true; `None` when not pending (diagnostics).
    pending_since: Mutex<Option<Instant>>,
    /// Reported tier of the current pending stretch (0 = none, 1 = 3 s, 2 = 10 s, 3 = 60 s).
    pending_report_stage: std::sync::atomic::AtomicU8,
    render_task: Mutex<Option<RenderTask>>,
    /// Start of the current render round's task (`None` = no task). A leaf lock: written at
    /// task start/end, read for the status snapshot, never held across a call.
    render_started: Mutex<Option<Instant>>,
    /// Whether this round's task already announced `active:true` to the views (once per task).
    render_announced: AtomicBool,
    /// Render progress (0..1); `f64::NAN` = no reportable progress. Atomic because the writer
    /// is the DSP progress callback (hot path) and the reader the 250 ms status poll.
    render_progress_bits: AtomicU64,
    /// Ticket of the render job **currently** running (`0` = no job); progress belongs to the
    /// job, not to the user-edit ledger `submitted`.
    render_ticket: AtomicU64,
    /// Ticket the last value in `render_progress_bits` belongs to (ignores superseded jobs).
    render_progress_ticket: AtomicU64,
    /// Whether the current job has a progress source. Not derivable from "ticket != 0"
    /// (`submitted` may legally be 0); only the ARA `start_render` job sets it, so Capture
    /// reports `null` instead of a stuck 0%.
    render_progress_tracked: AtomicBool,
    /// Job stage (encoding of [`Stage`]).
    render_stage: AtomicU8,
    /// Leaf cache of the state snapshot: the only read source of `plugin_get_apply_state`.
    /// Computed by the actor at the end of each command and only `Arc`-cloned by the GUI
    /// thread, so the poll never contends for `timeline`. Takes no part in lock order: no
    /// code takes another lock while holding it, or it while holding another.
    apply_cache: std::sync::RwLock<Option<std::sync::Arc<Value>>>,
    closed: AtomicBool,
    /// Whether the host provides the undo stack (`ProjectHistory`) for this document. In host
    /// mode parameter history has one book (host stack + `ParamHistory`); written by
    /// `ExtensionOwner::editor_session`, always false for Capture.
    host_history: AtomicBool,
    /// The currently open explicit undo group (`begin_undo_group` .. `end_undo_group`); the
    /// label makes a nested begin detectable (`nested gesture group while one is open`).
    gesture: Mutex<Option<String>>,
    /// Parameter commit gesture sequence (diagnostics: `[param] commit stroke gesture=...`).
    pub(super) param_commit_seq: AtomicU64,
    /// The host editor-view selection **last adopted** (A5). `notifySelection` is a
    /// notification, not a setter, so a repeated host selection must not steal back the one the
    /// user just clicked in the plugin (`ARAInterface.h:3646-3655`).
    host_selection: Mutex<Option<String>>,
    /// One-shot "reload the timeline on the next tick" request: Capture has no host callback
    /// and loading does file I/O, so view-layer code only sets this flag.
    reload_requested: AtomicBool,
    /// Next retry time after a failed first load (see the slow retry in `refresh_host`, 1 s).
    initial_retry_at: Mutex<Option<Instant>>,
}

impl Drop for EditorSession {
    /// Remove this session's PCM scratch directory (it is per-launch, so it would otherwise
    /// accumulate); a failure only logs.
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.pcm_dir) {
            // The directory may never have been created (no render happened); not an error.
            if error.kind() != std::io::ErrorKind::NotFound {
                crate::log_line(&format!("plugin PCM scratch cleanup failed: {error}"));
            }
        }
    }
}

/// Readout of one fade publish (see [`EditorSession::fade_readout`]); logged only after
/// leaving the `self.timeline` scope (do not take another lock inside it).
struct FadeReadout {
    covered: usize,
    expected: usize,
    clips: usize,
    min_in: f64,
    min_out: f64,
    min_auto_in: f64,
    min_auto_out: f64,
}

impl EditorSession {
    /// Whether the host provides the undo stack (written by `ExtensionOwner::editor_session`).
    pub(crate) fn set_host_history(&self, available: bool) {
        // Capture has no document: its history is always the local timeline history.
        if self.document().is_some() {
            self.host_history.store(available, Ordering::Release);
        }
    }

    /// Host mode (host undo stack): `TimelineHistory` records nothing; parameter history is only
    /// in `ParamHistory`.
    pub(super) fn host_history_enabled(&self) -> bool {
        self.document().is_some() && self.host_history.load(Ordering::Acquire)
    }

    /// Whether an explicit `begin_undo_group` group is open.
    pub(super) fn gesture_open(&self) -> bool {
        self.gesture.lock_or_recover().is_some()
    }

    /// Push a local history-state event. Not in host mode: there `owner.history_authority()`
    /// pushes the host stack's snapshot, and this payload would overwrite it with another book.
    pub(super) fn emit_history_state(&self) {
        if self.host_history_enabled() {
            return;
        }
        self.emit(
            "history_state",
            crate::editor::commands::history_state(self),
        );
    }

    /// Local timeline-history checkpoint (no host undo stack); the caller decided to record.
    pub(super) fn record_local_history_checkpoint(&self, timeline: &TimelineState, label: &str) {
        history::checkpoint(
            &mut self.history.lock_or_recover(),
            timeline,
            label.to_owned(),
            || None,
        );
    }
}

impl ParamHost for EditorSession {
    /// ARA form: the curve authority is in the document, timeline arrays are derived caches.
    /// Capture has no document: its timeline **is** the authority (same as the standalone app).
    fn uses_param_authority(&self) -> bool {
        self.document().is_some()
    }

    fn read_authority_frames(
        &self,
        track_id: &str,
        param: &str,
        start_frame: u32,
        frame_count: u32,
        stride: Option<u32>,
        with_sentinel: Option<bool>,
        binary: Option<bool>,
    ) -> Option<Result<hifishifter_kernel::models::ParamFramesPayload, String>> {
        let document = self.document()?;
        let host = track_id
            .strip_prefix(&self.namespace)
            .unwrap_or(track_id)
            .to_owned();
        self.refresh_analysis_baseline_for_root(&host, param);
        Some(document.read_authority_frames(
            &host,
            param,
            start_frame,
            frame_count,
            stride,
            with_sentinel,
            binary,
        ))
    }

    fn write_authority_frames(
        &self,
        track_id: &str,
        param: &str,
        start_frame: u32,
        values: &[f32],
        present: Option<&[bool]>,
        checkpoint: bool,
    ) -> Option<Result<serde_json::Value, String>> {
        let document = self.document()?;
        let host = track_id
            .strip_prefix(&self.namespace)
            .unwrap_or(track_id)
            .to_owned();
        if checkpoint {
            self.checkpoint_authority_step();
        }
        let rev_before = document.authority_revision();
        let write_started = std::time::Instant::now();
        let result =
            document.write_authority_range(&host, param, start_frame, values, present, false);
        let write_ms = write_started.elapsed().as_millis();
        if result.is_ok() {
            let rev_after = document.authority_revision();
            let gesture = self.param_commit_seq.fetch_add(1, Ordering::AcqRel) + 1;
            log::info!(
                "[param] commit stroke gesture={gesture} start_frame={start_frame} frames={} rev_before={rev_before} rev_after={rev_after} write_ms={write_ms}",
                values.len()
            );
            self.note_authority_step();
            self.refresh_display_from_document();
            self.mark_dirty();
            self.request_render();
            self.publish_timeline_derived();
            // Record after the refresh: the fingerprint reads the derived arrays rebuilt above.
            if is_pitch_curve_param(param) {
                // Record the presentation id (same id space as `timeline.clips[].track_id`).
                self.note_pitch_edit(track_id, start_frame, values.len() as u32);
            }
        }
        Some(result)
    }

    fn restore_authority_frames(
        &self,
        track_id: &str,
        param: &str,
        start_frame: u32,
        frame_count: u32,
        checkpoint: bool,
    ) -> Option<Result<serde_json::Value, String>> {
        let document = self.document()?;
        let host = track_id
            .strip_prefix(&self.namespace)
            .unwrap_or(track_id)
            .to_owned();
        // Push an undo point only when something will really change.
        let will_change = document.authority_has_runs_in(&host, param, start_frame, frame_count);
        if checkpoint && will_change {
            self.checkpoint_authority_step();
        }
        let result =
            document.restore_authority_range(&host, param, start_frame, frame_count, false);
        // Drive downstream only on a real change (a no-op must not trigger a full re-synthesis).
        let changed = result
            .as_ref()
            .ok()
            .and_then(|value| value.get("changed"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if result.is_ok() && changed {
            self.note_authority_step();
            self.refresh_display_from_document();
            self.mark_dirty();
            self.request_render();
            self.publish_timeline_derived();
            if is_pitch_curve_param(param) {
                self.note_pitch_edit(track_id, start_frame, frame_count);
            }
        }
        Some(result)
    }

    fn authority_revision(&self) -> u64 {
        self.document()
            .map(|document| document.authority_revision())
            .unwrap_or_else(|| self.generation.load(Ordering::Acquire))
    }

    fn timeline(&self) -> &Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, timeline: &TimelineState, operation: HistoryOp) {
        // Host mode has one history book; in-group writes are covered by the group's checkpoint.
        if self.host_history_enabled() || self.gesture_open() {
            return;
        }
        self.record_local_history_checkpoint(timeline, operation.key());
    }
    fn mark_dirty(&self) {
        self.revision_bumps_dirty.fetch_add(1, Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::AcqRel);
        // A curve write changes parameter semantics: the frontend must re-fetch this window.
        self.params_revision.fetch_add(1, Ordering::AcqRel);
        self.mark_metadata_dirty();
    }

    fn note_param_edit(&self, intent: hifishifter_kernel::editor::ParamEditIntent) {
        let mut intents = self.param_intents.lock_or_recover();
        if intents.len() >= 256 {
            intents.remove(0);
        }
        intents.push(intent);
    }
    fn publish_timeline(&self, timeline: TimelineState) {
        // Before the branch on purpose: this is the single "timeline changed" signal (all curve
        // writes and undo/redo); the Capture render version gate relies on it.
        self.revision_bumps_publish.fetch_add(1, Ordering::Relaxed);
        self.timeline_revision.fetch_add(1, Ordering::AcqRel);
        self.clip_count
            .store(timeline.clips.len() as u64, Ordering::Release);
        // Capture: no host to write back to; parameters are the authority on this timeline.
        // Only a re-render needs scheduling.
        if self.is_capture() {
            self.request_render();
            return;
        }
        // Rebase + replay: a `Conflict` from the commit gate is rebasable, so replay the user's
        // intent delta on a fresh baseline, at most `MAX_EDIT_REPLAYS` times.
        const MAX_EDIT_REPLAYS: usize = 3;
        let mut attempt = 0_usize;
        let mut failure: Option<String> = None;
        loop {
            match self.submit_workspace_edit(&timeline) {
                Ok(()) => {
                    *self.error.lock_or_recover() = None;
                    // A successful commit must re-synthesize, or the sound stays stale.
                    self.request_render();
                    break;
                }
                Err(error) => {
                    let retryable = crate::editor::errors::is_replayable_edit_conflict(&error);
                    if retryable && attempt < MAX_EDIT_REPLAYS {
                        attempt += 1;
                        // Fresh baseline: replaying on a stale one would write geometry
                        // differences back as user edits; failure counts as exhausted.
                        if let Err(reload) = self.refresh_baseline() {
                            failure = Some(format!(
                                "{error}; the baseline could not be refreshed ({reload})"
                            ));
                            break;
                        }
                        continue;
                    }
                    failure = Some(error);
                    break;
                }
            }
        }
        match failure {
            None => {}
            Some(error) => {
                if crate::editor::errors::is_replayable_edit_conflict(&error) {
                    // Transient conflicts stay out of `self.error` (terminal errors only; it
                    // would short-circuit `prepare_apply`, see R7). Short sentence for the UI,
                    // reason in `errorDetail`.
                    self.note_render_error(
                        RenderErrorCode::EditNotApplied,
                        "This edit was not applied; draw it again or refresh",
                        format!(
                            "Conflict: this edit was not applied after {} attempt(s): {error}",
                            attempt + 1
                        ),
                    );
                    if let Some(document) = self.document() {
                        document.note_edit_dropped(format!(
                            "replay budget exhausted after {} attempt(s): {error}",
                            attempt + 1
                        ));
                    }
                } else {
                    // Do not write `self.error`: it would stall `prepare_apply` and make
                    // `after_write` report later successful writes as failures.
                    self.note_render_error(
                        RenderErrorCode::EditNotApplied,
                        "This edit was not applied; draw it again or refresh",
                        error.clone(),
                    );
                    if let Some(document) = self.document() {
                        document.note_edit_dropped(error);
                    }
                }
            }
        }
    }
}

/// MIDI import shares the app's orchestration (`kernel::editor::midi_import`); it writes the
/// plugin's own pitch curves, never host geometry. Only the clipboard payload cache is ours.
impl MidiImportHost for EditorSession {
    fn clipboard_midi(&self) -> &Mutex<std::collections::VecDeque<(String, Vec<u8>)>> {
        &self.clipboard_midi
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod host_selection_tests;

/// Session-level criteria for "auto write take pitch".
#[cfg(test)]
mod auto_pitch_write_tests;

#[cfg(test)]
mod apply_state_cache_tests;
