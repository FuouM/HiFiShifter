//! Document lifecycle indexed by the real controller identity, never guessed from the last
//! document created.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/document.md

use super::extension::{ExtensionOwner, RenderDirtyReason};
use super::ownership::DocumentId;
use ara2_bridge::companion::CompanionControllerBinding;
use ara2_bridge::core::{ApiGeneration, AraError};
use ara2_bridge::plugin::ExtensionControllerLease;
use hifishifter_kernel::state::Track;
use hifishifter_plugin_core::sync::{self, try_lock_or_recover, MutexExt, DOCUMENT_TRANSACTION};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

struct RendererLease {
    lease: ExtensionControllerLease,
    _companion: Option<CompanionControllerBinding<'static>>,
    owner: Weak<ExtensionOwner>,
}

/// In-process frozen value for the embedded GUI; PCM is shared through the authorized `Arc`
/// and must never be copied through the old IPC/JSON path.
pub(crate) struct WorkspaceSnapshot {
    pub timeline: hifishifter_kernel::state::TimelineState,
    pub sources: Vec<(String, Arc<super::source::SourcePcm>)>,
    pub revision: u64,
    pub model_revision: u64,
    pub audio_revision: u64,
}

/// The workspace view the editor **last read**: fingerprint plus per-root-track params.
/// A value, not a key into a table (see the design notes).
#[derive(Debug)]
pub(crate) struct WorkspaceView {
    /// Fingerprint on the same basis as `workspace_projection_locked`; equality and logs only.
    pub projection: String,
    /// Per-root-track params the editor actually received after `edits.apply` (document ids).
    pub params:
        Arc<std::collections::BTreeMap<String, hifishifter_kernel::state::TrackParamsState>>,
    /// UI geometry generation of this view; a mismatch at commit time triggers rebase/retry.
    pub geometry_revision: u64,
}

/// Reading of the ARA document archive channel (log plus diagnostics bundle).
#[derive(Clone, Debug, Default)]
pub(crate) struct ArchiveReading {
    /// Bytes the host last handed back.
    restored_bytes: usize,
    /// Bytes we last handed to the host.
    stored_bytes: usize,
    /// Count of saves that took the "return the old payload" branch (I3).
    unmerged_returns: u32,
    /// Monotonic ms of the last "archive merged" (0 = never merged).
    merged_at_ms: u64,
}

impl ArchiveReading {
    pub(crate) fn json(&self, pending: bool, pending_reason: Option<String>) -> serde_json::Value {
        serde_json::json!({
            "restoredBytes": self.restored_bytes,
            "storedBytes": self.stored_bytes,
            "unmergedReturns": self.unmerged_returns,
            "mergedAtMs": self.merged_at_ms,
            "pending": pending,
            "pendingReason": pending_reason,
        })
    }
}

/// Reading of "was your edit adopted" (status snapshot and diagnostics bundle).
#[derive(Clone, Debug, Default)]
pub(crate) struct EditHealth {
    /// Count of edits not adopted (replay budget exhausted).
    dropped_edits: u64,
    /// Human-readable reason of the last dropped edit.
    last_drop: Option<String>,
}

impl EditHealth {
    fn drop_edit(&mut self, reason: String) {
        self.dropped_edits = self.dropped_edits.saturating_add(1);
        self.last_drop = Some(reason);
    }

    pub(crate) fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "droppedEdits": self.dropped_edits,
            "lastDrop": self.last_drop,
        })
    }
}

/// Outcome of one archive merge; "still waiting" is deliberately not a failure.
pub(crate) enum RestoreMerge {
    /// Merged (`edits` updated).
    Merged,
    /// Something is still missing (host graph not rebuilt / fade metadata in flight); keep the
    /// payload and retry.
    Waiting(String),
}

/// Grace period for the host to close an edit after a content change. Same order as the
/// bridge's `DEFERRED_EDITING_GRACE`; past it, treat the host as not closing, keep the last
/// published timeline and keep refreshing the UI instead of locking it in a conflict state.
pub(crate) const EDIT_SETTLE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Grace period before the plugin force-closes an editing session that was **never closed**.
/// Much longer than `EDIT_SETTLE_GRACE`: a slow drag is legitimate (see the design notes).
pub(crate) const FORCED_EDIT_CLOSE_GRACE: std::time::Duration = std::time::Duration::from_secs(8);

/// Readability of an ARA audio source for this plugin; three states on purpose (see the
/// design notes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceState {
    Published,
    /// Temporarily unreadable (sample access revoked / source deactivated), but the
    /// **published PCM is kept**.
    Revoked,
    Failed,
}

impl SourceState {}

/// Combined verdict on input availability; four situations, each with a different next step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputVerdict {
    Ready,
    /// The host has not delivered any audio source yet (no region / no source created).
    AwaitingRegions,
    AwaitingSamples,
    /// Access granted but unreadable, or some sources failed: an actionable real fault.
    Degraded,
}

impl InputVerdict {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::AwaitingRegions => "awaiting_regions",
            Self::AwaitingSamples => "awaiting_samples",
            Self::Degraded => "degraded",
        }
    }

    /// Decide from four counters whether the input is usable. Pure so tests can pin it;
    /// `usable` (PCM in `edit_sources`) is checked before `authorized` on purpose.
    pub(crate) fn decide(sources: usize, published: usize, failed: usize, usable: usize) -> Self {
        if usable > 0 || published > 0 {
            // Sounding PCM counts as usable; partial failure only degrades.
            return if failed > 0 {
                Self::Degraded
            } else {
                Self::Ready
            };
        }
        if failed > 0 {
            return Self::Degraded;
        }
        if sources == 0 {
            return Self::AwaitingRegions;
        }
        Self::AwaitingSamples
    }
}

/// Full reading of input availability (see [`InputVerdict`]); the counters show which step is
/// stuck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputReadiness {
    pub regions: usize,
    pub regions_with_source: usize,
    pub sources: usize,
    pub sources_authorized: usize,
    pub sources_published: usize,
    pub sources_failed: usize,
    pub model_published: bool,
    pub verdict: InputVerdict,
}

impl InputReadiness {
    pub(crate) fn summary(&self) -> String {
        format!(
            "verdict={} regions={}/{} sources={} authorized={} published={} failed={} model={}",
            self.verdict.as_str(),
            self.regions_with_source,
            self.regions,
            self.sources,
            self.sources_authorized,
            self.sources_published,
            self.sources_failed,
            self.model_published,
        )
    }
}

/// Playback-control lease the host gave this document. The thread is stored with the lease
/// because the handle guard compares the creating thread (see the design notes).
#[derive(Clone)]
pub struct PlaybackEndpoint {
    /// Thread the host created this lease on (the one the handle guard requires).
    pub thread: std::thread::ThreadId,
    /// The lease itself (`Clone`: each call takes a copy).
    pub handle: ara2_bridge::plugin::PlaybackRequestHandle,
    /// Transport-request **ticket domain** of this endpoint. Supersession in
    /// `editor::host_threads` applies only inside one domain, and transport and positioning
    /// use separate tickets (SetPosition must not void a queued Start/StopAtPosition); see
    /// [`editor::host_threads::SupersessionDomain`].
    pub supersession: std::sync::Arc<crate::editor::host_threads::SupersessionDomain>,
}

/// Upper bound for deferring a publish because the two inputs are from different generations;
/// after it, publish anyway and log both generations.
const ASSEMBLY_RETRY_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether this round's `unbound` regions should defer publishing: a pure predicate that
/// touches no lock or host (see the design notes for the three criteria).
///
/// `unbound` = regions not attached to any item; `consumed` = generation pair of the previous
/// attempt (`None` = none yet); `inputs` = generations read now; `deferred_since` = start of
/// the current deferral run; `now` = supplied by the caller so tests need not sleep.
pub(crate) fn should_defer_assembly(
    unbound: usize,
    consumed: Option<(u64, u64)>,
    inputs: (u64, u64),
    deferred_since: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    if unbound == 0 {
        return false;
    }
    let Some(consumed) = consumed else {
        return false;
    };
    if consumed == inputs {
        return false;
    }
    deferred_since.is_none_or(|since| now.duration_since(since) < ASSEMBLY_RETRY_BUDGET)
}

/// Outcome of one assembly attempt. `assembly_dirty` stays set on `Deferred` and is cleared on
/// `Published`, hence not a `bool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssemblyOutcome {
    Published,
    /// The two inputs are not aligned yet: **keep the last published timeline** and retry at
    /// the next safe point.
    Deferred,
}

/// An import whose item exists in the host but is not yet claimed by ARA. The ledger of "who
/// has not arrived": register at import, reconcile on each ARA-graph publish round.
pub(crate) struct PendingImport {
    pub item: String,
    /// Source file path written at import time (the waveform grant check needs it, see
    /// `pending_import_for_source`).
    pub source_path: String,
    /// Landing track (the adopted manifest guid when a new track was created).
    pub landed_track: Option<String>,
    /// Registration time; `after_ms` and the tripwire are measured from it.
    pub requested_at: std::time::Instant,
    /// Publish rounds elapsed; the only reading that tells how long we waited.
    pub rounds: u32,
    /// `stalled` was already reported (once per entry).
    pub stall_reported: bool,
}

/// A promotion: a pending import was finally claimed by an ARA-graph round (or host manifest).
pub(crate) struct ResolvedImport {
    pub item: String,
    /// Source path written at import (logs and frontend may use it; from the import command,
    /// not the host).
    pub source_path: String,
    /// **Un-namespaced** clip id (`ara-item-{guid}`); callers prefix their own namespace.
    pub clip_id: String,
    pub landed_track: Option<String>,
    pub rounds: u32,
    pub elapsed: std::time::Duration,
}

/// Whether two source paths name the same file (case and separators are normalised; loosening
/// is safe, see the design notes).
fn same_source_path(left: &str, right: &str) -> bool {
    fn normalised(value: &str) -> String {
        value.replace('/', "\\").to_ascii_lowercase()
    }
    !left.is_empty() && !right.is_empty() && normalised(left) == normalised(right)
}

/// Consecutive rounds a region may stay unclaimed before it is worth a WARN (3; below it,
/// DEBUG).
const UNBOUND_WARN_STREAK: u32 = 3;

/// Snapshot of the facts needed to reconcile pending imports, passed in as data so the
/// reconciler never takes a lock (see the design notes).
pub(crate) struct ImportClaims {
    /// Item GUIDs in this round's host inventory (projection of the caller's `ui_tracks`).
    pub present_items: std::collections::BTreeSet<String>,
    /// region key -> document clip id (same snapshot as `PresentedIds`).
    pub clip_ids: std::collections::HashMap<u64, String>,
    /// region key -> item GUID (read-only clone of `region_items`).
    pub region_items: std::collections::HashMap<u64, String>,
}

impl ImportClaims {
    /// Item GUID -> clip id in the current timeline (**no namespace**; the caller adds it).
    /// A live region claim wins (has a source); otherwise fall back to the host inventory
    /// (a placeholder can be drawn). Same rule as `clip_for_host_item`.
    fn clip_for_item(&self, item: &str) -> Option<String> {
        if let Some((key, _)) = self
            .region_items
            .iter()
            .find(|(_, bound)| bound.as_str() == item)
        {
            if let Some(clip) = self.clip_ids.get(key) {
                return Some(clip.clone());
            }
        }
        self.present_items
            .contains(item)
            .then(|| format!("ara-item-{item}"))
    }
}

/// Outcome of one automatic apply (`apply_workspace_edits_with_progress`); see
/// [`crate::render::input::RenderOutcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApplyOutcome {
    Published,
    /// Audio content exists but no renderable clip this round: **publish nothing**, retry next
    /// round. A non-empty `report` means the empty streak just crossed its budget (report once).
    Nothing {
        report: Option<EmptyStreak>,
    },
    /// **No audio content** on the timeline (MIDI only / empty project): silence is expected.
    /// Unlike `Nothing`, it does not accumulate the empty-round budget.
    Silent,
}

/// Whether to retry the document-level archive merge now (pure; see
/// `archive_merge_input_stamp`): when not inside the backoff window, or when the decision
/// inputs changed inside it.
fn archive_merge_due(
    now: std::time::Instant,
    next: Option<std::time::Instant>,
    last_stamp: Option<u64>,
    stamp: u64,
) -> bool {
    match next {
        Some(at) if now < at => last_stamp != Some(stamp),
        _ => true,
    }
}

/// Consecutive empty rounds worth telling the user (about 10 s at 4 Hz).
const EMPTY_ROUNDS_MAX: u32 = 40;

/// Empty-round retry base and cap (see [`DocumentSession::empty_round_retry`]).
const EMPTY_RETRY_BASE_MS: u32 = 150;
const EMPTY_RETRY_MAX_MS: u32 = 1_000;

/// Wall-clock cap on the empty streak: report once at the deadline regardless of round count.
const EMPTY_BUDGET_MS: u64 = 10_000;

/// Accumulated empty-round reading ([`DocumentSession::note_empty_round`] returns it **once,
/// on the round that crosses the budget**).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EmptyStreak {
    pub rounds: u32,
    pub elapsed_ms: u64,
}

/// Wall-clock ms; serves only the empty-streak budget, never audio/video timing.
fn wall_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Source of one host **structural** change. Callbacks only register it; [`StructureGate`]
/// settles once after the host goes quiet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StructureChange {
    /// Content callbacks between `beginEditing` and `endEditing` (region add/remove/edit,
    /// model settle).
    EditSession,
    /// Inventory / geometry was read as "possibly changed" (binding, allocation, foreground
    /// restore, take facts).
    Inventory,
    InstanceBound,
    /// A component-state / ARA archive payload arrived (changes param authority, not geometry).
    ComponentState,
}

impl StructureChange {
    pub(crate) const ALL: [Self; 4] = [
        Self::EditSession,
        Self::Inventory,
        Self::InstanceBound,
        Self::ComponentState,
    ];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::EditSession => 0,
            Self::Inventory => 1,
            Self::InstanceBound => 2,
            Self::ComponentState => 3,
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::EditSession => "edit",
            Self::Inventory => "inventory",
            Self::InstanceBound => "binding",
            Self::ComponentState => "state",
        }
    }
}

/// Facts handed to the caller when a settle falls due (readings only, not part of the rule).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SettleRequest {
    /// Forced by starvation protection (the host kept editing; the window never went quiet).
    pub starved: bool,
    /// Milliseconds since the first registration.
    pub waited_ms: u64,
}

/// **Structure gate**: document-level coalescing window for host structural changes.
///
/// Callbacks only [`Self::note`] (O(1), no locks, no host calls); one tick point settles when
/// the coalescing window has passed or the starvation cap is hit. Settling is single-flight
/// and backs off after failures. Full rationale: design notes.
#[derive(Default)]
pub(crate) struct StructureGate {
    dirty: std::sync::atomic::AtomicBool,
    /// Due time of the coalescing window (ms; 0 = nothing pending).
    due_at_ms: std::sync::atomic::AtomicU64,
    /// Time of the **first** registration of this run (ms; 0 = nothing pending); start of the
    /// starvation cap. Kept apart from `due_at_ms`, which every registration pushes back.
    first_at_ms: std::sync::atomic::AtomicU64,
    in_flight: std::sync::atomic::AtomicBool,
    /// Backoff deadline (ms; 0 = not backing off).
    retry_at_ms: std::sync::atomic::AtomicU64,
    failures: std::sync::atomic::AtomicU32,
    /// Registration generation: registrations arriving during a settle must survive its
    /// completion.
    generation: std::sync::atomic::AtomicU64,
    merged: std::sync::atomic::AtomicU32,
    /// Per-reason registrations this round (index: [`StructureChange::index`]).
    counts: [std::sync::atomic::AtomicU32; 4],
    /// Registrations and per-reason split **taken** by the last settle (readings; moved here
    /// when the settle begins).
    last_merged: std::sync::atomic::AtomicU32,
    last_counts: [std::sync::atomic::AtomicU32; 4],
}

impl StructureGate {
    /// Coalescing window: of N registrations in one batch edit only the last one counts.
    pub(crate) const SETTLE_MS: u64 = 60;
    /// Starvation cap: while the host keeps editing, settle at least this often.
    pub(crate) const MAX_DEFER_MS: u64 = 400;
    pub(crate) const MAX_BACKOFF_MS: u64 = 2_000;

    /// Register one structural change. **O(1)**; callable from any thread or ARA callback
    /// (takes no lock, never calls the host).
    pub(crate) fn note(&self, change: StructureChange) {
        self.counts[change.index()].fetch_add(1, Ordering::Relaxed);
        self.merged.fetch_add(1, Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::AcqRel);
        let now = wall_millis().max(1);
        // Write the first registration only once: rewriting it would turn the starvation
        // start into a second `due_at_ms`.
        let _ = self
            .first_at_ms
            .compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire);
        self.dirty.store(true, Ordering::Release);
        self.due_at_ms
            .store(now + Self::SETTLE_MS, Ordering::Release);
    }

    /// Whether a pending settle is due (window passed **or** starved, and not backing off).
    pub(crate) fn due(&self) -> Option<SettleRequest> {
        if !self.dirty.load(Ordering::Acquire) {
            return None;
        }
        let now = wall_millis();
        let retry = self.retry_at_ms.load(Ordering::Acquire);
        if retry != 0 && now < retry {
            return None;
        }
        let first = self.first_at_ms.load(Ordering::Acquire);
        let waited_ms = if first == 0 {
            0
        } else {
            now.saturating_sub(first)
        };
        // Both due conditions are required: with only the window, a 5 s delete storm would
        // defer settling forever (every registration pushes the window back).
        let starved = first != 0 && waited_ms >= Self::MAX_DEFER_MS;
        if !starved && now < self.due_at_ms.load(Ordering::Acquire) {
            return None;
        }
        Some(SettleRequest { starved, waited_ms })
    }

    /// Whether inside the failure backoff window (the write-back path may bypass with `force`).
    pub(crate) fn blocked(&self) -> bool {
        let retry = self.retry_at_ms.load(Ordering::Acquire);
        retry != 0 && wall_millis() < retry
    }

    /// Try to take the settle right. `None` = someone else is settling; the caller must
    /// return immediately.
    pub(crate) fn begin(&self) -> Option<SettleLease<'_>> {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        // Move this round's readings to `last_*`: registrations arriving during the settle
        // belong to the next round.
        let merged = self.merged.swap(0, Ordering::AcqRel);
        self.last_merged.store(merged, Ordering::Release);
        for (index, counter) in self.counts.iter().enumerate() {
            self.last_counts[index].store(counter.swap(0, Ordering::AcqRel), Ordering::Release);
        }
        // The starvation start is consumed with this round; later registrations rewrite it.
        self.first_at_ms.store(0, Ordering::Release);
        Some(SettleLease {
            state: self,
            generation: self.generation.load(Ordering::Acquire),
            outcome: None,
        })
    }

    pub(crate) fn last_merged(&self) -> u32 {
        self.last_merged.load(Ordering::Acquire)
    }

    pub(crate) fn last_reasons(&self) -> String {
        let mut parts = Vec::new();
        for change in StructureChange::ALL {
            let count = self.last_counts[change.index()].load(Ordering::Acquire);
            if count > 0 {
                parts.push(format!("{}:{count}", change.code()));
            }
        }
        if parts.is_empty() {
            "none".to_owned()
        } else {
            parts.join(",")
        }
    }

    fn finish(&self, complete: bool, generation: u64) {
        self.in_flight.store(false, Ordering::Release);
        if complete {
            self.failures.store(0, Ordering::Release);
            self.retry_at_ms.store(0, Ordering::Release);
            // Clear dirty only when no new registration arrived; those wait for the next tick.
            if self.generation.load(Ordering::Acquire) == generation {
                self.dirty.store(false, Ordering::Release);
                self.due_at_ms.store(0, Ordering::Release);
                self.first_at_ms.store(0, Ordering::Release);
            }
        } else {
            let failures = self.failures.fetch_add(1, Ordering::AcqRel) + 1;
            let shift = failures.saturating_sub(1).min(4);
            let backoff = (250u64 << shift).min(Self::MAX_BACKOFF_MS);
            self.retry_at_ms
                .store(wall_millis() + backoff, Ordering::Release);
            // Keep dirty: a failure is not "no change"; the next due time must publish it.
            self.dirty.store(true, Ordering::Release);
            self.due_at_ms.store(wall_millis(), Ordering::Release);
        }
    }

    pub(crate) fn failures(&self) -> u32 {
        self.failures.load(Ordering::Acquire)
    }
}

/// Settle-right lease: released on `Drop` (covers panics and every early return). The result
/// is recorded on the lease rather than consumed by `complete(self)`; see the design notes.
pub(crate) struct SettleLease<'a> {
    state: &'a StructureGate,
    generation: u64,
    outcome: Option<bool>,
}

impl SettleLease<'_> {
    pub(crate) fn complete(&mut self) {
        if self.outcome.is_none() {
            self.outcome = Some(true);
            self.state.finish(true, self.generation);
        }
    }
    pub(crate) fn abort(&mut self) {
        if self.outcome.is_none() {
            self.outcome = Some(false);
            self.state.finish(false, self.generation);
        }
    }
}

impl Drop for SettleLease<'_> {
    fn drop(&mut self) {
        // Explicit settles already released; only early exits (no grant / no host / token
        // unchanged) get here.
        if self.outcome.is_none() {
            self.state.in_flight.store(false, Ordering::Release);
        }
    }
}

/// Input fingerprint of the authorized track-row cache: `(model generation, region-table
/// generation, host-inventory geometry generation, host-inventory content generation)`.
/// These are all the inputs `workspace_timeline_locked` reads for `tracks`; omit one and the
/// rows stay stale after that kind of change.
pub(crate) type WorkspaceTracksStamp = (u64, u64, u64, u64);

/// Reading of one "instance storm": how many instances were created and how long it took;
/// one log line per storm.
#[derive(Default)]
pub(crate) struct InstanceStorm {
    count: usize,
    /// Since when the count has been unchanged.
    since: Option<std::time::Instant>,
    /// Instance count when this wave **began** (= the last stable count); not the previously
    /// observed count, see the design notes.
    baseline: usize,
    started: Option<std::time::Instant>,
    /// Count already reported (never report one number twice).
    reported: usize,
    /// Wave number already reported (from 1); tells apart the open-project wave and the
    /// rebuild wave after a host undo.
    wave: u32,
    /// Arrival time of this wave's first `create_playback_region` (written by the model
    /// callback; the count-change observation comes a tick later and would read 0 ms).
    first_created_at: Option<std::time::Instant>,
}

/// Shared state of one ARA document.
///
/// # Lock order (mandatory)
///
/// When several locks are held at once, take them in this order; taking them in
/// reverse deadlocks:
///
/// 1. `transaction`: outermost, the short geometry/edit transaction.
/// 2. `edits`: the edit authority; workspace views and snapshots take it before
///    composing the timeline.
/// 3. `timeline`.
/// 4. Host facts: `ui_tracks` → `host_folder_children` / `clip_ids` / `regions` /
///    `region_items` / `authorized_takes` / `authorized_sources` / `render_facts`.
/// 5. `region_owners()` (process-wide table): the innermost leaf lock.
///
/// Exceptions and constraints:
/// - `region_owners()` is a leaf: while it is held, take none of the locks above.
///   It is taken in the `ara/model.rs` callbacks (no document lock held) and in the
///   `render/extension.rs` queries (inside `transaction`); both take it last.
/// - `RenderFacts` sampling (`refresh_ui_inventory`) runs inside `transaction` and
///   outside the other document locks, so it cannot deadlock against the
///   `render_facts` read in `workspace_projection_locked`.
/// - Long work under a lock (host API calls, neural inference) must `clone` the data
///   out and unlock first; see "host calls never hold internal locks" in
///   `render/extension.rs`.
#[derive(Default)]
pub struct DocumentSession {
    controller: AtomicUsize,
    alive: AtomicBool,
    ever_had_renderer: AtomicBool,
    renderers: Mutex<Vec<RendererLease>>,
    pub generation: Mutex<Option<ApiGeneration>>,
    pub sequence_regions: Mutex<HashMap<u64, HashSet<u64>>>,
    /// Real sequence key -> flat region-sequence index (= mapping-layer track index). Only
    /// recognises tracks that have a sequence but no clip (they stay parameter roots); never a
    /// guess by name or position.
    pub sequence_track_index: Mutex<HashMap<u64, usize>>,
    pub regions: Mutex<HashMap<u64, hifishifter_ara::mapping::AraPlaybackRegion>>,
    /// region key -> clip id **cache**. The authority is the region key; absence is not an
    /// error ([`Self::clip_id_for`] recomputes it).
    pub clip_ids: Mutex<HashMap<u64, String>>,
    /// region key -> host item GUID. **Snapshot table** (`Mutex<Arc<..>>`): readers lock and
    /// clone once and never hold the guard across another lock or call (breaks the
    /// `ui_tracks`/`region_items` lock cycle).
    pub region_items: Mutex<Arc<HashMap<u64, String>>>,
    /// Active take GUID of each region's item at ARA grant time (region_key -> take GUID). Only
    /// the take with this GUID may carry the authorized media; the others stay source-less.
    pub authorized_takes: Mutex<HashMap<u64, String>>,
    /// Source file path of each region's active take at grant time (region_key -> path),
    /// written together with [`Self::authorized_takes`]. Fallback when the take GUID changed
    /// but the file did not; an empty or unreadable path still means "do not attach".
    pub authorized_sources: Mutex<HashMap<u64, String>>,
    /// Readability of each ARA audio source (persistentID -> state), for the UI and self-heal.
    /// Published PCM is replaced only when a source is destroyed, its content version changed
    /// and the new one is ready, or the document closes.
    pub source_states: Mutex<HashMap<String, SourceState>>,
    /// Local patch (T8): this document controller's graph ledger. The model hands it over from
    /// the `document_controller` closure; absent means an empty ledger (pure observation).
    pub graph_ledger: Mutex<Option<std::sync::Arc<ara2_bridge::plugin::GraphLedger>>>,
    /// Latest input-availability reading computed by the **model side** (`None` = never
    /// computed, handled as the legacy behaviour so unknown is not turned into "not ready").
    pub readiness: Mutex<Option<InputReadiness>>,
    /// Host inventory (track / item geometry); a snapshot table like [`Self::region_items`].
    pub ui_tracks: Mutex<Arc<std::collections::BTreeMap<String, crate::host::UiTrack>>>,
    pub ui_known_tracks: Mutex<HashSet<String>>,
    /// Track ids whose **parent comes from the REAPER folder structure** (see `host::folder`).
    /// Private groups must not rewrite those edges; tracks without a host parent are not
    /// recorded, so private grouping can still cover them.
    pub host_folder_children: Mutex<std::collections::BTreeSet<String>>,
    /// Split lineage: right-half item GUID -> left-half (parent) item GUID, so the right half
    /// shows the parent's waveform at once. Separate from parameter-curve `split_parents`.
    pub split_media_from: Mutex<HashMap<String, String>>,
    /// Since when each item without audio has been waiting (item GUID -> first time it became
    /// in-flight). Answers only "how long" (`wait_seconds`); the state is always `pending`.
    pub pending_since: Mutex<HashMap<String, std::time::Instant>>,
    /// Playback regions **skipped** by the latest mapping (index + language-neutral reason
    /// code); surfaced in the GUI payload so MIDI / zero-length items do not vanish silently.
    pub skipped_regions: Mutex<Vec<(usize, String)>>,
    /// Last diagnostic line and when it was printed (dedup; see `log_diag_if_changed`): print
    /// on change, otherwise every 10 s.
    last_diag: Mutex<Option<(String, std::time::Instant)>>,
    /// Last `item map` reading printed (dedup; see `log_item_map`). Separate from `last_diag`
    /// because the two lines describe different tables.
    last_item_map: Mutex<Option<String>>,
    pub(crate) last_media_diag: Mutex<Option<String>>,
    /// Duplicate clips **collapsed** by the last presentation round (see
    /// `present_host_inventory`, T-S2-2); a presentation-layer fact the render timeline hides.
    pub(crate) presentation_dupes: std::sync::atomic::AtomicUsize,
    /// Generation token `(change_count, model, scope)` of the last **complete** host-inventory
    /// sampling. Document-level so any instance hits the same cache (see
    /// [`crate::render::extension::ExtensionOwner::refresh_ui_inventory`]).
    pub ui_inventory_stamp: Mutex<Option<(i32, u64, u64)>>,
    /// Time of the last **complete** sampling. Kept next to the token because take-level facts
    /// (reverse) may not advance the project change count; after
    /// [`crate::render::extension::FACTS_REFRESH_INTERVAL`] a resample is forced.
    pub ui_inventory_sampled_at: Mutex<Option<std::time::Instant>>,
    /// Host audio reading, **document-level and rewritten every tick** (see
    /// `ExtensionOwner::publish_host_audio_status`), so there is one writer.
    pub host_audio: Mutex<crate::render::extension::HostAudioReading>,
    /// Reading of the last **successful** geometry solve `(assigned regions, bound)`; `None` =
    /// no successful solve this generation (distinct from a solve that gave 0).
    pub(crate) binding_solve: Mutex<Option<(usize, usize)>>,
    /// Since when the `Connecting` state has lasted (cleared on leaving it); watchdog input,
    /// see [`crate::render::extension::CONNECTING_WATCHDOG`].
    pub(crate) connecting_since: Mutex<Option<std::time::Instant>>,
    /// The **only** history of parameter edits: `ParamHistory` (host entries + local
    /// snapshots). Document-level because one host Ctrl+Z affects the whole project.
    pub(crate) param_history: Mutex<crate::render::param_history::ParamHistory>,
    /// Instance-storm reading: how many were built and how long it took (see
    /// [`InstanceStorm`]).
    pub(crate) instance_storm: Mutex<InstanceStorm>,
    /// Snapshot of facts in the last host inventory that ARA cannot express but that change
    /// the render result (reverse, channel mode, looped source); see
    /// `host::geometry::RenderFacts`.
    pub render_facts: Mutex<crate::host::geometry::RenderFacts>,
    /// Consecutive "nothing renderable this round" count / start (Unix ms) / already reported.
    /// A flash of emptiness while dragging a clip is normal; a lasting one is reported once.
    empty_rounds: AtomicU32,
    empty_since_ms: AtomicU64,
    empty_reported: AtomicBool,
    /// Per-source **interleaved view** of this document (see `render::interleaved`); kept on
    /// the document so instances share it instead of each copying it.
    pub interleaved: super::interleaved::InterleavedCache,
    pub sources: Mutex<HashMap<String, Arc<super::source::SourcePcm>>>,
    pub edit_sources: Mutex<HashMap<String, Arc<super::source::SourcePcm>>>,
    /// Last observed **media facts** per host item (item GUID -> source identity). Grow-only;
    /// pruned by key only when the region set changes or the document closes.
    pub media_facts:
        Mutex<std::collections::BTreeMap<String, crate::editor::media_identity::PcmFacts>>,
    /// ARA audio sources that are authorized but **failed to read** (`audioSource.persistentID`
    /// -> reason). Kept apart from `ready` so a read failure is not reported as a host conflict.
    pub source_failures: Mutex<HashMap<String, String>>,
    pub(crate) pending_imports: Mutex<Vec<PendingImport>>,
    /// Consecutive rounds a region stayed unclaimed (region key -> `(rounds, first time)`);
    /// WARN only after [`UNBOUND_WARN_STREAK`] rounds.
    pub(crate) unbound_streaks: Mutex<HashMap<u64, (u32, std::time::Instant)>>,
    /// Why this plugin refused to create a region: bounded ring buffer (32), newest last.
    pub region_rejections: Mutex<std::collections::VecDeque<String>>,
    /// PCM may arrive after structure callbacks; do not borrow the model/scope versions to
    /// trigger GUI resource backfill.
    pub editor_audio_revision: AtomicU64,
    pub timeline: Mutex<Option<hifishifter_kernel::state::TimelineState>>,
    /// Assembler **input A**: the ARA-side region table (one row per playback region). Clips
    /// come only from [`Self::rebuild_timeline_locked`] (see
    /// `hifishifter_kernel::editor::assembly`).
    pub region_rows: Mutex<Vec<hifishifter_kernel::editor::assembly::RegionRow>>,
    pub region_tracks: Mutex<Vec<hifishifter_kernel::editor::assembly::TrackRow>>,
    /// `spans` of the latest assembly: clip id -> indices of the region rows inside it. Not a
    /// second clip set; PCM grants, media-duration index and `ara.item-map` read it.
    pub assembly_spans: Mutex<std::collections::BTreeMap<String, Vec<usize>>>,
    pub assembly_unbound: Mutex<Vec<usize>>,
    /// Generation: how many times assembly **input A** (`region_rows`) was written. One counter
    /// answers "same pair as last round?" (see [`Self::assembly_consumed`]).
    pub(crate) region_rows_stamp: AtomicU64,
    pub(crate) ui_tracks_stamp: AtomicU64,
    /// Generation pair `(ui_tracks_stamp, region_rows_stamp)` consumed by the last assembly
    /// attempt; if unchanged, retrying gives the same answer, so publish.
    pub(crate) assembly_consumed: Mutex<Option<(u64, u64)>>,
    /// Start of the current run of deferred publishes (`None` = not deferring); bounded by
    /// `ASSEMBLY_RETRY_BUDGET` so dragging an item cannot freeze the UI.
    pub(crate) assembly_deferred_since: Mutex<Option<std::time::Instant>>,
    /// Assembly inputs changed and were not consumed yet. Writers only set it; the actual
    /// re-assembly happens at a timer / settle point that holds none of the related locks
    /// (`std::sync::Mutex` is not reentrant).
    pub(crate) assembly_dirty: AtomicBool,
    /// Whether the ARA model was delivered **at least once**. Until then the published
    /// timeline is left alone (the inventory can arrive before the model).
    pub ara_model_seen: std::sync::atomic::AtomicBool,
    pub track_bindings: Mutex<crate::state_channel::TrackBindings>,
    pub revision: AtomicU64,
    pub render_epoch: AtomicU64,
    /// Pending "content changed" callbacks (region add / edit / remove) not yet collapsed into
    /// one invalidation: callbacks only `fetch_add(1)`; `end_editing` does the real
    /// invalidation once (`swap(0)`), and the view timer sweeps once per tick.
    pub(crate) pending_content_invalidation: AtomicU32,
    pub scope_revision: AtomicU64,
    /// Pure-GUI host decoration version; does not change edit curves or the neural-synthesis
    /// generation.
    pub ui_geometry_revision: AtomicU64,
    /// (model generation, time) when [`Self::ui_geometry_revision`] last advanced: the
    /// document-level generation advances once per model generation, not once per instance.
    pub(crate) ui_geometry_model: AtomicU64,
    /// Generation of the editor's **visible content**: advances on assembly publish, source
    /// state change and projection change after a host write-back. Not `ui_geometry_revision`
    /// (host geometry), and an atomic rather than a bool so a projection can record which
    /// generation it projected.
    pub presentation_revision: AtomicU64,
    /// `ui_geometry_revision` at the last re-projection of the atlas into `edits.params`;
    /// views are rebuilt only after geometry really changed.
    resynced_geometry: AtomicU64,
    /// **Whether the model has settled** (independent of whether the input is readable).
    /// Writers: `prepare_renderers` (true), `clear_renderers_locked` (false) and
    /// `mark_model_unsettled` (false, first mapping failed). `input_verdict()` answers the
    /// other half; neither stands in for the other.
    pub model_settled: AtomicBool,
    /// Model-settle rounds since the last real settle (**including no-change rounds**); target
    /// reading `rounds=1 callbacks=52`, not 52 rounds.
    pub model_rounds: AtomicU64,
    /// ARA model callbacks the host made since the last settle round; pairs with
    /// `model_rounds` to show how well coalescing works.
    pub model_callbacks: AtomicU64,
    /// Document-level "model settled" generation, +1 per settle. Instances refresh their own
    /// host geometry on their worker, deduplicated by this generation, so the settle fan-out
    /// is one atomic write regardless of instance count.
    pub generation_seq: AtomicU64,
    /// Cache of the authorized track rows: `(inputs it was computed from, result)`. Valid
    /// while the four generations of [`WorkspaceTracksStamp`] match; refreshed at settle.
    pub workspace_tracks: Mutex<Option<(WorkspaceTracksStamp, std::sync::Arc<Vec<Track>>)>>,
    /// Whether the host granted sample access to at least one source (separates "no region
    /// yet" from "region present, access not opened").
    pub samples_access_granted: AtomicBool,
    /// Whether the host is inside a `beginEditing` / `endEditing` session. Separate from
    /// `ready`: a not-ready window inside a session is a deferral, not a host conflict.
    pub editing_session: AtomicBool,
    /// Monotonic ms when the editing session began (0 = not in a session); read off the audio
    /// thread, see [`Self::request_settle_if_overdue`].
    pub editing_since_ms: std::sync::atomic::AtomicU64,
    /// Monotonic ms when the model first became dirty since the last successful publish
    /// (0 = clean); the plugin-side criterion for "dirty for too long without a flush".
    pub model_dirty_since_ms: std::sync::atomic::AtomicU64,
    /// Plugin-side **request** to force-close an editing session (set by non-ARA threads,
    /// consumed by the ARA thread at the entry of the next callback; the bridge's
    /// `PluginRuntime` is not `Send`/`Sync`, so it must not be called directly).
    pub forced_edit_close: AtomicBool,
    pub forced_model_flush: AtomicBool,
    /// Pending work left when `prepare_renderers` on the host thread skipped for lack of the
    /// transaction (WP-6); the 20 ms tick (`service_render_retries`) retries it.
    pub model_settle_pending: AtomicBool,
    /// "Host resync" pending work registered by entries such as `setActive` (WP-6); merged by
    /// the next structure-gate tick into one inventory refresh plus one `HostResync` notice.
    pub pending_host_resync: AtomicBool,
    /// Last time the render permission was revoked by a host content change (see
    /// [`Self::clear_renderers`]); separates "just changed, waiting for the host to settle"
    /// from "no usable input".
    pub last_content_change: Mutex<Option<std::time::Instant>>,
    pub transaction: Mutex<()>,
    pub edits: Arc<Mutex<crate::state_channel::EditState>>,
    pub id: DocumentId,
    pub clock: Arc<super::transport::TransportClock>,
    pub playback: Mutex<Option<PlaybackEndpoint>>,
    pub host_undo: crate::host::undo::HostUndo,

    /// Per-second count of render-input invalidations (diagnostics, see
    /// `invalidate_render_input`); a burst above the threshold emits one WARN.
    render_epoch_window: Mutex<(Option<std::time::Instant>, u32)>,
    /// Host BPM / time-signature reading (VST3 process context). The tempo-map scale points
    /// need it, and the scale projection runs on `DocumentSession`, which cannot see the
    /// per-view `ProjectState`.
    pub host_meter: Mutex<HostMeter>,
    /// The host's real tempo map and time signatures from the ARA musical context.
    /// Document-level fact, kept with `host_meter` and `musical_projection` so the cache key
    /// covers tempo-map changes. `None` = not provided or unreadable; the projection falls
    /// back to the VST3 single-point tempo.
    pub host_tempo_map: Mutex<Option<crate::ara::model::HostTempoMap>>,
    /// Projection cache of the plugin's own musical context, keyed by "input generation" (see
    /// [`DocumentSession::project_plugin_musical_context_locked`]).
    pub musical_projection: Mutex<Option<(MusicalProjectionKey, PluginMusicalProjection)>>,
    /// Edits restored from the ARA archive, waiting for the model graph to be ready. On the
    /// document because the archive arrives before the model graph is rebuilt; merged by the
    /// existing owner `pending_restore` path (`ExtensionOwner::merge_pending_restore`).
    pub pending_archive_restore: Mutex<Option<crate::state_channel::EditState>>,
    /// Last payload **actually merged**: `(user-data digest, edits.revision at merge time)`.
    /// If the authority has not moved since, merging the same payload again is a no-op and is
    /// skipped (one host Ctrl+Z hands the same state to every instance).
    last_merged: Mutex<Option<(u64, u64)>>,
    /// Earliest time to try the document-level archive merge again (backoff, because the host
    /// graph needs hundreds of ms to seconds to grow).
    archive_merge_next_attempt: Mutex<Option<std::time::Instant>>,
    /// Shape of the **decision inputs** at the last merge attempt (see
    /// [`Self::archive_merge_stamp`]); a change retries at once, otherwise the backoff holds.
    archive_merge_input_stamp: Mutex<Option<u64>>,
    /// Host track GUIDs this instance **created itself** (`create_host_track` / paste /
    /// import). The inventory scope is "own track + folder descendants" but new tracks land
    /// as siblings, so only this registry makes them visible. Capped (oldest dropped), never
    /// auto-pruned.
    pub adopted_tracks: Mutex<Vec<String>>,
    /// [G5] Whether an ARA edit session (`beginEditing` ... `endEditing`) is open right now.
    /// The SDK defines a restore session as an edit session (`ARAInterface.h:2938-2943`), so
    /// a payload arriving inside one is an undo/redo and **must** overwrite the online state.
    in_edit_session: std::sync::atomic::AtomicBool,
    /// Staged payloads of an ARA 2 **partial archive** (`Selected` branch of
    /// `restoreObjectsFromArchive`). Merged key by key (what the payload carries overwrites);
    /// the full-document `apply` + `merge` path would overwrite other state with empties.
    pub pending_partial_restore: Mutex<Vec<crate::state_channel::EditState>>,
    /// Last successfully encoded full archive, returned when `storeDocumentToArchive` is
    /// called before the graph is ready, so the host never sees a failed store.
    pub archive_cache: Mutex<Option<Vec<u8>>>,
    /// Reading of the ARA document archive channel (see [`ArchiveReading`]); evidence, kept
    /// apart from the data in `archive_cache`.
    pub archive_reading: Mutex<ArchiveReading>,
    pub edit_health: Mutex<EditHealth>,
    /// Runtime geometry journal: with locking off it only keeps books; with locking on it is
    /// the input of parameter transactions.
    pub(crate) geometry_journal: Mutex<hifishifter_kernel::editor::param_geometry::GeometryJournal>,
    /// Host-inventory enumeration is **failing / abandoned midway** (default false = usable;
    /// reversed so `..Default::default()` works). Set at entry, cleared on success.
    pub(crate) inventory_incomplete: std::sync::atomic::AtomicBool,
    /// Document-level coalescing window of host **structural changes** (register / settle /
    /// single-flight / backoff); document-level because a settle covers all owners' scopes.
    /// Registering and settling are separate methods on purpose, see [`StructureGate`].
    pub(crate) structure: StructureGate,
    /// clip id -> consecutive **complete** inventory rounds without seeing it (grace counter
    /// for ghost clips).
    pub(crate) orphan_streak: Mutex<std::collections::HashMap<String, u32>>,
    pub(crate) last_geometry_report:
        Mutex<Option<hifishifter_kernel::editor::param_geometry::TransformReport>>,
    /// Per-root-track **analysis baseline**: the sole authority of derived raw values (see
    /// `RootBaseline`). One writer ([publish_baseline]); display is always derived from it.
    pub(crate) baseline: Mutex<
        std::collections::BTreeMap<
            String,
            hifishifter_kernel::editor::param_authority::RootBaseline,
        >,
    >,
    /// ARA change-notification queue, injected by `runtime.rs` when the plugin is built. The
    /// host must be notified reliably (`ARAInterface.h:2098-2099` / `:2116-2117` / `:2144-2145`).
    update_emitter: Mutex<Option<ara2_bridge::plugin::UpdateEmitter>>,
    /// modification persistentID -> host handle identity `(index, session)`; notifications are
    /// delivered by host handle. Stored in both directions (`modification_ids` is the reverse,
    /// needed by the partial-archive writer, which only gets handles).
    modification_handles: Mutex<HashMap<String, ara2_bridge::core::RawHandle>>,
    modification_ids: Mutex<HashMap<(std::num::NonZeroU32, std::num::NonZeroU64), String>>,
    editor: OnceLock<Result<Arc<crate::editor::session::EditorSession>, String>>,
}

/// Recover the region key from a clip id (`ara-region-{key}`, see
/// `ara::mapping::MappingIdentities`); gives the same value as a `clip_ids` cache hit.
/// Legacy position-derived ids (`ara-clip-{N}`) cannot be reversed.
pub(crate) fn parse_region_key_from_clip_id(clip_id: &str) -> Option<u64> {
    clip_id
        .strip_prefix("ara-region-")?
        .parse::<u64>()
        .ok()
        .filter(|key| *key != 0)
}

/// Snapshot of the host musical reading; default 120 BPM 4/4 (same as `TimelineState::default`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HostMeter {
    pub bpm: f64,
    pub numerator: u32,
    pub denominator: u32,
}

impl Default for HostMeter {
    fn default() -> Self {
        Self {
            bpm: 120.0,
            numerator: 4,
            denominator: 4,
        }
    }
}

/// Key of the scale-projection cache: settings generation + host musical reading, including
/// the ARA tempo map (BPM/meter and tempo-map changes bypass the settings generation).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MusicalProjectionKey {
    settings: u64,
    bpm_bits: u64,
    numerator: u32,
    denominator: u32,
    tempo_map: Option<crate::ara::model::HostTempoMap>,
}

impl MusicalProjectionKey {
    pub(crate) fn new(
        settings: u64,
        meter: HostMeter,
        tempo_map: Option<crate::ara::model::HostTempoMap>,
    ) -> Self {
        Self {
            settings,
            bpm_bits: meter.bpm.to_bits(),
            numerator: meter.numerator,
            denominator: meter.denominator,
            tempo_map,
        }
    }
}

/// Projection of the plugin's own scale onto the timeline.
#[derive(Clone, Debug)]
pub(crate) struct PluginMusicalProjection {
    pub project_scale_notes: Vec<u8>,
    pub tempo_map: Option<Vec<hifishifter_kernel::state::TempoPointData>>,
}

#[cfg(test)]
mod baseline_tests {
    use super::*;

    /// A baseline is a value: the array it describes is delivered with it, shared by `Arc`
    /// rather than copied. Pins type semantics only; end-to-end behaviour is covered by
    /// `editor/session` and `bound_tests`.
    #[test]
    fn a_view_carries_the_arrays_it_describes() {
        let params = Arc::new(std::collections::BTreeMap::from([(
            "root".to_owned(),
            hifishifter_kernel::state::TrackParamsState::default(),
        )]));
        let view = WorkspaceView {
            projection: "scope:abc".to_owned(),
            params: Arc::clone(&params),
            geometry_revision: 0,
        };
        let shared = Arc::new(view);
        assert!(
            Arc::ptr_eq(&params, &shared.params),
            "基线按 Arc 共享，不复制数组"
        );
        assert_eq!(shared.projection, "scope:abc");
        assert_eq!(shared.params.len(), 1);
    }
}

#[cfg(test)]
mod tests;

fn controllers() -> &'static Mutex<HashMap<usize, Weak<DocumentSession>>> {
    static DOCUMENTS: OnceLock<Mutex<HashMap<usize, Weak<DocumentSession>>>> = OnceLock::new();
    DOCUMENTS.get_or_init(Default::default)
}

/// Guard ticket of one render: taken at the render **entry**, re-checked at the end. Three
/// counters: parameter write / undo advances `edit`, host model settle `model`, geometry /
/// content invalidation `epoch`. Instance-level questions are answered by each owner's
/// `assigned_regions()` and `assignment_revision` (see the per-owner re-check at the end of
/// `apply_workspace_edits_with_progress` and `record_prepared`). See the design notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RenderTicket {
    pub edit: u64,
    pub model: u64,
    pub epoch: u64,
    /// Render **input fingerprint** frozen with the ticket (direction / looped source /
    /// channel mode / time stretch / head-tail content fades); see the design notes.
    pub input: u64,
}

/// Exit criterion of a render job: whether the **finished** product may still be published
/// (ticket semantics, not `model_settled`; see the design notes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExitVerdict {
    Keep,
    /// Superseded by a newer round (or the document closed): re-layout silently, no error.
    Superseded,
    /// The model really changed during the job: report code 17 with the three before/after
    /// values.
    ModelConflict,
}

/// The single implementation of the exit criterion (pure: all inputs come from the call site).
pub(crate) fn exit_verdict(
    alive: bool,
    current: bool,
    before: RenderTicket,
    after: RenderTicket,
) -> ExitVerdict {
    if !alive || !current {
        return ExitVerdict::Superseded;
    }
    if before == after {
        return ExitVerdict::Keep;
    }
    // Only a real input change is a "conflict": model advanced with the input fingerprint
    // unchanged is unrelated host bookkeeping; re-layout silently.
    if before.model != after.model && before.input != after.input {
        return ExitVerdict::ModelConflict;
    }
    ExitVerdict::Superseded
}

impl DocumentSession {
    pub(crate) fn try_transaction(&self) -> Option<sync::RankedGuard<'_, ()>> {
        sync::try_lock_or_recover_ranked(&self.transaction, sync::LockRank::Transaction)
    }

    /// Transaction for host-query paths: **never waits on the host thread**; other threads wait
    /// as usual (write-back paths depend on synchronously fetching the new geometry).
    ///
    /// Keyed on "is this the host thread" (a fact), not on a per-call-site declaration; see
    /// the design notes.
    pub(crate) fn host_query_transaction(&self) -> Option<sync::RankedGuard<'_, ()>> {
        if crate::host::on_host_thread() {
            return self.try_transaction();
        }
        Some(
            self.transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction),
        )
    }

    pub(crate) fn publish_source_read_result(
        &self,
        id: String,
        result: Result<super::source::SourcePcm, String>,
        cancelled: &AtomicBool,
    ) {
        {
            let _transaction = self
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            if !self.is_alive() || cancelled.load(Ordering::Acquire) {
                return;
            }
            match result {
                Ok(pcm) => {
                    let pcm = Arc::new(pcm);
                    // Do not republish the same content generation: every re-grant of sample
                    // access re-reads the source, and advancing `editor_audio_revision` for an
                    // identical re-read would queue a pointless re-render. Keep the current PCM
                    // and only fix the reading state.
                    let superseded = match self.edit_sources.lock_or_recover().get(&id) {
                        Some(existing) if Self::same_pcm_generation(existing, &pcm) => {
                            log::debug!(
                                "[ara] source {id} re-read the same content generation {}; keeping the published PCM",
                                pcm.version
                            );
                            true
                        }
                        _ => false,
                    };
                    if !superseded {
                        self.edit_sources
                            .lock_or_recover()
                            .insert(id.clone(), pcm.clone());
                        self.sources.lock_or_recover().insert(id.clone(), pcm);
                        self.editor_audio_revision.fetch_add(1, Ordering::AcqRel);
                    }
                    self.source_states
                        .lock_or_recover()
                        .insert(id.clone(), SourceState::Published);
                    self.source_failures.lock_or_recover().remove(&id);
                    // A same-generation re-read must still advance the presentation revision:
                    // the UI needs it (source back from Revoked to Published turns the
                    // placeholder into a waveform).
                    self.note_presentation_changed();
                }
                Err(error) => {
                    self.source_states
                        .lock_or_recover()
                        .insert(id.clone(), SourceState::Failed);
                    self.source_failures.lock_or_recover().insert(id, error);
                    // The real cause must reach the UI too (`source_read_failed`).
                    self.note_presentation_changed();
                }
            }
        }
        if cancelled.load(Ordering::Acquire) || !self.is_alive() {
            return;
        }
        let usable = self.edit_sources.lock_or_recover().len();
        let (published, failed) = {
            let states = self.source_states.lock_or_recover();
            (
                states
                    .values()
                    .filter(|state| **state == SourceState::Published)
                    .count(),
                states
                    .values()
                    .filter(|state| **state == SourceState::Failed)
                    .count(),
            )
        };
        if let Some(mut readiness) = self.readiness() {
            readiness.sources_published = published;
            readiness.sources_failed = failed;
            readiness.verdict = InputVerdict::decide(readiness.sources, published, failed, usable);
            self.note_readiness(readiness);
        }
        if let Some(editor) = self.existing_editor_session() {
            editor.wake_for_source();
        }
        if self.model_settled.load(Ordering::Acquire) {
            self.notify_render_input_changed(RenderDirtyReason::SourcePublished);
        }
    }

    pub(crate) fn publish_source_pcm(&self, id: String, pcm: Arc<super::source::SourcePcm>) {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        // Same content generation is not republished (see `publish_source_read_result`).
        if let Some(existing) = self.edit_sources.lock_or_recover().get(&id) {
            if Self::same_pcm_generation(existing, &pcm) {
                // Content unchanged, but "PCM exists now" is a fact the UI needs.
                self.note_presentation_changed();
                return;
            }
        }
        self.edit_sources
            .lock_or_recover()
            .insert(id.clone(), pcm.clone());
        self.sources.lock_or_recover().insert(id, pcm);
        self.editor_audio_revision.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether two source PCMs are the same content generation (idempotent re-read).
    ///
    /// Judged by the content stamp shared with `render::source::source_content_stamp`, not by
    /// version alone (see the design notes).
    fn same_pcm_generation(
        existing: &super::source::SourcePcm,
        incoming: &super::source::SourcePcm,
    ) -> bool {
        super::source::source_content_stamp(existing)
            == super::source::source_content_stamp(incoming)
            && existing.sample_rate == incoming.sample_rate
            && existing.planes.len() == incoming.planes.len()
            && existing
                .planes
                .iter()
                .zip(&incoming.planes)
                .all(|(a, b)| a.len() == b.len())
    }

    /// Host inventory -> assembler **input B** (one row per item), derived from `ui_tracks` on
    /// every call; no second cache to fall out of sync.
    pub(crate) fn collect_item_rows(&self) -> Vec<hifishifter_kernel::editor::assembly::ItemRow> {
        let tracks = self.ui_tracks_snapshot();
        tracks
            .values()
            .flat_map(|track| {
                track
                    .items
                    .iter()
                    .map(|item| crate::host::geometry::item_row_from_host(item, &track.id))
            })
            .collect()
    }

    /// Note that an assembly input changed (see [Self::assembly_dirty]); only sets the flag,
    /// [Self::flush_pending_assembly] re-assembles at a safe point.
    pub(crate) fn note_assembly_input_changed(&self) {
        self.assembly_dirty.store(true, Ordering::Release);
    }

    /// Note that the editor's visible content changed (see [Self::presentation_revision]);
    /// assembly publishes call it too, see the design notes.
    pub(crate) fn note_presentation_changed(&self) {
        self.presentation_revision.fetch_add(1, Ordering::AcqRel);
    }

    /// Run the pending assembly at a safe point (call without holding any related lock).
    /// Uses `try_transaction`, never blocks, and keeps the flag when it cannot run ("not
    /// assembled this round" is not "no need"); see the design notes.
    pub(crate) fn flush_pending_assembly(&self) {
        if !self.assembly_dirty.load(Ordering::Acquire) {
            return;
        }
        let Some(_transaction) = self.try_transaction() else {
            return;
        };
        if !self.is_alive() {
            return;
        }
        let before = self.clip_ids.lock_or_recover().clone();
        match self.rebuild_timeline_locked() {
            Ok(AssemblyOutcome::Published) => {}
            // Deferral is neither failure nor done: the flag must stay ("input not consumed").
            Ok(AssemblyOutcome::Deferred) => return,
            Err(error) => {
                log::warn!("[ara] deferred timeline assembly failed: {error}");
                return;
            }
        }
        // A changed clip set counts as a model change (readers re-read on `revision`). Bump it
        // directly instead of `clear_renderers`: we hold `transaction` and that entry takes the
        // same non-reentrant lock; published snapshots stay audible and `prepare_job` recomputes.
        if *self.clip_ids.lock_or_recover() != before {
            self.revision.fetch_add(1, Ordering::AcqRel);
        }
        // Advance unconditionally: media identity can change with an unchanged clip set
        // (placeholder -> has source; the id stays `ara-item-{guid}`).
        self.note_presentation_changed();
    }

    /// The **only** timeline rebuild entry: the clip set is produced here only.
    ///
    /// Lock order: the caller must already hold `transaction`; this takes the two input tables
    /// (host-facts level), releases them at once, then takes `timeline` / `clip_ids`
    /// (`transaction -> edits -> timeline -> host facts` direction). Rationale: design notes.
    pub(crate) fn rebuild_timeline_locked(&self) -> Result<AssemblyOutcome, String> {
        use hifishifter_kernel::editor::assembly::{
            assemble, attach, inherit_media, inherit_presentation,
        };
        // Model never delivered: leave the published timeline alone (see `ara_model_seen`).
        if !self
            .ara_model_seen
            .load(std::sync::atomic::Ordering::Acquire)
            && self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .as_ref()
                .is_some_and(|timeline| !timeline.clips.is_empty())
        {
            // Nothing done this round: clear the flag; the settle path re-assembles later.
            self.assembly_dirty.store(false, Ordering::Release);
            return Ok(AssemblyOutcome::Published);
        }
        // Take the generations BEFORE reading the tables: the recorded pair can then only be
        // older than what was read (one extra deferral); the reverse order would mark a newer
        // generation as consumed and it would never be assembled.
        let inputs = (
            self.ui_tracks_stamp.load(Ordering::Acquire),
            self.region_rows_stamp.load(Ordering::Acquire),
        );
        let rows = self.region_rows.lock_or_recover().clone();
        let tracks = self.region_tracks.lock_or_recover().clone();
        let mut items = self.collect_item_rows();
        // Attach once before assembling to fill in the media duration (needed by the reverse
        // mirror axis and the loop period): from the host `GetMediaSourceLength` or ARA
        // `AudioSource.durationSeconds`. `attach` is pure.
        let attached = attach(&items, &rows);
        for (index, item) in items.iter_mut().enumerate() {
            let media = attached
                .iter()
                .enumerate()
                .find(|(_, owner)| **owner == Some(index))
                .and_then(|(row_index, _)| rows.get(row_index))
                .map(|row| row.source_duration_sec)
                .filter(|duration| duration.is_finite() && *duration > 0.0);
            let Some(media) = media else {
                continue;
            };
            for take in &mut item.takes {
                if take.geometry.media_duration_sec.is_none() {
                    take.geometry.media_duration_sec = Some(media);
                }
            }
        }
        let mut assembly = assemble(&items, &rows);
        // A source must not be downgraded to "no source" by a race: the two inputs are not
        // facts of the same moment, so borrow the previous round's published media identity
        // (geometry still from the item; see `assembly::inherit_media`).
        let live_sources: std::collections::BTreeSet<String> = rows
            .iter()
            .map(|row| row.source_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        let previous_clips = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .as_ref()
            .map(|timeline| timeline.clips.clone())
            .unwrap_or_default();
        let inherited = inherit_media(&mut assembly.clips, &previous_clips, &live_sources);
        // Fades and snap offsets are inherited here too (see `assembly::inherit_presentation`):
        // `ItemRow` carries no such fields, so publishing a clip must carry them along.
        let presented = inherit_presentation(&mut assembly.clips, &previous_clips);
        // `unbound` is not a conclusion but "the two inputs are not aligned yet": defer when
        // the inputs moved since the last attempt, bounded by [`ASSEMBLY_RETRY_BUDGET`].
        {
            let now = std::time::Instant::now();
            let consumed = *self.assembly_consumed.lock_or_recover();
            let mut since = self.assembly_deferred_since.lock_or_recover();
            let defer =
                should_defer_assembly(assembly.unbound.len(), consumed, inputs, *since, now);
            if defer {
                if since.is_none() {
                    *since = Some(now);
                }
                drop(since);
                // The moved round counts as consumed, else the budget burns on the same pair.
                *self.assembly_consumed.lock_or_recover() = Some(inputs);
                self.log_item_map(&assembly, &rows, inputs, true);
                return Ok(AssemblyOutcome::Deferred);
            }
        }
        // region key -> clip id, derived from `spans`. The ONLY place that writes `clip_ids`.
        let mut ids = std::collections::HashMap::new();
        for (clip_id, row_indices) in &assembly.spans {
            for index in row_indices {
                if let Some(row) = rows.get(*index) {
                    if row.key != 0 {
                        ids.insert(row.key, clip_id.clone());
                    }
                }
            }
        }
        let mut timeline = assembly.timeline(&tracks, hifishifter_ara::mapping::default_bpm());
        self.log_item_map(&assembly, &rows, inputs, false);
        // Published for real: the deferral window ends (the next race starts a new timer).
        *self.assembly_consumed.lock_or_recover() = Some(inputs);
        *self.assembly_deferred_since.lock_or_recover() = None;
        if inherited > 0 {
            // Self-healing of a race (often > 0 while dragging an item): not a WARN.
            log::debug!("[ara] inherited the media identity of {inherited} clip(s) this round");
        }
        if presented > 0 {
            // Same level: normal while dragging, not a fault.
            log::debug!(
                "[ara] carried the published fades of {presented} clip(s) across this rebuild"
            );
        }
        // This round consumed the **current** two inputs (including one that arrived midway).
        self.assembly_dirty.store(false, Ordering::Release);
        *self.clip_ids.lock_or_recover() = ids;
        *self.assembly_spans.lock_or_recover() = assembly.spans.clone();
        *self.assembly_unbound.lock_or_recover() = assembly.unbound.clone();
        // Track-level settings (compose switch, analysis algo, volume, mute, solo, private-group
        // parent) are the user's and are inherited from the PREVIOUS timeline; only brand-new
        // tracks get plugin defaults. Do NOT read `edits` here: that is a reversed
        // `transaction -> edits` edge and deadlocks (ABBA) with snapshots (`edits -> transaction`).
        {
            let mut slot = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let previous = slot.clone();
            for track in &mut timeline.tracks {
                let Some(old) = previous
                    .as_ref()
                    .and_then(|previous| previous.tracks.iter().find(|old| old.id == track.id))
                else {
                    // Only new tracks are seeded with plugin defaults.
                    track.compose_enabled = true;
                    track.pitch_analysis_algo =
                        hifishifter_kernel::state::PitchAnalysisAlgo::NsfHifiganOnnx;
                    continue;
                };
                track.compose_enabled = old.compose_enabled;
                track.pitch_analysis_algo = old.pitch_analysis_algo.clone();
                track.volume = old.volume;
                track.muted = old.muted;
                track.solo = old.solo;
                track.parent_id = old.parent_id.clone();
            }
            // Writer: projection changed => invalidate the pitch caches (I7). Assembly publish is
            // the single exit for clip set / geometry / source identity / direction / loop, so the
            // read path (`get_param_frames`) needs no comparison key. Unchanged keys touch nothing.
            if let Some(published) = slot.as_mut() {
                published.invalidate_pitch_caches_for_projection_change();
            }
            *slot = Some(timeline);
        }
        Ok(AssemblyOutcome::Published)
    }

    /// `[ara] item map`: the **real** reading, computed from the assembler's `spans` (how many
    /// regions each item consumed; `unbound` is real too).
    fn log_item_map(
        &self,
        assembly: &hifishifter_kernel::editor::assembly::Assembly,
        rows: &[hifishifter_kernel::editor::assembly::RegionRow],
        inputs: (u64, u64),
        deferred: bool,
    ) {
        let items = assembly.clips.len();
        let attached: usize = assembly.spans.values().map(Vec::len).sum();
        let multi = assembly
            .spans
            .values()
            .filter(|rows| rows.len() > 1)
            .count();
        let max = assembly.spans.values().map(Vec::len).max().unwrap_or(0);
        let loops = assembly
            .clips
            .iter()
            .filter(|clip| clip.loop_enabled())
            .count();
        // Consecutive unclaimed rounds (see `unbound_streaks`); a deferred round does not count.
        let unbound = self.track_unbound_streaks(assembly, rows, deferred);
        let max_streak = unbound
            .iter()
            .map(|(_, streak, _)| *streak)
            .max()
            .unwrap_or(0);
        // Dedup: dragging an item assembles two dozen rounds with identical content.
        let line = format!(
            "[ara] item map: items={items} regions={} attached={attached} unbound={} multi={multi} max_regions_per_item={max} loops={loops} unmatched_max_streak={max_streak}",
            rows.len(),
            assembly.unbound.len()
        );
        if self
            .last_item_map
            .lock_or_recover()
            .replace(line.clone())
            .as_deref()
            != Some(line.as_str())
        {
            log::info!("{line}");
        }
        // Emit the rate-limited warning only when **unclean** (a steady state carries no
        // information); the two generations show which input is stale.
        if !assembly.unbound.is_empty() || multi > 0 {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.item-map",
                format_args!(
                    "[ara] item map: items={items} regions={} unbound={} multi={multi} items_stamp={} regions_stamp={} deferred={deferred} unmatched_max_streak={max_streak}",
                    rows.len(),
                    assembly.unbound.len(),
                    inputs.0,
                    inputs.1,
                ),
            );
        }
        // Loop clips get their own line (an unknown period makes the kernel stop looping, which
        // looks like "no host audio"); deduplicated on the id + period key.
        for clip in assembly.clips.iter().filter(|clip| clip.loop_enabled()) {
            hifishifter_kernel::log_limiter::emit_on_change(
                log::Level::Debug,
                "ara.loop-clip",
                (
                    clip.id.clone(),
                    clip.loop_period_sec.map(f64::to_bits),
                    clip.takes
                        .first()
                        .and_then(|take| take.duration_sec)
                        .map(f64::to_bits),
                ),
                || {
                    format!(
                        "[ara] loop clip {}: length={:.6} period={:?} media={:?} section={}",
                        clip.id,
                        clip.length_sec,
                        clip.loop_period_sec,
                        clip.takes.first().and_then(|take| take.duration_sec),
                        clip.loop_period_sec.is_some(),
                    )
                },
            );
        }
        if !assembly.unknown_loop_period.is_empty() {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.loop-period-unknown",
                format_args!(
                    "[ara] {} loop clip(s) have no resolvable wrap period ({}); they will not loop — the host reported neither a source section nor a source length",
                    assembly.unknown_loop_period.len(),
                    assembly.unknown_loop_period.join(",")
                ),
            );
        }
        // Unattachable regions must be attributable (they are neither drawn nor rendered, only
        // read). A deferred round does not report per entry: the next round either attaches them
        // or the publish reports once (summary line above); per-entry reports would print every
        // 20 ms while dragging.
        for (index, streak, age_ms) in unbound {
            let Some(row) = rows.get(index) else {
                continue;
            };
            // Tiered: DEBUG for the intermediate state, WARN after consecutive rounds (see
            // `unbound_streaks`).
            if streak < UNBOUND_WARN_STREAK {
                log::debug!(
                    "[ara] playback region {} (start={:.6} duration={:.6} source={}) is not inside any host item this round (streak={streak} age_ms={age_ms}); it produces no clip",
                    row.key,
                    row.start_sec,
                    row.duration_sec,
                    row.source_id
                );
                continue;
            }
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.region.unbound",
                format_args!(
                    "[ara] playback region {} (start={:.6} duration={:.6} source={}) is still not inside any host item after {streak} rounds (first seen {age_ms} ms ago); it produces no clip",
                    row.key, row.start_sec, row.duration_sec, row.source_id
                ),
            );
        }
    }

    /// Update the consecutive-round count of each unclaimed region; returns `(region row index,
    /// rounds, elapsed ms)`. Counting is separate from logging so it can be asserted without a
    /// log backend (like `binding_report_is_new`).
    fn track_unbound_streaks(
        &self,
        assembly: &hifishifter_kernel::editor::assembly::Assembly,
        rows: &[hifishifter_kernel::editor::assembly::RegionRow],
        deferred: bool,
    ) -> Vec<(usize, u32, u128)> {
        // A deferred round decided nothing (the inventory is still changing): no count, no reset.
        if deferred {
            return Vec::new();
        }
        let mut streaks = self.unbound_streaks.lock_or_recover();
        let mut live = std::collections::HashSet::new();
        let mut out = Vec::new();
        for index in &assembly.unbound {
            let Some(row) = rows.get(*index) else {
                continue;
            };
            let entry = streaks
                .entry(row.key)
                .or_insert_with(|| (0, std::time::Instant::now()));
            entry.0 = entry.0.saturating_add(1);
            live.insert(row.key);
            out.push((*index, entry.0, entry.1.elapsed().as_millis()));
        }
        // Reset claimed regions, else fail -> success -> fail inherits old rounds and WARNs.
        streaks.retain(|key, _| live.contains(key));
        out
    }

    /// region key -> clip id; when `clip_ids` has no entry, derive it with the mapping layer's
    /// formula (`ara-region-{key}`) instead of failing; see the design notes.
    ///
    /// `key == 0` is invalid (`region_owners` rejects it too): returns `None`.
    pub(crate) fn clip_id_for(&self, key: u64) -> Option<String> {
        if key == 0 {
            return None;
        }
        Some(
            self.clip_ids
                .lock_or_recover()
                .get(&key)
                .cloned()
                .unwrap_or_else(|| format!("ara-region-{key}")),
        )
    }
    /// Record the tempo map the host gave through ARA (`None` = not provided). Compare before
    /// writing: the host may repeat identical content on every `updateMusicalContextContent`,
    /// and an unconditional write would invalidate the projection cache forever.
    pub(crate) fn set_host_tempo_map(&self, map: Option<crate::ara::model::HostTempoMap>) {
        let mut slot = self.host_tempo_map.lock_or_recover();
        if *slot == map {
            return;
        }
        *slot = map;
        drop(slot);
        // The tempo map changed: the projection must rebuild (the cache key includes it).
        log::info!("[ara] host tempo map updated");
    }

    /// Encode the ARA archive payload (document-level, covering the whole document's edits,
    /// unlike the per-renderer VST3 component state). Reconciles first so only tracks/clips
    /// present in the model graph are archived.
    pub(crate) fn encode_archive(&self) -> Result<Vec<u8>, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        // I3: while a payload is still **unmerged**, hand that very payload back to the host.
        // The in-memory `edits` are not the user's data yet; re-encoding them would overwrite
        // `archive_cache` and persist default parameters on disk. The criterion is "is there an
        // unmerged payload", not "did the merge succeed".
        if self.has_unmerged_restore() {
            let cached = self.archive_cache.lock_or_recover().clone();
            let pending = self
                .renderer_owners()
                .iter()
                .find_map(|owner| owner.pending_restore_bytes());
            if let Some(bytes) = cached.or(pending) {
                self.note_archive_unmerged(bytes.len());
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.archive.unmerged-returned",
                    format_args!(
                        "[ara] archive store returns the unmerged payload ({} byte(s)); the saved \
                         parameters are preserved instead of being replaced by the in-memory state",
                        bytes.len()
                    ),
                );
                return Ok(bytes);
            }
        }
        // No hard failure: an error makes some hosts skip this project state. A graph that is
        // not ready is "not merged yet", not "nothing to store"; the last good snapshot beats
        // losing the whole block.
        if !self.model_settled.load(Ordering::Acquire) {
            if let Some(cached) = self.archive_cache.lock_or_recover().clone() {
                log::warn!(
                    "[ara] archive store uses the last good snapshot ({} byte(s)); the host \
                     graph is not ready",
                    cached.len()
                );
                return Ok(cached);
            }
            let edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            return match edits.encode() {
                Ok(bytes) => Ok(bytes),
                Err(error) => {
                    // Fall back to the last good snapshot, not an empty block: an empty block
                    // parses as valid all-default edits and nothing would report an error.
                    log::error!("[ara] archive store degraded to the last good snapshot: {error}");
                    Ok(self
                        .archive_cache
                        .lock_or_recover()
                        .clone()
                        .unwrap_or_default())
                }
            };
        }
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        if let Err(error) = edits.reconcile(&self.track_bindings.lock_or_recover()) {
            // A temporary identity mismatch must not fail the archive; keep the untrimmed state.
            log::warn!("[ara] archive store reconcile failed: {error}");
        }
        match edits.encode() {
            Ok(bytes) => {
                *self.archive_cache.lock_or_recover() = Some(bytes.clone());
                self.note_archive_stored(bytes.len());
                Ok(bytes)
            }
            Err(error) => {
                // Same as above: never hand back an empty block when a good payload exists.
                log::error!("[ara] archive store degraded to the last good snapshot: {error}");
                Ok(self
                    .archive_cache
                    .lock_or_recover()
                    .clone()
                    .unwrap_or_default())
            }
        }
    }

    /// Receive an ARA archive payload and stage it until the model graph is ready (the graph
    /// is usually not rebuilt yet; `prepare_renderers` hands it to the owner merge path).
    pub(crate) fn restore_archive(&self, bytes: &[u8]) -> Result<(), String> {
        // A whole-document restore has no `audioModificationArchiveIDs -> CurrentIDs` table (only
        // filtered restores do, `ARARestoreObjectsFilter`, `ARAInterface.h:2322-2333`), so pass an
        // empty map through the same remapping path to keep the two paths from drifting.
        self.restore_archive_with_remap(bytes, &[])
    }

    /// Receive a payload, remap authority keys `archive -> current` and stage it (shared by both
    /// restore paths).
    fn restore_archive_with_remap(
        &self,
        bytes: &[u8],
        remap: &[(String, String)],
    ) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        // I3-2: store before decoding. If decoding fails the `Ok(())` below tells the host the
        // restore worked while memory is empty; a later host save would re-encode empty edits.
        // Keeping the raw bytes gives `encode_archive` something to hand back.
        *self.archive_cache.lock_or_recover() = Some(bytes.to_vec());
        self.note_archive_restored(bytes.len());
        let mut restored = crate::state_channel::EditState::default();
        // A decode failure is only logged: the host treats a failure of
        // `beginRestoringDocumentFromArchive` as a whole-document failure (regions stop being
        // delivered). Losing one edit set is a local loss.
        if let Err(error) = restored.restore(bytes) {
            log::error!(
                "[ara] archive restore ignored: {error}; the host document restore continues \
                 without these edits"
            );
            return Ok(());
        }
        // persistentIDs are unique only within a document, so cross-document import needs
        // archive -> current ID remapping. Curves are not remapped per modification (the
        // authority key is (root, param, project seconds)); track identity is handled by
        // `reconcile` through the bindings.
        let _ = &remap;
        // G5: record whether it arrived inside an edit session (see `in_edit_session`).
        restored.arrived_in_edit_session = self.in_edit_session();
        restored.from_archive = true;
        // Do not re-encode `restored` back into the cache: the raw host bytes saved above must
        // be handed back byte for byte (re-encoding advances the revision and would persist
        // our misreading instead of the user's data).
        *self.pending_archive_restore.lock_or_recover() = Some(restored);
        // Trigger 1, archive arrival: `prepare_renderers` is no longer the only merge entry
        // (it never comes again once the host stops settling); when the graph is already ready
        // (undo, screen switch) the payload merges at once.
        if let Err(error) = self.merge_archive_restore() {
            log::warn!("[ara] archive merge on arrival failed: {error}");
        }
        Ok(())
    }
    /// The document lazily owns the single edit actor; the actor holds only a weak reference to
    /// the document and components keep no second history.
    pub fn editor_session(
        self: &Arc<Self>,
    ) -> Result<Arc<crate::editor::session::EditorSession>, String> {
        // UI command routing must not take the PCM/geometry transaction (every command would
        // wait behind a large snapshot or analysis). The session stores a Weak document and
        // handles a concurrent close itself, so the atomic liveness check is enough.
        if !self.is_alive() {
            return Err(crate::editor::errors::DOCUMENT_CLOSED.error());
        }
        // The document may close during init: later commands return `DOCUMENT_CLOSED`.
        let first = self.editor.get().is_none();
        let session = self
            .editor
            .get_or_init(|| crate::editor::session::EditorSession::new(self))
            .clone();
        if first {
            // A new live target exists: refresh the Hub discovery lease now
            // instead of waiting for the 15 s heartbeat.
            crate::mcp::hub::notify_targets_changed();
        }
        session
    }
    pub(crate) fn editor_initialized(&self) -> bool {
        self.editor
            .get()
            .is_some_and(|result| result.as_ref().is_ok())
    }

    pub(crate) fn editor_clip_count(&self) -> u64 {
        self.editor
            .get()
            .and_then(|result| result.as_ref().ok())
            .map_or(0, |session| session.clip_count())
    }

    pub(crate) fn existing_editor_session(
        &self,
    ) -> Option<Arc<crate::editor::session::EditorSession>> {
        self.editor
            .get()
            .and_then(|result| result.as_ref().ok())
            .cloned()
    }

    /// Budgeted editor flush for the host save thread (cannot wait 10 s).
    pub(crate) fn flush_editor_with_budget(
        &self,
        budget: std::time::Duration,
    ) -> Result<(), String> {
        if let Some(Ok(editor)) = self.editor.get() {
            editor.flush_with_budget(budget)?;
        }
        Ok(())
    }
    /// Component revoke closes only the stale entry's views: no actor created, other entries of
    /// the document keep running.
    pub(crate) fn revoke_editor_views(&self) {
        if let Some(Ok(editor)) = self.editor.get() {
            editor.revoke_closed_views();
        }
    }
    /// edit/model/scope are counted separately; an assignment change must not be misjudged as
    /// unchanged because the model is the same.
    pub(crate) fn editor_versions(&self) -> Result<(u64, u64, u64), String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        if !self.is_alive() {
            return Err(crate::editor::errors::DOCUMENT_CLOSED.error());
        }
        Ok((
            self.edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .revision,
            self.revision.load(Ordering::Acquire),
            self.scope_revision.load(Ordering::Acquire),
        ))
    }
    fn workspace_projection_locked(
        &self,
        edits: &crate::state_channel::EditState,
    ) -> Result<String, String> {
        let mut timeline = self.workspace_timeline_locked()?;
        edits.apply(&mut timeline);
        // The fingerprint must reflect the display after authority composition, else
        // `workspace_view` / `accept_workspace_edits` judge a conflict on an old watermark.
        if !edits.authority.is_pristine() {
            let roots = timeline
                .tracks
                .iter()
                .filter(|track| track.parent_id.is_none())
                .map(|track| track.id.clone())
                .collect::<Vec<_>>();
            for root in roots {
                let view = self.compose_param_view_with(&timeline, edits, &root);
                timeline.params_by_root_track.insert(root, view.params);
            }
        }
        // The scale and scale change points are in the fingerprint: `ensure_loaded` returns early
        // on "version unchanged + same fingerprint" (`editor/session.rs:819-843`), and these are
        // plugin-owned states that affect rendering but are not in the version. Hashing them
        // whole is safe: scale point ids are deterministic (`plugin_musical_projection`) and
        // host readings carry a 1e-6 threshold.
        let mut audio_params = timeline.params_by_root_track;
        for params in audio_params.values_mut() {
            params.param_block_edits = Default::default();
            params.param_block_view = None;
        }
        audio_params.retain(|_, params| {
            !params.is_empty_project_data()
                || !params.pitch_orig.is_empty()
                || !params.dyn_orig.is_empty()
                || !params.tension_orig.is_empty()
        });
        let bytes = serde_json::to_vec(&(
            audio_params,
            timeline.tracks,
            &edits.fades,
            &edits.groups,
            // Syllable boundaries have a separate metadata event and must not invalidate audio
            // projections or in-flight curve baselines.
            &timeline.project_scale_notes,
            &timeline.tempo_map,
            // Render facts too: direction / looped source / channel mode are seeded into the
            // clips (not hashed above) by `project_host_take_facts_locked`; same reason as scale.
            &*self.render_facts.lock_or_recover(),
        ))
        .map_err(|e| e.to_string())?;
        Ok(format!(
            "{}:{}",
            self.scope_revision.load(Ordering::Acquire),
            blake3::hash(&bytes).to_hex()
        ))
    }
    pub(crate) fn in_edit_session(&self) -> bool {
        self.in_edit_session.load(Ordering::Acquire)
    }

    /// G5: whether a payload arriving now **should overwrite** the online state. Answers only
    /// the two contexts we know ourselves: an ARA restore session (an edit session by SDK
    /// definition, `ARAInterface.h:2938-2943`) and a host-native undo group. Evidence from the
    /// host side is judged per payload in `ExtensionOwner::restore_state` and written into
    /// `EditState::arrived_in_host_replay`. Other payloads only fill gaps: they may be **older**
    /// than the online state, and overwriting would roll back.
    pub(crate) fn authoritative_restore(&self) -> bool {
        self.in_edit_session.load(Ordering::Acquire)
            || self.host_undo.pending.load(Ordering::Acquire)
    }

    pub(crate) fn set_in_edit_session(&self, editing: bool) {
        self.in_edit_session.store(editing, Ordering::Release);
    }

    /// Register a host track this instance created itself. Idempotent; over the cap the oldest
    /// is dropped (see the design notes on `adopted_tracks`).
    pub(crate) fn adopt_track(&self, guid: &str) {
        const MAX_ADOPTED: usize = 64;
        if guid.is_empty() {
            return;
        }
        let mut adopted = self.adopted_tracks.lock_or_recover();
        if adopted.iter().any(|known| known == guid) {
            return;
        }
        adopted.push(guid.to_owned());
        if adopted.len() > MAX_ADOPTED {
            let excess = adopted.len() - MAX_ADOPTED;
            adopted.drain(..excess);
        }
    }

    /// Undo a registration (track not created / commit failed / explicitly deleted). Explicit
    /// because a failed commit left in the table would enumerate a half-built track.
    pub(crate) fn unadopt_track(&self, guid: &str) {
        if guid.is_empty() {
            return;
        }
        self.adopted_tracks
            .lock_or_recover()
            .retain(|known| known != guid);
    }

    /// Snapshot of the registry (for inventory enumeration; a copy so no lock is held while
    /// calling the host).
    pub(crate) fn adopted_track_ids(&self) -> Vec<String> {
        self.adopted_tracks.lock_or_recover().clone()
    }

    /// Register a pending import (called **after** the host returned the item GUID). Dedup by
    /// item. Blocking on the lock is fine: it is a **write** (a lost registration is never
    /// promoted) and the lock is a leaf (holders such as `take_resolved_imports` take no other
    /// lock, do no I/O and post nothing to the WebView).
    pub(crate) fn begin_pending_import(&self, pending: PendingImport) {
        let mut imports = self.pending_imports.lock_or_recover();
        if imports.iter().any(|entry| entry.item == pending.item) {
            return;
        }
        imports.push(pending);
    }

    /// Reconcile once; log each promotion and emit one `import_ready`. `claims` is a parameter
    /// (see [`ImportClaims`]): this function takes no `DocumentSession` table lock, so calling
    /// it under a lock cannot self-deadlock.
    pub(crate) fn publish_pending_imports(&self, claims: &ImportClaims) {
        let Some(resolved) = self.take_resolved_imports(claims) else {
            return;
        };
        if resolved.is_empty() {
            return;
        }
        for done in &resolved {
            // Pairs with `[import] pending`: the difference shows the host's pace.
            log::info!(
                "[import] ready item={} clip={} rounds={} after_ms={} source={}",
                done.item,
                done.clip_id,
                done.rounds,
                done.elapsed.as_millis(),
                done.source_path
            );
        }
        if let Some(editor) = self.existing_editor_session() {
            editor.announce_import_ready(&resolved);
        }
    }

    /// Reconcile once and return the promoted entries. Tests only; production uses
    /// `publish_pending_imports`.
    #[cfg(test)]
    pub(crate) fn resolve_pending_imports(&self, claims: &ImportClaims) -> Vec<ResolvedImport> {
        self.take_resolved_imports(claims).unwrap_or_default()
    }

    /// Reconciliation: takes **only the `pending_imports` lock** and does "read candidates ->
    /// decide -> strike out" under one hold (a reported-but-not-struck entry would emit
    /// `import_ready` again and the frontend would normalise twice). `None` = ledger busy, nothing
    /// done this round.
    fn take_resolved_imports(&self, claims: &ImportClaims) -> Option<Vec<ResolvedImport>> {
        // Opportunistic: if the ledger is busy (another writer, or a bug where we hold it
        // ourselves) skip this round and leave one attributable line instead of hanging the host.
        let Some(mut imports) = try_lock_or_recover(&self.pending_imports) else {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "import.reconcile.busy",
                format_args!(
                    "[import] reconcile skipped: the pending ledger is busy \
                     (retried on the next publish)"
                ),
            );
            return None;
        };
        if imports.is_empty() || !self.is_alive() {
            return Some(Vec::new());
        }
        let mut resolved = Vec::new();
        for entry in imports.iter_mut() {
            entry.rounds = entry.rounds.saturating_add(1);
            let Some(clip_id) = claims.clip_for_item(&entry.item) else {
                continue;
            };
            resolved.push(ResolvedImport {
                item: entry.item.clone(),
                source_path: entry.source_path.clone(),
                clip_id,
                landed_track: entry.landed_track.clone(),
                rounds: entry.rounds,
                elapsed: entry.requested_at.elapsed(),
            });
        }
        if !resolved.is_empty() {
            imports.retain(|entry| !resolved.iter().any(|done| done.item == entry.item));
        }
        Some(resolved)
    }

    /// **Arc snapshot** of the host inventory (`ui_tracks`): one lock + clone, safe to iterate
    /// for any length of time; see `region_items`.
    pub(crate) fn ui_tracks_snapshot(
        &self,
    ) -> Arc<std::collections::BTreeMap<String, crate::host::UiTrack>> {
        self.ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks)
            .clone()
    }

    pub(crate) fn region_items_snapshot(&self) -> Arc<HashMap<u64, String>> {
        self.region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems)
            .clone()
    }

    /// Reconciliation input (snapshots of three tables). Cannot fail to obtain any more
    /// (`Option` is a leftover of the old implementation).
    pub(crate) fn import_claims(&self) -> Option<ImportClaims> {
        let tracks = self.ui_tracks_snapshot();
        let present_items = tracks
            .values()
            .flat_map(|track| track.items.iter().map(|item| item.geometry.item_id.clone()))
            .collect();
        Some(ImportClaims {
            present_items,
            clip_ids: self.clip_ids.lock_or_recover().clone(),
            region_items: (*self.region_items_snapshot()).clone(),
        })
    }

    /// Is this path the source written by an import that has **not arrived yet**? It only
    /// recognises paths we wrote ourselves after the host built the item (evidence from the
    /// host). When the ledger is busy it answers "no": this is a security boundary, rejecting
    /// only costs one tick (the frontend retries on `source is not authorized`).
    pub(crate) fn pending_import_for_source(&self, path: &str) -> bool {
        try_lock_or_recover(&self.pending_imports).is_some_and(|imports| {
            imports
                .iter()
                .any(|entry| same_source_path(&entry.source_path, path))
        })
    }

    /// Take imports that waited too long without promotion (each reported once; receipts and
    /// placeholders untouched).
    pub(crate) fn take_stalled_imports(
        &self,
        after: std::time::Duration,
    ) -> Vec<(String, std::time::Duration)> {
        // No blocking: the caller is the 20 ms view timer on the host UI thread; skip this tick.
        let Some(mut imports) = try_lock_or_recover(&self.pending_imports) else {
            return Vec::new();
        };
        let mut stalled = Vec::new();
        for entry in imports.iter_mut() {
            if entry.stall_reported {
                continue;
            }
            let elapsed = entry.requested_at.elapsed();
            if elapsed < after {
                continue;
            }
            entry.stall_reported = true;
            stalled.push((entry.item.clone(), elapsed));
        }
        stalled
    }

    /// The scope revision is part of the projection fingerprint: after a region leaves, an old
    /// workspace must not be accepted even if edit/model did not move.
    pub(crate) fn workspace_projection(&self) -> Result<String, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        self.workspace_projection_locked(&self.edits.lock_or_recover_ranked(sync::LockRank::Edits))
    }

    /// A **self-consistent** workspace view: fingerprint and per-root params read in one
    /// transaction (reading them separately lets the host advance in between). Normal reads
    /// use [`Self::workspace_snapshot`].
    pub(crate) fn workspace_view(&self) -> Result<Arc<WorkspaceView>, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        let mut timeline = self.workspace_timeline_locked()?;
        // Lock order: `edits -> timeline -> baseline -> host facts`.
        edits.apply(&mut timeline);
        let geometry = self.ui_geometry_revision.load(Ordering::Acquire);
        self.compose_root_view_locked(&mut edits, &mut timeline)?;
        self.resynced_geometry.store(geometry, Ordering::Release);
        let projection = self.workspace_projection_locked(&edits)?;
        Ok(Arc::new(WorkspaceView {
            projection,
            params: Arc::new(timeline.params_by_root_track),
            geometry_revision: geometry,
        }))
    }
    /// The original GUI changing the material selection only swaps the visible source
    /// projection; parameter authority, history and render generation are untouched.
    pub(crate) fn selected_source_parameters(
        &self,
        selection: &hifishifter_kernel::state::TimelineState,
    ) -> Result<
        std::collections::BTreeMap<String, hifishifter_kernel::state::TrackParamsState>,
        String,
    > {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        if !self.is_alive() {
            return Err(crate::editor::errors::DOCUMENT_CLOSED.error());
        }
        let host = self.workspace_timeline_locked()?;
        Self::validate_workspace_geometry(&host, selection)?;
        let edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        let mut grouped = host;
        edits.apply(&mut grouped);
        grouped.selected_clip_id = selection.selected_clip_id.clone();
        self.project_private_group_view(&mut grouped, &edits)?;
        Ok(grouped.params_by_root_track)
    }
    /// **Compose** this round's per-root display arrays from atlas + baseline and install them
    /// into the timeline. Must run in the same transaction as the view read (the array is also
    /// part of the projection fingerprint); replaces whole roots, not frame by frame.
    pub(crate) fn compose_root_view_locked(
        &self,
        edits: &mut crate::state_channel::EditState,
        timeline: &mut hifishifter_kernel::state::TimelineState,
    ) -> Result<(), String> {
        self.materialize_views_locked(edits, timeline);
        Ok(())
    }

    /// Install the baseline layer into the timeline's derived fields (the only source of the
    /// display layer).
    pub(crate) fn install_baseline_locked(
        &self,
        timeline: &mut hifishifter_kernel::state::TimelineState,
    ) {
        let baseline = self.baseline.lock_or_recover();
        for (root, base) in baseline.iter() {
            if !base.is_ready() {
                continue;
            }
            let params = timeline
                .params_by_root_track
                .entry(root.clone())
                .or_default();
            params.frame_period_ms = base.frame_period_ms;
            params.pitch_orig = base.pitch_orig.clone();
            params.dyn_orig = base.dyn_orig.clone();
            params.tension_orig = base.tension_orig.clone();
            params.pitch_orig_key = base.pitch_key.clone();
            // The layout key must travel with the curve, else every root derives as `Stale`.
            params.pitch_layout_key = base.layout_key.clone();
            params.dyn_orig_key = base.dyn_key.clone();
        }
    }

    pub(crate) fn baseline_snapshot(
        &self,
    ) -> std::collections::BTreeMap<String, hifishifter_kernel::editor::param_authority::RootBaseline>
    {
        self.baseline.lock_or_recover().clone()
    }

    /// Publish a new baseline for one root (the **only** write entry of the analysis pipeline).
    /// No notification here (it may run on the ARA model thread and calling the host re-enters);
    /// callers notify outside the transaction (`EditorSession::complete_cached_analysis`).
    pub(crate) fn publish_baseline(
        &self,
        root: &str,
        baseline: hifishifter_kernel::editor::param_authority::RootBaseline,
    ) -> bool {
        let mut map = self.baseline.lock_or_recover();
        let changed = map.get(root).is_none_or(|old| {
            old.pitch_orig != baseline.pitch_orig
                || old.dyn_orig != baseline.dyn_orig
                || old.tension_orig != baseline.tension_orig
                || old.frame_period_ms != baseline.frame_period_ms
                || old.pitch_key != baseline.pitch_key
                || old.dyn_key != baseline.dyn_key
                // The layout key takes part: identical arrays under a new key still describe
                // an old layout and must be republished.
                || old.layout_key != baseline.layout_key
                || old.content_key != baseline.content_key
            // `extra_params` is excluded: it is track settings carried by the baseline, not part
            // of its identity.
        });
        if changed {
            let mut baseline = baseline;
            baseline.revision = map
                .get(root)
                .map(|old| old.revision.saturating_add(1))
                .unwrap_or(1);
            map.insert(root.to_owned(), baseline);
        }
        changed
    }

    /// Get the baseline for the **current layout**, re-assembling from the content cache and
    /// publishing when needed. Inputs are only `timeline` and the content cache; never read
    /// `edits` or the display array (that would bake user edits into raw values). Cheap
    /// (memcpy-level, no inference).
    pub(crate) fn baseline_for(
        &self,
        root: &str,
        timeline: &hifishifter_kernel::state::TimelineState,
    ) -> hifishifter_kernel::editor::param_authority::RootBaseline {
        use hifishifter_kernel::editor::param_authority::RootBaseline;
        use hifishifter_kernel::pitch_analysis::schedule::assemble_pitch_orig_from_cache;
        use hifishifter_kernel::pitch_analysis::{
            build_root_pitch_key, build_root_pitch_layout_key,
        };
        let layout = build_root_pitch_layout_key(timeline, root);
        let stored = self.baseline.lock_or_recover().get(root).cloned();
        if let Some(base) = &stored {
            if base.is_ready() && base.layout_key.as_deref() == Some(layout.as_str()) {
                return base.clone();
            }
            // Baseline exists but the layout changed: do not re-assemble document-side here
            // (the ARA `source_path` is a persistent id, not a file path, so the cache misses and
            // yields zeros every frame); wait for the analysis side to publish the new layout key.
            if base.is_ready() && base.layout_key.is_some() {
                let mut stale = base.clone();
                stale.analysis_pending = true;
                return stale;
            }
        }
        let mut rebuilt = RootBaseline {
            frame_period_ms: timeline.frame_period_ms(),
            layout_key: Some(layout),
            content_key: stored.as_ref().and_then(|base| base.content_key.clone()),
            ..Default::default()
        };
        // Assemble only from readable sources (`pitch_analysis::cache::source_path_is_readable`): a host
        // source handle yields a column of zeros, which must not be marked ready.
        let analysis_capable = timeline
            .clips
            .iter()
            .filter_map(|clip| clip.source_path().as_deref())
            .any(hifishifter_kernel::pitch_analysis::cache::source_path_is_readable);
        // All zeros is not ready (it would defeat the `is_empty` guard of `mixdown` and give
        // silence / pure breath); at least one non-zero sample is required.
        if let Some((pitch, _, _)) = analysis_capable
            .then(|| assemble_pitch_orig_from_cache(timeline, root))
            .flatten()
        {
            if pitch.iter().any(|value| *value > 0.0) {
                rebuilt.pitch_orig = pitch;
                rebuilt.content_key = Some(build_root_pitch_key(timeline, root));
                rebuilt.pitch_key = rebuilt.content_key.clone();
                rebuilt.ready = true;
            }
        }
        let (dyn_curve, _) =
            hifishifter_kernel::pitch_analysis::dyn_analysis::assemble_dyn_orig_from_cache(
                timeline,
                root,
                hifishifter_kernel::gain::GainScope::HostOwned,
            );
        if dyn_curve.iter().any(|value| *value > 0.0) {
            rebuilt.dyn_orig = dyn_curve;
            rebuilt.dyn_key = Some(build_root_pitch_key(timeline, root));
            rebuilt.ready = true;
        }
        if !rebuilt.ready {
            // Cache not built yet: keep the previous baseline (only a truly ready one) and mark
            // pending; an unready `stored` may hold placeholder arrays and must not be reused.
            if let Some(mut stale) = stored {
                stale.analysis_pending = true;
                return stale;
            }
            return rebuilt;
        }
        rebuilt.revision = 1;
        self.publish_baseline(root, rebuilt.clone());
        rebuilt
    }

    /// Whether this root's baseline identity in the document is exactly these three keys
    /// (the curve is a pure function of content key and layout key, see `pitch_ledger`).
    /// Needed by `refresh_analysis_baseline_for_root` on every parameter fetch; see the design
    /// notes.
    pub(crate) fn baseline_identity_matches(
        &self,
        root: &str,
        pitch_key: Option<&str>,
        layout_key: Option<&str>,
        dyn_key: Option<&str>,
    ) -> bool {
        self.baseline
            .lock_or_recover()
            .get(root)
            .is_some_and(|baseline| {
                baseline.pitch_key.as_deref() == pitch_key
                    && baseline.layout_key.as_deref() == layout_key
                    && baseline.dyn_key.as_deref() == dyn_key
            })
    }

    pub(crate) fn baseline_is_ready(&self, root: &str) -> bool {
        self.baseline
            .lock_or_recover()
            .get(root)
            .is_some_and(|baseline| baseline.is_ready())
    }

    pub(crate) fn inventory_is_complete(&self) -> bool {
        !self.inventory_incomplete.load(Ordering::Acquire)
    }

    /// Whether a clip with host identity that is absent from this round's inventory stays on
    /// the canvas. Seen before and now gone = deleted, remove at once; never seen = enumeration
    /// lag, keep; inventory incomplete = keep (a failed enumeration is no evidence of deletion).
    /// Authority is never touched, so undoing a delete brings the clip back with its curves.
    pub(crate) fn orphan_within_grace(&self, clip_id: &str, seen: bool, complete: bool) -> bool {
        const NEVER_SEEN: u32 = u32::MAX;
        let mut streaks = self.orphan_streak.lock_or_recover();
        if seen {
            streaks.insert(clip_id.to_owned(), 0);
            return true;
        }
        if !complete {
            return true;
        }
        match streaks.get(clip_id).copied() {
            Some(0) => false,
            Some(_) => true,
            None => {
                streaks.insert(clip_id.to_owned(), NEVER_SEEN);
                true
            }
        }
    }

    pub(crate) fn resync_parameter_view_locked(
        &self,
        edits: &mut crate::state_channel::EditState,
        timeline: &mut hifishifter_kernel::state::TimelineState,
    ) -> Result<(), String> {
        if edits.needs_rebind {
            return Ok(());
        }
        self.compose_root_view_locked(edits, timeline)
    }

    /// One short transaction freezes grants, parameters, PCM and the three versions; the
    /// analysis copy's file I/O runs later on the actor.
    pub(crate) fn workspace_snapshot(
        &self,
    ) -> Result<(WorkspaceSnapshot, u64, Arc<WorkspaceView>), String> {
        let _startup_span = crate::startup::Span::new("document.snapshot", self.id, 0);
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        // T-D7: a restore failure must not take the display down with it (a bad archive would
        // fail the whole snapshot and leave an empty timeline); the failure only changes readings.
        // Trigger 4, fallback heartbeat: the editor reads the workspace every 33-400 ms, and the
        // only cause of a failed merge ("host graph not grown yet") passes; this beat carries it
        // (internal 1 s backoff).
        if let Err(error) = self.merge_archive_restore_locked() {
            log::warn!("[ara] archive merge on snapshot failed: {error}");
        }
        for owner in self.renderer_owners() {
            if let Err(error) = owner.merge_pending_restore(self) {
                log::warn!("[ara] instance state unresolved: {error}");
            }
        }
        // Take `edits` before the timeline (lock order `transaction -> edits -> timeline -> host
        // facts`): `workspace_timeline_locked` takes host facts, so the reverse order would form
        // an ABBA with `accept_workspace_edits_with_groups` (`edits -> host facts`). It does not
        // touch `edits` itself, so this order is safe.
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        let mut timeline = self.workspace_timeline_locked()?;
        edits.reconcile(&self.track_bindings.lock_or_recover())?;
        // Do not re-project the view here: this is a **read** path and must not change the
        // fingerprint a pending edit depends on. The view is rebuilt at `remap_and_log` and
        // `refresh_ui_geometry`, the two write points where geometry really changes.
        edits.apply(&mut timeline);
        // Display is a pure function of `(authority, baseline, geometry)`; reads only materialise.
        self.materialize_views_locked(&mut edits, &mut timeline);
        // T-C2: do not pre-clear sources. Sources missing from `edit_sources` used to be cleared
        // here, so one host revoke turned every clip into a placeholder and `last_known` read the
        // just-emptied self. Materialisation now degrades per clip; identity stays on the
        // document side (`media_facts` / ARA mapping). See the design notes.
        let available = self.edit_sources.lock_or_recover();
        let ids = timeline
            .clips
            .iter()
            .flat_map(|clip| {
                std::iter::once(clip.source_path())
                    .chain(clip.takes.iter().map(|take| &take.source_path))
            })
            .filter_map(Option::as_ref)
            .collect::<std::collections::BTreeSet<_>>();
        // `filter_map` covers a grant table changing between the two steps: one PCM fewer, not a
        // failed snapshot.
        let sources = ids
            .into_iter()
            .filter_map(|id| available.get(id).map(|pcm| (id.clone(), pcm.clone())))
            .collect::<Vec<_>>();
        let projection = self.workspace_projection_locked(&edits)?;
        // Same sparse patch as the GUI path (see `workspace::FadeProjection`); this timeline uses
        // bare ids (no GUI namespace), so the prefix is empty.
        let fades = self.project_ui_fades_locked(&edits.fades);
        crate::editor::workspace::apply_fade_projection(&mut timeline, &fades, "");
        self.project_private_group_view(&mut timeline, &edits)?;
        // G1: this is the parameter view the editor will really see, returned with its
        // fingerprint; it is the only baseline for conflict rebasing (see
        // `accept_workspace_edits_with_groups`). A read path does not re-project; `param_roots`
        // is produced only in `workspace_view` of `refresh_ui_geometry`, so a read never locks
        // host facts.
        let view = Arc::new(WorkspaceView {
            projection,
            params: Arc::new(timeline.params_by_root_track.clone()),
            geometry_revision: self.ui_geometry_revision.load(Ordering::Acquire),
        });
        Ok((
            WorkspaceSnapshot {
                timeline,
                sources,
                revision: edits.revision,
                model_revision: self.revision.load(Ordering::Acquire),
                audio_revision: self.editor_audio_revision.load(Ordering::Acquire),
            },
            self.scope_revision.load(Ordering::Acquire),
            view,
        ))
    }
    /// The original analysis copy may add media metadata; otherwise clip, take and track
    /// structure must all match the host.
    fn validate_workspace_geometry(
        host: &hifishifter_kernel::state::TimelineState,
        client: &hifishifter_kernel::state::TimelineState,
    ) -> Result<(), String> {
        let normalize=|timeline:&hifishifter_kernel::state::TimelineState|->Result<serde_json::Value,String> {
            let mut timeline=timeline.clone();for clip in &mut timeline.clips {clip.normalize_takes();}
            let mut value=serde_json::to_value(timeline).map_err(|e|e.to_string())?;
            let metadata=["source_path_relative","duration_sec","duration_frames","source_sample_rate","source_channels",
                "source_file_fingerprint","source_file_mtime","source_file_size","waveform_preview","pitch_range"];
            if let Some(clips)=value["clips"].as_array_mut() {for clip in clips {
                for key in metadata {clip.as_object_mut().unwrap().remove(key);}
                if let Some(takes)=clip["takes"].as_array_mut() {for take in takes {for key in metadata {take.as_object_mut().unwrap().remove(key);}}}
            }}
            if let Some(tracks)=value["tracks"].as_array_mut() {for track in tracks {for key in ["volume","muted","solo","compose_enabled","pitch_analysis_algo"] {track.as_object_mut().unwrap().remove(key);}}}
            Ok(serde_json::json!({"tracks":value["tracks"],"clips":value["clips"],"project_sec":value["project_sec"]}))
        };
        if normalize(host)? != normalize(client)? {
            // A **conflict**, not a plain error: the prefix makes the frontend refresh and retry.
            return Err(format!(
                "{} workspace geometry is read-only",
                crate::editor::errors::CONFLICT_PREFIX
            ));
        }
        Ok(())
    }
    /// **Identity** check of a commit payload: only "is this the same set of clips / tracks /
    /// material". Position, length, source window, fades and gain are host-owned and may change
    /// while the user draws (11 spurious `Conflict: host geometry changed` in 15 minutes on real
    /// hardware); only differing identity is a real conflict.
    fn validate_workspace_identity(
        host: &hifishifter_kernel::state::TimelineState,
        client: &hifishifter_kernel::state::TimelineState,
    ) -> Result<(), String> {
        fn conflict(what: &str) -> Result<(), String> {
            Err(format!(
                "{} workspace {what} is read-only",
                crate::editor::errors::CONFLICT_PREFIX
            ))
        }
        let tracks = |timeline: &hifishifter_kernel::state::TimelineState| {
            timeline
                .tracks
                .iter()
                .map(|track| track.id.clone())
                .collect::<std::collections::BTreeSet<_>>()
        };
        if tracks(host) != tracks(client) {
            return conflict("track set");
        }
        let clips = |timeline: &hifishifter_kernel::state::TimelineState| {
            timeline
                .clips
                .iter()
                .map(|clip| clip.id.clone())
                .collect::<std::collections::BTreeSet<_>>()
        };
        if clips(host) != clips(client) {
            return conflict("clip set");
        }
        for clip in &client.clips {
            let Some(original) = host.clips.iter().find(|known| known.id == clip.id) else {
                return conflict("clip set");
            };
            let same_takes = original.takes.len() == clip.takes.len()
                && original
                    .takes
                    .iter()
                    .zip(clip.takes.iter())
                    .all(|(a, b)| a.source_path == b.source_path);
            if original.track_id != clip.track_id
                || original.active_take_id != clip.active_take_id
                || !same_takes
            {
                return conflict("clip identity");
            }
        }
        Ok(())
    }
    /// Validate scope / model / curves and accept the whole workspace in one transaction;
    /// unknown scope or geometry is never silently ignored. The whole-batch entry is kept for
    /// callers that do not group.
    #[cfg(test)]
    pub(crate) fn accept_workspace_edits(
        &self,
        base_edit: u64,
        base_model: u64,
        client: &hifishifter_kernel::state::TimelineState,
        baseline: &WorkspaceView,
    ) -> Result<(u64, u64, Arc<WorkspaceView>), String> {
        self.accept_workspace_edits_with_groups(base_edit, base_model, client, baseline, None)
    }
    /// Group-root settings and parameter deltas commit in one transaction, so an empty parent
    /// track's settings do not fall back to defaults when audio is prepared.
    pub(crate) fn accept_workspace_edits_with_groups(
        &self,
        // Not read: the edit-generation check it was meant for was never implemented; stale
        // write-backs are stopped by `base_model` and `previous` (fingerprint of the projection the
        // editor read). Kept so the six call sites stay untouched, and underscored so it does not
        // look like an active guard.
        _base_edit: u64,
        base_model: u64,
        client: &hifishifter_kernel::state::TimelineState,
        baseline: &WorkspaceView,
        groups: Option<crate::editor::private_groups::TrackGroups>,
    ) -> Result<(u64, u64, Arc<WorkspaceView>), String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let model = self.revision.load(Ordering::Acquire);
        if model != base_model {
            return Err(format!(
                "{} {}",
                crate::editor::errors::CONFLICT_PREFIX,
                crate::editor::errors::MODEL_CHANGED
            ));
        }
        // Do not reject on geometry generation: the diff domain is the geometry the editor saw
        // (`client`); a host move/stretch of an item meanwhile is the projection's job and is
        // recomputed by the next `compose_root_views`. A rebasable concurrent geometry change is
        // not a conflict.
        let host = self.workspace_timeline_locked()?;
        // Use the poison-**checked** lock: this is a read-modify-write path that affects the
        // host, and a half-written `edits` left by an earlier panic would be derived from and
        // written back (reaching the host project via VST3 `getState`). Better drop this edit and
        // leave a trace.
        let (mut edits, poisoned) = self
            .edits
            .lock_or_recover_checked_ranked(sync::LockRank::Edits);
        if poisoned {
            log::error!(
                "[ara] workspace edit refused: the edit authority was left half-written by an earlier panic; this edit is dropped instead of being derived from it"
            );
            return Err(
                "Conflict: edit authority is in an unknown state after a panic; the edit was not applied"
                    .into(),
            );
        }
        // G1: the commit gate rebases instead of rejecting. The baseline must be the one the
        // editor read, not the current projection (see the design notes).
        let current_projection = self.workspace_projection_locked(&edits)?;
        // G1: "rebase or not" is one comparison; the baseline itself is always the view the
        // editor read, delivered with it (no lookup that can miss). Only the log reading remains.
        let rebased = current_projection != baseline.projection;
        // The geometry generation is only a reading (a change is no conflict) but belongs in the
        // log when chasing misplaced parameter lines.
        let geometry_moved =
            baseline.geometry_revision != self.ui_geometry_revision.load(Ordering::Acquire);
        // Validate identity only: position / length / source window / fades are host-owned;
        // the payload must not add or remove clips or tracks, nor swap a clip's material.
        Self::validate_workspace_identity(&host, client)?;
        let mut candidate = edits.merge(&host, client, edits.revision)?;
        candidate.reconcile(&self.track_bindings.lock_or_recover())?;
        // U-4: the baseline may only be the one the editor really read (see the design notes).
        // Curves come only from explicit writes: `set_param_frames` is the sole write entry (with
        // a `present` bitmap); only non-curve fields (track settings, groups) are merged here.
        // Never diff the client's whole display array again: it would bake geometry differences
        // and unedited originals into edits.
        if rebased {
            log::info!(
                "[ara] workspace rebase: baseline={} current={} roots={} geometry_moved={geometry_moved}",
                &baseline.projection[..baseline.projection.len().min(8)],
                &current_projection[..current_projection.len().min(8)],
                baseline.params.len()
            );
        }
        // Sole writer of the display layer: recomposed from authority + baseline + current
        // geometry. The client array is not an input; differences are committed explicitly by
        // `set_param_frames`.
        {
            let mut composed = std::collections::BTreeMap::new();
            let roots = host
                .tracks
                .iter()
                .filter(|track| track.parent_id.is_none())
                .map(|track| track.id.clone())
                .collect::<Vec<_>>();
            for root in roots {
                let view = self.compose_param_view_with(&host, &candidate, &root);
                composed.insert(root, view.params);
            }
            if !composed.is_empty() {
                candidate.params = composed;
            }
        }
        if let Some(groups) = groups {
            groups.validate()?;
            candidate.groups = groups;
        }
        let projection = self.workspace_projection_locked(&candidate)?;
        // The next baseline is produced here (`candidate.params` is what the editor shows, and
        // the fingerprint is of the same generation); the caller must store it back into `Loaded`.
        let view = Arc::new(WorkspaceView {
            projection,
            params: Arc::new(candidate.params.clone()),
            geometry_revision: self.ui_geometry_revision.load(Ordering::Acquire),
        });
        *edits = candidate;
        // Tell the host the persistent state of these modifications changed; it only saves what
        // it knows changed, so without this an incremental save would lose the edit.
        self.notify_parameters_changed();
        Ok((edits.revision, model, view))
    }
    /// Synthesis is computed outside the short transaction; document, scope, assignment and
    /// edit generation are re-checked at the end. Variant without a progress callback.
    #[cfg(test)]
    pub(crate) fn apply_workspace_edits(
        &self,
        cancel: Arc<AtomicBool>,
        current: impl Fn() -> bool,
    ) -> Result<(), String> {
        self.apply_workspace_edits_with_progress(cancel, current, None)
            .map(|_| ())
    }
    /// Whether this round renders the whole span or only a window near the playhead. Anchored
    /// at the playhead because that is what the user hears; see the design notes.
    fn plan_render_window(
        &self,
        input: &super::input::RenderInput,
        owner: &ExtensionOwner,
    ) -> Option<(f64, f64)> {
        let timeline = input.timeline.as_ref()?;
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for clip in &timeline.clips {
            if !(clip.start_sec.is_finite() && clip.length_sec.is_finite()) {
                continue;
            }
            lo = lo.min(clip.start_sec);
            hi = hi.max(clip.start_sec + clip.length_sec);
        }
        if !(lo.is_finite() && hi.is_finite()) {
            return None;
        }
        let lo = lo.max(0.0);
        if hi <= lo {
            return None;
        }
        let budget = hifishifter_plugin_core::budget::global_budget();
        let available = budget.limit().saturating_sub(budget.used());
        if input.estimate_bytes(hi - lo) <= available {
            // The whole span fits: unchanged behaviour.
            return None;
        }
        let per_sec = input.estimate_bytes(1.0).max(1);
        let window_sec = (available / per_sec).clamp(8, 120) as f64;
        let rate = owner.setup_sample_rate().max(1.0);
        let anchor = owner
            .snapshots
            .first()
            .and_then(|publisher| publisher.last_sample_seconds(rate))
            .unwrap_or(lo);
        let start = (anchor - 2.0).max(lo);
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.render.window",
            format_args!(
                "[render] span={:.1}s does not fit in the PCM budget (available={available}); rendering a {window_sec:.0}s window from {start:.1}s instead",
                hi - lo
            ),
        );
        Some((start, start + window_sec))
    }

    /// Retry interval after an empty round: exponential backoff with the empty-round count
    /// (150 ms to 1 s). Only changes "how long until the next try", never "will retry".
    pub(crate) fn empty_round_retry(&self) -> std::time::Duration {
        let rounds = self.empty_rounds.load(Ordering::Acquire);
        // Rounds 1..4: 150 ms, then doubling per round, capped at 1 s.
        let step = rounds.saturating_sub(1).min(3);
        let millis = (EMPTY_RETRY_BASE_MS << step).min(EMPTY_RETRY_MAX_MS);
        std::time::Duration::from_millis(u64::from(millis))
    }

    /// Record one "nothing renderable" round; returns the reading **only on the round that just
    /// crossed the budget** (empty rounds are normal; report once, not every round).
    fn note_empty_round(&self) -> Option<EmptyStreak> {
        let rounds = self.empty_rounds.fetch_add(1, Ordering::AcqRel) + 1;
        let now = wall_millis();
        let since =
            match self
                .empty_since_ms
                .compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => now,
                Err(known) => known,
            };
        let elapsed_ms = now.saturating_sub(since);
        // One line per empty streak (at round 20) answers "why does the status bar flash".
        if rounds == 20 {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Debug,
                "render.empty-streak",
                format_args!(
                    "[render] {rounds} empty round(s) in {elapsed_ms} ms: the host keeps publishing an empty model; retrying every {} ms",
                    self.empty_round_retry().as_millis()
                ),
            );
        }
        if rounds < EMPTY_ROUNDS_MAX && elapsed_ms < EMPTY_BUDGET_MS {
            return None;
        }
        if self.empty_reported.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(EmptyStreak { rounds, elapsed_ms })
    }

    fn clear_empty_rounds(&self) {
        self.empty_rounds.store(0, Ordering::Release);
        self.empty_since_ms.store(0, Ordering::Release);
        self.empty_reported.store(false, Ordering::Release);
    }

    pub(crate) fn apply_workspace_edits_with_progress(
        &self,
        cancel: Arc<AtomicBool>,
        current: impl Fn() -> bool,
        progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
    ) -> Result<ApplyOutcome, String> {
        let (ticket, inputs) = {
            let _transaction = self
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            // Entry: model not settled means this round never started. It must be
            // "superseded", not code 17 (a conflict means "finished, but the world changed"; the
            // wrong report burns the replay budget and backs the editor off to 5 s).
            if !self.is_alive() || !self.model_settled.load(Ordering::Acquire) {
                return Err("automatic apply superseded".into());
            }
            // Take the ticket at entry: only changes after this moment are "concurrent".
            let ticket = self.render_ticket_locked();
            // Recompute the authorized track rows once per job (every instance needs the same
            // `tracks`; see `workspace_tracks`); the loop below only gets cache hits.
            self.refresh_workspace_tracks_locked();
            let edits = self
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .clone();
            let inputs = self
                .renderer_owners()
                .into_iter()
                .filter(|owner| owner.renders_playback())
                .map(|owner| {
                    // Take the assignment ticket BEFORE `ara_render_input` (same generation as
                    // the input; see `record_prepared`).
                    let assignment = owner.assignment_revision();
                    let (keys, input) = owner.ara_render_input(self, &edits, true)?;
                    Ok((owner, assignment, keys, input))
                })
                .collect::<Result<Vec<_>, String>>()?;
            (ticket, inputs)
        };
        if !current() {
            return Err("automatic apply superseded".into());
        }
        let mut prepared = Vec::new();
        // Whether any owner explicitly answered "no renderable clip" this round.
        let mut empty = false;
        // Separate from `empty`: that one advances the empty-streak budget and eventually
        // errors; silence is a correct result and clears the budget.
        let mut silent = false;
        // Progress is aggregated per segment: owner `i` of `n` maps its 0..1 to `[i/n,
        // (i+1)/n)`, so the job is monotonic (the callback rejects regressions) and ends at 1.0.
        let owners = inputs.len().max(1);
        for (index, (owner, assignment, keys, mut input)) in inputs.into_iter().enumerate() {
            for publisher in &owner.snapshots {
                publisher.collect_retired();
            }
            let window = self.plan_render_window(&input, owner.as_ref());
            input.window = window;
            let slice = progress.clone().map(|callback| {
                hifishifter_kernel::mixdown::ProgressCallback::new(move |value: f64| {
                    let value = value.clamp(0.0, 1.0);
                    callback.call((index as f64 + value) / owners as f64);
                })
            });
            match input.render_with_progress_and_cache(
                cancel.clone(),
                slice,
                Some(&self.interleaved),
            )? {
                crate::render::input::RenderOutcome::Snapshots(snapshots) => {
                    prepared.push((owner, assignment, keys, snapshots))
                }
                crate::render::input::RenderOutcome::Nothing => {
                    // Do not push an empty snapshot: it is a real publish and playback would read
                    // zeros (see `RenderOutcome`).
                    empty = true;
                }
                crate::render::input::RenderOutcome::Silence => {
                    // Expected silence: no publish, no counting, no error.
                    silent = true;
                }
            }
        }
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        // The re-check goes by the ticket only; do not ask `model_settled` at exit (a temporary
        // unrelated PCM revoke would turn a finished product into code 17). See the design notes.
        let after = self.render_ticket_locked();
        match exit_verdict(self.is_alive(), current(), ticket, after) {
            ExitVerdict::Keep => {}
            ExitVerdict::ModelConflict => {
                // Code 17 is narrowed to the real conflict (the model really changed); the
                // message carries the three before/after values to show who moved what.
                return Err(format!(
                    "{} model changed during automatic apply: model was {}→{}, edit {}→{}, \
                     epoch {}→{}",
                    crate::editor::errors::CONFLICT_PREFIX,
                    ticket.model,
                    after.model,
                    ticket.edit,
                    after.edit,
                    ticket.epoch,
                    after.epoch
                ));
            }
            ExitVerdict::Superseded => {
                // Everything else is "superseded by a newer round": re-layout silently.
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Debug,
                    "render.round.superseded",
                    format_args!(
                        "[render] round skipped: superseded (model {}→{}, edit {}→{}, epoch {}→{})",
                        ticket.model,
                        after.model,
                        ticket.edit,
                        after.edit,
                        ticket.epoch,
                        after.epoch
                    ),
                );
                return Err("automatic apply superseded".into());
            }
        }
        for (owner, _assignment, keys, snapshots) in &prepared {
            if owner.is_closed() || owner.assigned_regions().map_err(|e| e.to_string())? != *keys {
                return Err("automatic apply superseded".into());
            }
            if !owner
                .snapshots
                .iter()
                .zip(snapshots)
                .all(|(publisher, snapshot)| publisher.has_capacity(snapshot))
            {
                return Err("retired snapshot budget exhausted; reopen instance".into());
            }
        }
        // Count empty rounds per round, not per owner (one job either published or did not).
        // A silent round is not an empty round and clears the accumulated empties; otherwise a
        // project turned from audio to MIDI would reuse the old 10 s timer and error at once.
        if silent {
            self.clear_empty_rounds();
        }
        if silent && !empty {
            return Ok(ApplyOutcome::Silent);
        }
        let report = if empty { self.note_empty_round() } else { None };
        let published = !prepared.is_empty();
        for (owner, assignment, keys, snapshots) in prepared {
            for (publisher, snapshot) in owner.snapshots.iter().zip(snapshots) {
                publisher
                    .publish_shared(snapshot)
                    .map_err(|e| format!("snapshot publish failed: {e:?}"))?;
            }
            owner.record_prepared(ticket.model, ticket.edit, ticket.epoch, assignment, keys);
        }
        if published {
            // Anything published this round wipes the empty streak.
            self.clear_empty_rounds();
        }
        if empty {
            // Do not write `applied`: the next round comes in 150 ms and picks up the model once
            // the host puts it back.
            return Ok(ApplyOutcome::Nothing { report });
        }
        Ok(ApplyOutcome::Published)
    }

    /// Check before host-specific API calls that the real document is alive; a destroyed view
    /// must not query through a stale project pointer.
    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
    /// The session lives as long as the model; the controller address is registered after the
    /// factory allocation completes.
    pub fn new(id: DocumentId) -> Arc<Self> {
        let session = Arc::new(Self {
            id,
            alive: AtomicBool::new(true),
            // `resynced_geometry` and `ui_geometry_revision` both start at 0 on purpose: the first
            // `workspace_view()` (read path) must not re-project, since reading the workspace must
            // not change the fingerprint a pending edit depends on (pinned by `bound_tests`). The
            // cold-restore window skipped in the first round is covered by the restore path's own
            // inventory advance.
            ..Default::default()
        });
        // The undo journal holds a weak reference back to the document (a strong one would be a
        // self-cycle and the document would never be freed).
        session.host_undo.attach(&session);
        session
    }

    /// Recompute the host-audio reading every tick and write it **unconditionally** (WP-1).
    /// No early return and no host access: inputs are document-level caches (a few dozen hash
    /// lookups). `folder_depth` is an **instance** fact given by the caller; see the design notes.
    pub(crate) fn publish_host_audio(
        &self,
        folder_depth: Option<i32>,
    ) -> crate::render::extension::HostAudioReading {
        // Take Arc snapshots of both tables first: no lock is held across tables.
        let region_items = self.region_items_snapshot();
        let bound_items: std::collections::HashSet<&str> =
            region_items.values().map(String::as_str).collect();
        let bound = region_items.len();
        let tracks = self.ui_tracks_snapshot();
        let mut items = 0usize;
        let mut midi_items = 0usize;
        let mut claimed = 0usize;
        for track in tracks.values() {
            for item in &track.items {
                items += 1;
                // MIDI items do not count as "waiting for audio" (ARA 2.0 has no MIDI region).
                if item.takes.iter().any(|take| take.midi_is_midi) {
                    midi_items += 1;
                }
                if bound_items.contains(item.geometry.item_id.as_str()) {
                    claimed += 1;
                }
            }
        }
        drop(tracks);
        drop(region_items);
        let assigned = self.regions.lock_or_recover().len();
        let facts = crate::render::extension::HostAudioFacts {
            assigned,
            // Clamp: the tables are written by different callbacks, and `bound > assigned` would
            // land the classification in a nonexistent branch.
            bound: bound.min(assigned),
            items,
            midi_items,
            claimed,
            instances: self.renderer_owners().len(),
            solve: *self.binding_solve.lock_or_recover(),
            folder_depth,
        };
        let mut status = crate::render::extension::classify_host_audio(&facts);
        // The connecting state must not last forever (see `connecting_since`).
        {
            let mut since = self.connecting_since.lock_or_recover();
            if status.state == crate::render::extension::HostAudioState::Connecting {
                let entered = *since.get_or_insert_with(std::time::Instant::now);
                if entered.elapsed() >= crate::render::extension::CONNECTING_WATCHDOG {
                    status.state = crate::render::extension::HostAudioState::AwaitingBinding;
                }
            } else {
                *since = None;
            }
        }
        // Also record the instance count (see `note_instance_storm`).
        self.note_instance_storm(facts.instances);
        let reading = crate::render::extension::HostAudioReading {
            status,
            facts,
            at: std::time::Instant::now(),
        };
        *self.host_audio.lock_or_recover() = reading;
        reading
    }

    pub(crate) fn host_audio_reading(&self) -> crate::render::extension::HostAudioReading {
        *self.host_audio.lock_or_recover()
    }

    /// Write assembly **input A** (the region table): the one write entry in the codebase. The
    /// generation advance and the "inputs changed" mark are two consequences of one write and
    /// must stay together; see the design notes.
    pub(crate) fn replace_region_rows(
        &self,
        rows: Vec<hifishifter_kernel::editor::assembly::RegionRow>,
        tracks: Vec<hifishifter_kernel::editor::assembly::TrackRow>,
    ) {
        // Lock order: both tables are assembly inputs, fixed as tracks -> rows (declaration order).
        *self.region_tracks.lock_or_recover() = tracks;
        *self.region_rows.lock_or_recover() = rows;
        self.region_rows_stamp.fetch_add(1, Ordering::AcqRel);
        self.note_assembly_input_changed();
    }

    /// Test only: install assembly inputs **without** marking "inputs changed" (a test pins that
    /// the safe point does nothing then, which [`Self::replace_region_rows`] cannot express).
    #[cfg(test)]
    pub(crate) fn install_region_rows_unmarked(
        &self,
        rows: Vec<hifishifter_kernel::editor::assembly::RegionRow>,
        tracks: Vec<hifishifter_kernel::editor::assembly::TrackRow>,
    ) {
        *self.region_tracks.lock_or_recover() = tracks;
        *self.region_rows.lock_or_recover() = rows;
        self.region_rows_stamp.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn note_instance_created(&self) {
        let mut storm = self.instance_storm.lock_or_recover();
        if storm.first_created_at.is_none() {
            storm.first_created_at = Some(std::time::Instant::now());
        }
    }

    /// Record "how many instances this generation built and how long it took", **one line per
    /// storm**, written only once the count has been stable for 1 s (any growth is not yet a
    /// conclusion). See the design notes.
    fn note_instance_storm(&self, instances: usize) {
        const SETTLE: std::time::Duration = std::time::Duration::from_secs(1);
        let emit = {
            let mut storm = self.instance_storm.lock_or_recover();
            if storm.count != instances {
                // The wave starts here; the baseline is the last stable count, not the last
                // observed one.
                if storm.started.is_none() {
                    storm.baseline = storm.count;
                    // The start must be the first create callback (the next observation already
                    // sees the final count and would record 8.6 s as 0 ms).
                    storm.started = Some(
                        storm
                            .first_created_at
                            .take()
                            .unwrap_or_else(std::time::Instant::now),
                    );
                }
                storm.count = instances;
                storm.since = Some(std::time::Instant::now());
                None
            } else if storm.reported != instances
                && storm.since.is_some_and(|at| at.elapsed() >= SETTLE)
            {
                storm.reported = instances;
                storm.wave = storm.wave.saturating_add(1);
                storm.first_created_at = None;
                let started = storm.started.take();
                // Measure to the arrival of the **last instance**, not the end of the stable
                // window (that would add 1 s to every wave).
                let elapsed = started.map(|at| storm.since.unwrap_or(at).duration_since(at));
                Some((
                    storm.wave,
                    instances.saturating_sub(storm.baseline),
                    elapsed,
                ))
            } else {
                None
            }
        };
        if let Some((wave, created, elapsed)) = emit {
            let millis = elapsed.map_or(0, |elapsed| elapsed.as_millis());
            log::info!(
                "[instances] document={} wave={wave} created={created} elapsed_ms={millis} per_instance_ms={}",
                self.id,
                (millis as usize).checked_div(created).unwrap_or(0),
            );
        }
    }

    /// Record the reading of a **successful** geometry solve `(assigned regions, bound)`; a
    /// failure is no conclusion and must not be written as a geometry mismatch.
    pub(crate) fn note_binding_solve(&self, assigned: usize, bound: usize) {
        *self.binding_solve.lock_or_recover() = Some((assigned, bound));
    }
    /// Snapshot the current edit authority; **never blocks** (`try_lock`: both call sites
    /// (`begin_request`, `UndoRequestGuard` drop) may already hold the authority and the mutex
    /// is not reentrant). On failure the caller records a pending re-snapshot for the host tick.
    pub(crate) fn snapshot_edit_state(&self) -> Option<Arc<crate::state_channel::EditState>> {
        sync::try_lock_or_recover_ranked(&self.edits, sync::LockRank::Edits)
            .map(|edits| Arc::new(edits.clone()))
    }

    /// An undo block is about to open: when the journal has no baseline yet, grab the
    /// "before the edit" authority (WP-4). Only this moment can still get it.
    pub(crate) fn note_undo_block_open(&self) {
        if !self.param_history.lock_or_recover().needs_baseline() {
            return;
        }
        let Some(snapshot) = self.snapshot_edit_state() else {
            // Unavailable counts as no baseline yet: grab at the next open (never a wrong state).
            return;
        };
        self.param_history
            .lock_or_recover()
            .note_block_open(snapshot);
    }

    /// Per-tick service of the undo journal: **recording** (after a block closes) and
    /// **replay** (after the cursor moved). Both read the host cursor, readable only on the host
    /// thread, so they share one tick.
    pub(crate) fn service_param_history(&self, host: &Arc<crate::host::reaper::NativeHost>) {
        let cursor = host.undo_cursor(&|| self.is_alive());
        // The cursor reading is edge-triggered: it is the only direct reading of where the host
        // undo stack stands, and this function runs on every instance's heartbeat (about 50 Hz).
        // All instances read the same document's cursor, so one process-wide key does not flap.
        if let Some(reading) = cursor {
            hifishifter_kernel::log_limiter::emit_on_change(
                log::Level::Debug,
                "ara.undo.cursor",
                (reading.entry, reading.num_entries, reading.anchor),
                || {
                    format!(
                        "[undo] cursor entry={} anchor={} num={}",
                        reading.entry,
                        crate::host::reaper::anchor_label(reading.anchor),
                        reading.num_entries
                    )
                },
            );
        }
        // 1. Record: the block just closed becomes a journal entry, taken with the cursor of the
        // **block-close moment** (`recorded`); the tick's `cursor` may already be after a Ctrl+Z.
        if let Some((snapshot, label, recorded)) = self.host_undo.take_pending_journal() {
            match recorded.or(cursor) {
                Some(reading) => {
                    let cursor = crate::render::param_history::CursorReading {
                        entry: reading.entry,
                        num_entries: reading.num_entries,
                        anchor: reading.anchor,
                    };
                    let mut journal = self.param_history.lock_or_recover();
                    let outcome = journal.record(cursor, snapshot, &label);
                    let depth = journal.len();
                    drop(journal);
                    let annotated = outcome.annotated();
                    let advanced = outcome.advanced();
                    if !advanced {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "undo.anchor.no-advance",
                            format_args!(
                                "[undo] host anchor did not advance: entry={} anchor={} label={label:?} depth={depth}; the host did not create an undo entry for this block",
                                cursor.entry,
                                crate::host::reaper::anchor_label(cursor.anchor)
                            ),
                        );
                    }
                    hifishifter_kernel::log_limiter::emit_on_change(
                        log::Level::Debug,
                        "ara.undo.journal",
                        (
                            cursor.entry,
                            cursor.anchor,
                            cursor.num_entries,
                            depth,
                            annotated,
                            advanced,
                        ),
                        || {
                            format!(
                                "[undo] journal recorded entry={} anchor={} num={} label={label:?} depth={depth} annotated={annotated} advanced={advanced}",
                                cursor.entry,
                                crate::host::reaper::anchor_label(cursor.anchor),
                                cursor.num_entries
                            )
                        },
                    );
                }
                // Cursor unreadable (not on the host thread / no undo API): give the entry back.
                None => self.host_undo.restore_pending_journal(snapshot, label),
            }
        }
        // 2. Replay: translate a moved cursor into "which snapshot we should be at".
        let Some(reading) = cursor else {
            return;
        };
        let reading = crate::render::param_history::CursorReading {
            entry: reading.entry,
            num_entries: reading.num_entries,
            anchor: reading.anchor,
        };
        {
            let mut journal = self.param_history.lock_or_recover();
            journal.observe(reading);
            if !journal.has_pending() {
                return;
            }
        }
        let (pending, unresolved) = self.param_history.lock_or_recover().take_pending();
        if unresolved {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.undo.out-of-range",
                format_args!(
                    "[undo] the host undo cursor moved past the oldest journal entry ({} such event(s)); \
                     the parameter curves stay at the last known state",
                    self.param_history.lock_or_recover().unresolved()
                ),
            );
            return;
        }
        let Some(apply) = pending else {
            return;
        };
        match self.apply_undo_snapshot(&apply.snapshot) {
            Ok(true) => {
                let entry = apply.cursor.entry;
                let label = apply.label.clone();
                self.param_history.lock_or_recover().note_applied(&apply);
                // The host undo cursor moved: the auto-fade "written this session" cache must
                // be invalidated (see `forget_auto_fade_intents`).
                host.forget_auto_fade_intents();
                // Info without rate limit: at most one per user undo, and the positive reading of
                // "the curve came back"; the label names the undone step.
                log::info!(
                    "[undo] applied the parameter snapshot of host entry {entry} anchor={} ({label}; curve authority restored)",
                    crate::host::reaper::anchor_label(apply.cursor.anchor)
                );
            }
            // Timeline not published / host graph not grown: keep the target, retry next tick.
            Ok(false) => self.param_history.lock_or_recover().requeue(&apply),
            Err(error) => {
                self.param_history.lock_or_recover().requeue(&apply);
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.undo.apply-failed",
                    format_args!(
                        "[undo] applying the parameter snapshot of host entry {} failed: {error}",
                        apply.cursor.entry
                    ),
                );
            }
        }
    }

    /// Apply an undo snapshot back onto the **document-level** edit authority. Reuses
    /// `merge_restore_locked` (undo and archive merge are two sources of the same thing) and sets
    /// `arrived_in_host_replay` so the snapshot **overwrites** the online authority.
    pub(crate) fn apply_undo_snapshot(
        &self,
        snapshot: &crate::state_channel::EditState,
    ) -> Result<bool, String> {
        // No blocking on the host thread: without the transaction report "not done this tick".
        let Some(_transaction) = self.host_query_transaction() else {
            return Ok(false);
        };
        let Some(mut host) = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone()
        else {
            return Ok(false);
        };
        let bindings = self.track_bindings.lock_or_recover().clone();
        let mut saved = snapshot.clone();
        saved.arrived_in_host_replay = true;
        saved.arrived_in_edit_session = self.in_edit_session();
        match self.merge_restore_locked(&saved, &host, &bindings)? {
            RestoreMerge::Merged => {
                let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
                if let Err(error) = self.resync_parameter_view_locked(&mut edits, &mut host) {
                    log::warn!("[ara] parameter view resync after undo failed: {error}");
                }
                Ok(true)
            }
            RestoreMerge::Waiting(_) => Ok(false),
        }
    }

    /// Called after a host geometry refresh: transforms runs when locking is on, only keeps
    /// books when off. The frame is **partial** (`workspace_timeline_locked` is already filtered
    /// by this instance's assignment); only the settle path (`remap_and_log`) gives a full frame.
    pub(crate) fn reconcile_parameter_geometry(
        &self,
    ) -> Result<hifishifter_kernel::editor::param_geometry::TransformReport, String> {
        // No blocking on the host thread (see `host_query_transaction`); the caller
        // `refresh_ui_geometry` retries the same delta.
        let Some(_transaction) = self.host_query_transaction() else {
            return Err("the document transaction is held by another thread".into());
        };
        let host = self.workspace_timeline_locked()?;
        let frame = self
            .geometry_frame(&host, false)
            .with_reason("the workspace timeline is instance-scoped (assignment filter)");
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        self.reconcile_parameter_geometry_locked(&frame, &mut edits)
    }

    /// Whether any run exists in this interval ("would this reset really change anything").
    /// Takes only `edits`, not the timeline, so no new lock-order edge.
    pub(crate) fn authority_has_runs_in(
        &self,
        track_id: &str,
        param: &str,
        start_frame: u32,
        frame_count: u32,
    ) -> bool {
        let Ok(host) = self.workspace_timeline_locked() else {
            return false;
        };
        let Some(root) = host.resolve_root_track_id(track_id) else {
            return false;
        };
        let edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        edits
            .authority
            .has_runs_in(&root, param, start_frame as usize, frame_count as usize)
    }

    /// Render-local params of every clip: windowed from the root view, no curve rebuilt per
    /// source window.
    pub(crate) fn compose_clip_params_locked(
        &self,
        timeline: &hifishifter_kernel::state::TimelineState,
        edits: &crate::state_channel::EditState,
    ) -> Result<
        std::collections::BTreeMap<String, hifishifter_kernel::state::TrackParamsState>,
        String,
    > {
        let mut views = std::collections::BTreeMap::new();
        let roots = timeline
            .clips
            .iter()
            .filter_map(|clip| timeline.resolve_root_track_id(&clip.track_id))
            .collect::<std::collections::BTreeSet<_>>();
        for root in roots {
            views.insert(
                root.clone(),
                self.compose_param_view_with(timeline, edits, &root),
            );
        }
        Ok(timeline
            .clips
            .iter()
            .filter_map(|clip| {
                let root = timeline.resolve_root_track_id(&clip.track_id)?;
                let view = views.get(&root)?;
                Some((
                    clip.id.clone(),
                    hifishifter_kernel::editor::param_authority::compose_clip_params(
                        view,
                        clip,
                        view.params.frame_period_ms,
                    ),
                ))
            })
            .collect())
    }

    pub(crate) fn authority_snapshot(
        &self,
    ) -> hifishifter_kernel::editor::param_authority::ParamAuthority {
        self.edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .authority
            .clone()
    }

    pub(crate) fn replace_authority_with_edits(
        &self,
        mut authority: hifishifter_kernel::editor::param_authority::ParamAuthority,
        block_edits: Option<
            std::collections::BTreeMap<String, hifishifter_kernel::param_blocks::ParamBlockEditSet>,
        >,
    ) -> Result<bool, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let mut host = self.workspace_timeline_locked()?;
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        authority.sanitize();
        let changed = authority.content_hash() != edits.authority.content_hash();
        if changed {
            authority.revision = edits.authority.revision.saturating_add(1);
            edits.authority = authority;
            edits.revision = edits.revision.saturating_add(1);
            self.render_epoch.fetch_add(1, Ordering::AcqRel);
        }
        if let Some(mut block_edits) = block_edits {
            for (root, current) in &edits.param_block_edits {
                let target = block_edits.entry(root.clone()).or_insert_with(|| {
                    hifishifter_kernel::param_blocks::ParamBlockEditSet {
                        revision: current.revision,
                        ..Default::default()
                    }
                });
                target.revision = current.revision.saturating_add(1);
            }
            for value in block_edits.values() {
                value.validate()?;
            }
            edits.param_block_edits = block_edits;
        }
        self.materialize_views_locked(&mut edits, &mut host);
        drop(edits);
        self.archive_cache.lock_or_recover().take();
        if changed {
            self.notify_parameters_changed();
        }
        Ok(changed)
    }

    /// Document-level geometry generation: advances once per model generation (it is a
    /// document-level fact; 53 instances reporting it does not make it truer).
    pub(crate) fn note_document_geometry_changed(&self, model: u64) {
        // One atomic swap suffices: the model generation is monotonic (no ABA), so of two
        // concurrent instances only the first sees "last time was not this generation".
        if self.ui_geometry_model.swap(model, Ordering::AcqRel) == model {
            return;
        }
        self.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
    }

    /// Geometry change inside one model generation: advance at once, no model dedup. Fade
    /// length / curvature edits do not advance the model but must make the editor re-read the
    /// inventory; only the instance that really observed the change calls it.
    pub(crate) fn note_instance_geometry_changed(&self) {
        self.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
    }
    /// Render guard ticket (the caller must hold `transaction`). Touches only `edits` and four
    /// atomics, **not the timeline**, so no new lock-order edge.
    pub(crate) fn render_ticket_locked(&self) -> RenderTicket {
        RenderTicket {
            edit: self
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .revision,
            model: self.revision.load(Ordering::Acquire),
            epoch: self.render_epoch.load(Ordering::Acquire),
            input: self.render_facts_fingerprint(),
        }
    }

    /// Render input fingerprint (reads only `render_facts`): the render input the host gave us
    /// that ARA cannot express (see `RenderItemFacts`); geometry / params / assignment have their
    /// own generations.
    fn render_facts_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let facts = self.render_facts.lock_or_recover();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (identity, entry) in facts.items.iter() {
            identity.hash(&mut hasher);
            entry.reversed.hash(&mut hasher);
            entry.loop_enabled.hash(&mut hasher);
            entry.channel_mode.hash(&mut hasher);
            entry.timestretch.hash(&mut hasher);
            entry.content_fade_head.hash(&mut hasher);
            entry.content_fade_tail.hash(&mut hasher);
        }
        hasher.finish()
    }

    pub(crate) fn authority_revision(&self) -> u64 {
        self.edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .authority
            .revision
    }

    /// Compose "authority + baseline" into the timeline (reads `edits`, writes no derived
    /// cache). For paths that only borrow `&EditState`; the **only allowed second composition
    /// entry**, calling the same pure function as `materialize_views_locked`.
    pub(crate) fn materialize_into(
        &self,
        timeline: &mut hifishifter_kernel::state::TimelineState,
        edits: &crate::state_channel::EditState,
    ) {
        let roots = timeline
            .tracks
            .iter()
            .filter(|track| track.parent_id.is_none())
            .map(|track| track.id.clone())
            .collect::<Vec<_>>();
        let composed = roots
            .into_iter()
            .map(|root| {
                let params = self.compose_param_view_with(timeline, edits, &root).params;
                (root, params)
            })
            .collect::<Vec<_>>();
        for (root, params) in composed {
            timeline.params_by_root_track.insert(root, params);
        }
    }

    pub(crate) fn compose_param_view_with(
        &self,
        timeline: &hifishifter_kernel::state::TimelineState,
        edits: &crate::state_channel::EditState,
        root: &str,
    ) -> hifishifter_kernel::editor::param_authority::RootParamView {
        let fp = if edits.authority.frame_period_ms.is_finite()
            && edits.authority.frame_period_ms > 0.0
        {
            edits.authority.frame_period_ms
        } else {
            timeline.frame_period_ms()
        };
        // The single entry of the baseline: fetched for the current layout, re-assembled in place
        // when the layout changed (reading the last published baseline would keep describing the
        // old layout after a clip move).
        let mut baseline = self.baseline_for(root, timeline);
        // Track settings are not taken from the baseline cache (its validity depends only on
        // "analysis arrays x current layout", while `extra_params` is geometry-independent and
        // would go stale). Their authority is `edits.params`; fall back to the timeline for the
        // very first projection (cold restore) before `materialize_views_locked` has run.
        baseline.extra_params = edits
            .params
            .get(root)
            .or_else(|| timeline.params_by_root_track.get(root))
            .map(|params| {
                params
                    .extra_params
                    .iter()
                    .map(|(key, value)| (key.clone(), *value))
                    .collect()
            })
            .unwrap_or_default();
        // Before analysis delivers arrays, authority must still display: stretch the baseline to
        // the target frame count; unedited frames are defaults.
        let run_frames = edits
            .authority
            .root(root)
            .map(|authority| {
                authority
                    .runs
                    .values()
                    .flat_map(|runs| runs.iter())
                    // A run covers **cells**, the last one extends to `span_end_sec`; counting by
                    // the last sample is one cell short and a stretched frame would have no place.
                    .map(|run| (run.span_end_sec() * 1000.0 / fp).ceil() as usize)
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        // Hard cap: `run_frames` derives from archive/host run positions, and one out-of-range run
        // could push the needed frames to billions and `resize` would allocate tens of GB. 1M
        // frames (about 1.4 h at 5 ms, same order as the kernel's frame budget) is enough for a
        // normal project; out-of-range data is only truncated.
        const MAX_VIEW_FRAMES: usize = 1_000_000;
        let needed = timeline
            .target_param_frames(fp)
            .max(run_frames)
            .max(baseline.frame_count())
            .min(MAX_VIEW_FRAMES);
        if baseline.frame_period_ms <= 0.0 || !baseline.frame_period_ms.is_finite() {
            baseline.frame_period_ms = fp;
        }
        // Empty curves stay empty: an empty array means "this layer has no baseline", not "a
        // column of zeros" (zero-padding `dyn_orig` would turn the -1 sentinel into a 0 dB target
        // and silence the clip). Only existing curves are zero-padded to the needed frames.
        if !baseline.pitch_orig.is_empty() && baseline.pitch_orig.len() < needed {
            baseline.pitch_orig.resize(needed, 0.0);
        }
        if !baseline.dyn_orig.is_empty() && baseline.dyn_orig.len() < needed {
            baseline.dyn_orig.resize(needed, 0.0);
        }
        if !baseline.tension_orig.is_empty() && baseline.tension_orig.len() < needed {
            baseline.tension_orig.resize(needed, 0.0);
        }
        let mut view = hifishifter_kernel::editor::param_authority::compose_root_view(
            root,
            &edits.authority,
            &baseline,
            self.ui_geometry_revision.load(Ordering::Acquire),
        );
        // Which projection the keys were computed on: see
        // `TrackParamsState::pitch_projection_fingerprint` (separates "two diverged projections"
        // from "real geometry change"); cheap, only the clip identities are hashed.
        view.params.pitch_projection_fingerprint = Some(
            hifishifter_kernel::pitch_analysis::projection_fingerprint(timeline, root),
        );
        view.params.param_block_edits = edits
            .param_block_edits
            .get(root)
            .cloned()
            .unwrap_or_default();
        view.params.param_block_view = hifishifter_kernel::param_blocks::compose_param_block_view(
            timeline,
            root,
            &view.params.param_block_edits,
            fp,
        )
        .ok();
        // "Track settings survive composition" is an invariant of this pure function (see
        // `RootBaseline::display`); this assertion turns a forgotten carry-over into an immediate
        // test failure.
        debug_assert!(
            view.params.extra_params.len() == baseline.extra_params.len()
                && baseline.extra_params.iter().all(|(key, value)| view
                    .params
                    .extra_params
                    .get(key)
                    == Some(value)),
            "the display composition dropped a static track parameter"
        );
        view
    }

    /// The only place that writes `authority + baseline` into display arrays; derived cache only.
    pub(crate) fn materialize_views_locked(
        &self,
        edits: &mut crate::state_channel::EditState,
        timeline: &mut hifishifter_kernel::state::TimelineState,
    ) -> std::collections::BTreeMap<
        String,
        hifishifter_kernel::editor::param_authority::RootParamView,
    > {
        let roots = timeline
            .tracks
            .iter()
            .filter(|track| track.parent_id.is_none())
            .map(|track| track.id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let mut views = std::collections::BTreeMap::new();
        timeline
            .params_by_root_track
            .retain(|root, _| roots.contains(root) || edits.authority.roots.contains_key(root));
        for root in roots {
            let view = self.compose_param_view_with(timeline, edits, &root);
            timeline
                .params_by_root_track
                .insert(root.clone(), view.params.clone());
            views.insert(root, view);
        }
        edits.params = timeline.params_by_root_track.clone();
        views
    }

    /// One `[pitch:state]` line when the tri-state changes (deduplicated on change: driven by
    /// `get_param_frames`, which the frontend calls every 20 ms).
    fn note_pitch_state(
        root: &str,
        state: hifishifter_kernel::state::OriginalPitchState,
        params: &hifishifter_kernel::state::TrackParamsState,
    ) {
        use hifishifter_kernel::state::OriginalPitchState;
        let word = match state {
            OriginalPitchState::Absent => "absent",
            OriginalPitchState::Ready => "ready",
            OriginalPitchState::Stale { .. } => "stale",
        };
        let has_content = params.pitch_orig_key.is_some();
        let has_layout = params.pitch_layout_key.is_some();
        let frames = params.pitch_orig.len();
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Info,
            "pitch.state",
            (root.to_owned(), word, has_content, has_layout, frames),
            || {
                format!(
                    "[pitch:state] root={root} state={word} content_key={} layout_key={} frames={frames}",
                    u8::from(has_content),
                    u8::from(has_layout),
                )
            },
        );
    }

    fn authority_param_default(
        timeline: &hifishifter_kernel::state::TimelineState,
        root: &str,
        param: &str,
    ) -> f32 {
        use hifishifter_kernel::editor::param_authority::{
            canonical_param_key, default_value_for_key, EXTRA_DYN, EXTRA_VOLUME,
        };
        let key = canonical_param_key(param);
        if key == EXTRA_DYN {
            return -1.0;
        }
        if key == EXTRA_VOLUME
            || key == hifishifter_kernel::editor::param_authority::EXTRA_BREATH_GAIN
        {
            return 1.0;
        }
        let kind = timeline
            .tracks
            .iter()
            .find(|track| track.id == root)
            .map(|track| {
                hifishifter_kernel::state::SynthPipelineKind::from_track_algo(
                    &track.pitch_analysis_algo,
                )
            })
            .unwrap_or(hifishifter_kernel::state::SynthPipelineKind::WorldVocoder);
        hifishifter_kernel::renderer::common_params::automation_curve_pad_value(
            kind,
            key.strip_prefix("extra:").unwrap_or(param),
        )
        .max(default_value_for_key(&key))
        .min(1.0)
    }

    fn normalize_authority_value(param: &str, value: f32, default: f32) -> f32 {
        use hifishifter_kernel::editor::param_authority::canonical_param_key;
        let key = canonical_param_key(param);
        if !value.is_finite() {
            return default;
        }
        match key.as_str() {
            "pitch_edit" => {
                if value == 0.0 {
                    0.0
                } else {
                    value.clamp(1.0, 127.0)
                }
            }
            "tension_edit" => value.clamp(-100.0, 100.0),
            "extra:dyn" => {
                if value < 0.0 {
                    -1.0
                } else {
                    value.clamp(0.0, 1.0)
                }
            }
            "extra:volume" | "extra:breath_gain" => value.clamp(0.0, 2.0),
            _ => value,
        }
    }

    /// A parameter read slower than this (8 ms) is user-noticeable (the frontend hint's quiet
    /// window is 150 ms and this path is driven by every zoom / scroll).
    const PARAM_READ_SLOW_MS: u128 = 8;

    /// Authority read: the only entry of the GUI parameter editor; returns the orig/edit/edited
    /// planes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn read_authority_frames(
        &self,
        track_id: &str,
        param: &str,
        start_frame: u32,
        frame_count: u32,
        stride: Option<u32>,
        with_sentinel: Option<bool>,
        binary: Option<bool>,
    ) -> Result<hifishifter_kernel::models::ParamFramesPayload, String> {
        let started = std::time::Instant::now();
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let host = self.workspace_timeline_locked()?;
        let root = host
            .resolve_root_track_id(track_id)
            .ok_or_else(|| "unknown parameter track".to_owned())?;
        let edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        let fp = if edits.authority.frame_period_ms.is_finite()
            && edits.authority.frame_period_ms > 0.0
        {
            edits.authority.frame_period_ms
        } else {
            host.frame_period_ms()
        };
        let compose_started = std::time::Instant::now();
        let view = self.compose_param_view_with(&host, &edits, &root);
        let compose_ms = compose_started.elapsed().as_millis();
        let target = host.target_param_frames(fp);
        let count = (frame_count as usize)
            .max(1)
            .min(target.saturating_add(1 << 20));
        let step = stride.unwrap_or(1).max(1) as usize;
        let key = hifishifter_kernel::editor::param_authority::canonical_param_key(param);
        // Borrow the bitmap instead of cloning (`edited_mask` would allocate per read).
        let mask = view.edited.get(&key).map(Vec::as_slice);
        let default = Self::authority_param_default(&host, &root, param);
        let mut orig = Vec::with_capacity(count);
        let mut edit = Vec::with_capacity(count);
        let mut edited = Vec::with_capacity(count);
        for i in 0..count {
            let idx = (start_frame as usize).saturating_add(i.saturating_mul(step));
            let (o, e) = match key.as_str() {
                "pitch_edit" => {
                    let o = view.params.pitch_orig.get(idx).copied().unwrap_or(0.0);
                    let e = view.params.pitch_edit.get(idx).copied().unwrap_or(o);
                    (o, if e == 0.0 && o != 0.0 { o } else { e })
                }
                "tension_edit" => (
                    view.params.tension_orig.get(idx).copied().unwrap_or(0.0),
                    view.params.tension_edit.get(idx).copied().unwrap_or(0.0),
                ),
                "extra:dyn" => {
                    // Frames not covered by a clip are silent, so the original maps to 0 (single
                    // rule in `common_params::dyn_orig_level_at`, shared with the App).
                    let o = hifishifter_kernel::renderer::common_params::dyn_orig_level_at(
                        &view.params.dyn_orig,
                        idx,
                    );
                    let raw = view
                        .params
                        .extra_curves
                        .get("dyn")
                        .and_then(|curve| curve.get(idx))
                        .copied()
                        .unwrap_or(-1.0);
                    (o, if raw < 0.0 { o } else { raw })
                }
                _ => {
                    let name = key.strip_prefix("extra:").unwrap_or(param);
                    (
                        default,
                        view.params
                            .extra_curves
                            .get(name)
                            .and_then(|curve| curve.get(idx))
                            .copied()
                            .unwrap_or(default),
                    )
                }
            };
            orig.push(o);
            edit.push(e);
            edited.push(
                mask.and_then(|mask| mask.get(idx))
                    .copied()
                    .unwrap_or(false),
            );
        }
        let edit_sentinel = if param == "dyn" && with_sentinel.unwrap_or(false) {
            Some(edited.iter().map(|flag| !*flag).collect::<Vec<bool>>())
        } else {
            None
        };
        // Compute the current layout key once: it is both the payload's `geometry_signature`
        // and the "current layout" side of the tri-state derivation.
        let geometry_signature_for_payload =
            hifishifter_kernel::pitch_analysis::build_root_pitch_layout_key(&host, &root);
        // The tri-state is derived once here and logged on change only (it is read 50 times a
        // second); it answers "why is the dashed line drawn this way".
        let pitch_tri_state = (param == "pitch").then(|| {
            hifishifter_kernel::editor::pitch_ledger::state_of(
                &view.params,
                &geometry_signature_for_payload,
            )
        });
        if let Some(state) = pitch_tri_state {
            Self::note_pitch_state(&root, state, &view.params);
        }
        let mut payload = hifishifter_kernel::models::ParamFramesPayload {
            ok: true,
            root_track_id: root.clone(),
            param: param.to_owned(),
            frame_period_ms: fp,
            start_frame,
            orig,
            edit,
            edited,
            authority_revision: view.authority_revision,
            baseline_revision: view.baseline_revision,
            geometry_revision: view.geometry_revision,
            geometry_signature: Some(geometry_signature_for_payload.clone()),
            binary: None,
            reference_kind: if matches!(param, "pitch" | "dyn") {
                hifishifter_kernel::models::ParamReferenceKind::SourceCurve
            } else {
                hifishifter_kernel::models::ParamReferenceKind::DefaultValue
            },
            analysis_pending: Some(!self.baseline_is_ready(&root)),
            // Tri-state derived at the read boundary (see `kernel::editor::pitch_ledger`);
            // the signature is the layout key computed above. Computed again at the assignment
            // point so the static gate can see literally that the value comes from the derivation
            // function (see check-original-pitch-state.py).
            orig_state: (param == "pitch").then(|| {
                hifishifter_kernel::editor::pitch_ledger::state_of(
                    &view.params,
                    &geometry_signature_for_payload,
                )
                .into()
            }),
            analysis_progress: None,
            pitch_edit_user_modified: (param == "pitch")
                .then_some(view.params.pitch_edit_user_modified),
            pitch_edit_backend_available: None,
            edit_sentinel,
            dyn_orig_key: (param == "dyn")
                .then(|| {
                    host.params_by_root_track
                        .get(&root)?
                        .dyn_orig_source_key
                        .clone()
                })
                .flatten(),
            // Returned as the caller's window (decided by `param_block_view`), so never truncated.
            truncated: false,
        };
        if binary.unwrap_or(false) {
            let encoded = hifishifter_kernel::editor::params::encode_pfb2(
                &payload.orig,
                &payload.edit,
                &payload.edited,
            );
            payload.binary = Some(encoded);
            payload.orig.clear();
            payload.edit.clear();
            payload.edited.clear();
            // The sentinel was computed before construction from the explicit edit bitmap.
        }
        // Reading: how long one parameter fetch took (rate-limited per call site); the only
        // attributable number for "status bar keeps flashing loading while zooming / scrolling".
        let elapsed_ms = started.elapsed().as_millis();
        if elapsed_ms >= Self::PARAM_READ_SLOW_MS {
            hifishifter_kernel::log_limiter::emit_limited(
                log::Level::Warn,
                file!(),
                line!(),
                format_args!(
                    "[param] slow read root={root} param={param} frames={count} stride={step} \
                     elapsed_ms={elapsed_ms} compose_ms={compose_ms}"
                ),
            );
        }
        // Edge-triggered: the same window and generations read repeatedly carry no new
        // information; only a state change (window + three generations + tri-state bits) writes.
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "param.view.applied",
            (
                root.as_str(),
                param,
                step,
                count,
                payload.authority_revision,
                payload.baseline_revision,
                payload.geometry_revision,
                payload.analysis_pending,
                payload.pitch_edit_user_modified,
            ),
            || {
                format!(
                    "[param] view applied root={root} param={param} stride={step} frames={count} \
                     authority_revision={} baseline_revision={} geometry_revision={}",
                    payload.authority_revision,
                    payload.baseline_revision,
                    payload.geometry_revision
                )
            },
        );
        Ok(payload)
    }

    /// All **descendant root tracks** of `root` in a private group (children, grandchildren, ...).
    /// The write path must expand a group root to them; it only applies to group roots; a visited
    /// set guards against cycles in a bad archive. See the design notes.
    fn private_group_descendants(
        &self,
        edits: &crate::state_channel::EditState,
        root: &str,
    ) -> Vec<String> {
        let aliases = self.group_aliases("");
        // Two opposite maps: the group tree is keyed by GUID, host tracks by id.
        let guid_of = aliases
            .iter()
            .map(|(guid, id)| (id.as_str(), guid.as_str()))
            .collect::<std::collections::BTreeMap<_, _>>();
        let id_of = aliases
            .iter()
            .map(|(guid, id)| (guid.as_str(), id.as_str()))
            .collect::<std::collections::BTreeMap<_, _>>();
        let Some(&root_guid) = guid_of.get(root) else {
            return Vec::new();
        };
        let mut visited = std::collections::BTreeSet::from([root_guid]);
        let mut frontier = vec![root_guid];
        let mut found = Vec::new();
        while let Some(parent) = frontier.pop() {
            for (guid, node) in &edits.groups.nodes {
                if node.parent.as_deref() != Some(parent) || !visited.insert(guid.as_str()) {
                    continue;
                }
                if let Some(id) = id_of.get(guid.as_str()) {
                    found.push((*id).to_owned());
                }
                frontier.push(guid.as_str());
            }
        }
        found
    }

    /// Authority write: block-edit-set replacement + explicit curve patches. Never reads or
    /// writes back a whole display array.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn commit_param_block_edits(
        &self,
        root: &str,
        expected: u64,
        blocks: Vec<hifishifter_kernel::param_blocks::UserParamBlock>,
        patches: &[hifishifter_kernel::param_blocks::ParamBlockCurvePatch],
        expected_curve: Option<u64>,
        expected_geometry: Option<u64>,
        expected_signature: Option<&str>,
        before_commit: impl FnOnce(),
    ) -> Result<u64, String> {
        hifishifter_kernel::param_blocks::validate_curve_patches(patches)?;
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let host = self.workspace_timeline_locked()?;
        if !host.tracks.iter().any(|track| track.id == root) {
            return Err("unknown root parameter line".into());
        }
        let edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        let current = edits
            .param_block_edits
            .get(root)
            .cloned()
            .unwrap_or_default();
        let next_edits = current.replace(expected, blocks)?;
        if !patches.is_empty() && expected_curve != Some(edits.authority.revision) {
            return Err("Conflict: parameter curve changed".into());
        }
        if !patches.is_empty()
            && expected_signature.is_some_and(|signature| {
                signature
                    != hifishifter_kernel::pitch_analysis::build_root_pitch_layout_key(&host, root)
            })
        {
            return Err("Conflict: parameter geometry changed".into());
        }
        if !patches.is_empty()
            && expected_signature.is_none()
            && expected_geometry.is_some_and(|revision| {
                revision != self.ui_geometry_revision.load(Ordering::Acquire)
            })
        {
            return Err("Conflict: parameter geometry changed".into());
        }
        let mut next = edits.clone();
        let children = self.private_group_descendants(&next, root);
        for patch in patches {
            for target in std::iter::once(root).chain(children.iter().map(String::as_str)) {
                let default = Self::authority_param_default(&host, target, &patch.param);
                let values = patch
                    .values
                    .iter()
                    .map(|value| Self::normalize_authority_value(&patch.param, *value, default))
                    .collect::<Vec<_>>();
                next.authority.write_range(
                    target,
                    &patch.param,
                    patch.start_frame as usize,
                    &values,
                    &vec![true; values.len()],
                    default,
                )?;
            }
        }
        let changed = next.authority.revision != edits.authority.revision;
        next.param_block_edits.insert(root.to_owned(), next_edits);
        next.revision = next.revision.saturating_add(1);
        if next.tracks.is_empty() {
            next.tracks = host.tracks.clone();
        }
        for target in std::iter::once(root).chain(children.iter().map(String::as_str)) {
            let view = self.compose_param_view_with(&host, &next, target);
            next.params.insert(target.to_owned(), view.params);
        }
        let revision = next.authority.revision;
        drop(edits);
        before_commit();
        *self.edits.lock_or_recover_ranked(sync::LockRank::Edits) = next;
        self.archive_cache.lock_or_recover().take();
        if changed {
            self.notify_parameters_changed();
        }
        Ok(revision)
    }

    pub(crate) fn write_authority_range(
        &self,
        track_id: &str,
        param: &str,
        start_frame: u32,
        values: &[f32],
        present: Option<&[bool]>,
        checkpoint: bool,
    ) -> Result<serde_json::Value, String> {
        if present.is_some_and(|present| present.len() != values.len()) {
            return Err("values/present length mismatch".into());
        }
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let host = self.workspace_timeline_locked()?;
        let root = host
            .resolve_root_track_id(track_id)
            .ok_or_else(|| "unknown parameter track".to_owned())?;
        let default = Self::authority_param_default(&host, &root, param);
        let normalized = values
            .iter()
            .map(|value| Self::normalize_authority_value(param, *value, default))
            .collect::<Vec<_>>();
        let present = present
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| vec![true; normalized.len()]);
        self.checkpoint_authority(checkpoint)?;
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        // `EditState.tracks` persists track-level settings; the first write must register the
        // current host tracks, else archives / diagnostics see an empty track table.
        if edits.tracks.is_empty() {
            edits.tracks = host.tracks.clone();
        }
        let before = edits.authority.revision;
        let runs_before = edits.authority.run_count();
        edits.authority.write_range(
            &root,
            param,
            start_frame as usize,
            &normalized,
            &present,
            default,
        )?;
        // Writing at a group root writes the whole group (see `private_group_descendants`).
        let group_roots = self.private_group_descendants(&edits, &root);
        for child in &group_roots {
            let child_default = Self::authority_param_default(&host, child, param);
            let child_values = values
                .iter()
                .map(|value| Self::normalize_authority_value(param, *value, child_default))
                .collect::<Vec<_>>();
            if let Err(error) = edits.authority.write_range(
                child,
                param,
                start_frame as usize,
                &child_values,
                &present,
                child_default,
            ) {
                // One child failing must not fail the whole edit (the root is already written):
                // log one line instead of an error plus a springing-back curve.
                log::warn!("[param] private group write to {child} failed: {error}");
            }
        }
        let revision = edits.authority.revision;
        let changed = revision != before;
        if changed {
            edits.revision = edits.revision.saturating_add(1);
            // Display cache and authority update in the same generation.
            for target in std::iter::once(&root).chain(group_roots.iter()) {
                let view = self.compose_param_view_with(&host, &edits, target);
                edits.params.insert(target.clone(), view.params);
            }
            // `param.mutate` is the only curve-change reading: `cause` names who (write /
            // restore / geometry) and `runs=A->B` is the cheap criterion for "an overlapping run
            // appeared".
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "param.mutate",
                format_args!(
                    "[param] mutate cause=write root={root} param={param} range=[{start_frame}, {}) \
                     present={} group_roots={} runs={runs_before}->{} rev={revision}",
                    start_frame as usize + normalized.len(),
                    present.iter().filter(|value| **value).count(),
                    group_roots.len(),
                    edits.authority.run_count()
                ),
            );
        }
        drop(edits);
        if changed {
            self.notify_parameters_changed();
        }
        Ok(serde_json::json!({"ok": true, "authority_revision": revision}))
    }

    /// Maximum frames one reset request erases (same order as `write_range`'s
    /// `MAX_RUN_VALUES`; larger only walks existing runs, no allocation). Not clamped to
    /// `project_sec`: a line drawn after the last clip must be erasable, otherwise it springs back.
    const MAX_RESTORE_FRAMES: usize = 1_000_000;

    pub(crate) fn restore_authority_range(
        &self,
        track_id: &str,
        param: &str,
        start_frame: u32,
        frame_count: u32,
        checkpoint: bool,
    ) -> Result<serde_json::Value, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let host = self.workspace_timeline_locked()?;
        let root = host
            .resolve_root_track_id(track_id)
            .ok_or_else(|| "unknown parameter track".to_owned())?;
        let start = start_frame as usize;
        let count = (frame_count as usize).min(Self::MAX_RESTORE_FRAMES);
        if count == 0 {
            return Ok(serde_json::json!({
                "ok": true,
                "changed": false,
                "authority_revision": self.authority_revision(),
            }));
        }
        self.checkpoint_authority(checkpoint)?;
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        let (mut revision, mut changed) = edits.authority.restore_range(&root, param, start, count);
        // Resetting a group root resets the whole group (same reason as writing).
        let group_roots = self.private_group_descendants(&edits, &root);
        for child in &group_roots {
            let (child_revision, child_changed) =
                edits.authority.restore_range(child, param, start, count);
            revision = revision.max(child_revision);
            changed |= child_changed;
        }
        if changed {
            edits.revision = edits.revision.saturating_add(1);
            // Display must be of the same generation as authority (as in the write path), else a
            // snapshot from another path right after the reset shows the line coming back.
            for target in std::iter::once(&root).chain(group_roots.iter()) {
                let view = self.compose_param_view_with(&host, &edits, target);
                edits.params.insert(target.clone(), view.params);
            }
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.param.restore",
                format_args!(
                    "[param] restore root={root} param={param} range=[{start}, {}) rev={revision}",
                    start + count
                ),
            );
        }
        drop(edits);
        if changed {
            self.notify_parameters_changed();
        }
        Ok(serde_json::json!({
            "ok": true,
            "changed": changed,
            "authority_revision": revision,
        }))
    }

    /// Plugin-local parameter undo placeholder: frontend state is driven by the history record;
    /// geometry / track history stays with the existing `TimelineHistory`.
    fn checkpoint_authority(&self, _checkpoint: bool) -> Result<(), String> {
        // Undo snapshots are `EditorSession::authority_history`'s job; the document revision is not
        // a parameter version and must not advance here (a drawn line would be judged a host model
        // change).
        Ok(())
    }

    /// Geometry identity of a clip: item GUID first, then region key, clip id last (`clip.id`
    /// migrates between `ara-region-{key}` and `ara-item-{guid}`, which would break the journal).
    fn geometry_key_for(
        clip: &hifishifter_kernel::state::Clip,
        region_items: &std::collections::HashMap<u64, String>,
    ) -> hifishifter_kernel::editor::param_geometry::GeometryKey {
        use hifishifter_kernel::editor::param_geometry::GeometryKey;
        if let Some(guid) = crate::editor::workspace::host_item_guid(&clip.id) {
            return GeometryKey::item(guid);
        }
        if let Some(key) = parse_region_key_from_clip_id(&clip.id) {
            if let Some(guid) = region_items.get(&key) {
                return GeometryKey::item(guid);
            }
            return GeometryKey::region(key);
        }
        GeometryKey::clip(&clip.id)
    }

    /// Geometry facts of this round's timeline. `complete` may be claimed only by a caller whose
    /// enumeration covered all regions of the document (model settle); a presentation-filtered
    /// view must pass `false`, else "not seen" is taken as "deleted" and the journal is cleared.
    pub(crate) fn geometry_frame(
        &self,
        timeline: &hifishifter_kernel::state::TimelineState,
        complete: bool,
    ) -> hifishifter_kernel::editor::param_geometry::GeometryFrame {
        use hifishifter_kernel::editor::param_geometry::{ClipGeometry, GeometryFrame};
        let region_items = self.region_items_snapshot();
        let clips = timeline
            .clips
            .iter()
            .filter_map(|clip| {
                let root = timeline.resolve_root_track_id(&clip.track_id)?;
                let key = Self::geometry_key_for(clip, &region_items);
                let mut geometry = ClipGeometry::from_clip(clip, &root, key);
                if geometry.source_id.is_empty() {
                    geometry.source_id = clip
                        .source_path()
                        .clone()
                        .unwrap_or_else(|| format!("identity:{}", clip.id));
                }
                Some(geometry)
            })
            .collect();
        GeometryFrame::new(clips, complete)
    }

    /// Run one transaction of this frame's host geometry against the journal; with locking off
    /// only the journal is updated. Takes a `GeometryFrame` (its `complete` is the only pruning
    /// criterion), not a bare array where "empty frame" looks like "all deleted".
    pub(crate) fn reconcile_parameter_geometry_locked(
        &self,
        frame: &hifishifter_kernel::editor::param_geometry::GeometryFrame,
        edits: &mut crate::state_channel::EditState,
    ) -> Result<hifishifter_kernel::editor::param_geometry::TransformReport, String> {
        use hifishifter_kernel::editor::param_geometry::apply_geometry_transaction;
        let locked = crate::settings_store::lock_param_lines();
        let mut journal = self.geometry_journal.lock_or_recover();
        let deltas = journal.diff(frame);
        // Diagnostics: geometry is the first scene of "lock not effective" reports; this reading
        // shows clips in the frame, in the journal and the deltas. Each delta carries both windows
        // (old and new facts) because "classified as a stretch" is not the answer, "which fact
        // made it so" is (see the design notes).
        if !deltas.is_empty() || frame.clips.is_empty() {
            let ops = deltas
                .iter()
                .map(|delta| {
                    use hifishifter_kernel::editor::param_geometry::GeometryOp;
                    let op = match delta.op {
                        GeometryOp::Move { .. } => "move",
                        GeometryOp::Stretch { .. } => "stretch",
                        GeometryOp::Copy { .. } => "copy",
                        GeometryOp::TrimOrNone => "trim",
                        GeometryOp::Replace => "replace",
                    };
                    let old = journal.entries().get(&delta.key);
                    let new = frame.clips.iter().find(|clip| clip.key == delta.key);
                    match (old, new) {
                        (Some(old), Some(new)) => format!(
                            "{}:{op}{{{} -> {}}}",
                            delta.key,
                            old.trace_facts(),
                            new.trace_facts()
                        ),
                        _ => format!("{}:{op}", delta.key),
                    }
                })
                .collect::<Vec<_>>()
                .join(",");
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.geom.trace",
                format_args!(
                    "[geom] clips={} complete={} incomplete_reason={} journal={} locked={locked} deltas=[{ops}]",
                    frame.clips.len(),
                    frame.complete,
                    frame.incomplete_reason.unwrap_or("none"),
                    journal.entries().len(),
                ),
            );
        }
        if !locked {
            journal.observe_only(frame);
            return Ok(Default::default());
        }
        let report = match apply_geometry_transaction(&mut edits.authority, &deltas) {
            Ok(report) => report,
            Err(error) => {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Error,
                    "ara.param.geometry-failed",
                    format_args!("[param] geometry transaction deferred: {error}"),
                );
                return Err(error);
            }
        };
        if report.affected_runs > 0 {
            // Advance only the edit generation. Derived display is recomposed by the caller on
            // its own timeline (this `timeline` may be another host view, and overwriting would
            // write host-new root ids into online authority).
            edits.revision = edits.revision.saturating_add(1);
        }
        if !report.is_empty() {
            // Geometry transactions also report through `param.mutate` (same key as user
            // writes), so "when and by whom was this curve changed" is one stream.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "param.mutate",
                format_args!(
                    "[param] mutate cause=geometry affected={} split={} cleared={} dropped={} \
                     deltas={} rev={}",
                    report.affected_runs,
                    report.split_runs,
                    report.cleared_runs,
                    report.dropped_frames,
                    report.applied_deltas,
                    edits.revision
                ),
            );
        }
        let epoch = journal.epoch();
        journal.commit(frame, epoch);
        *self.last_geometry_report.lock_or_recover() = Some(report.clone());
        Ok(report)
    }

    /// Produce a payload for an ARA 2 partial-archive filter (`storeObjectsToArchive` stores by
    /// object granularity, `ARAInterface.h:2979-2988`; without it the host gets `kARAFalse` and an
    /// incremental save loses the edit). `modifications == None` means all selected;
    /// `document_data` says whether document-level state (parameter table / groups / blank edits /
    /// per-clip private properties) is included.
    pub(crate) fn encode_partial(
        &self,
        modifications: Option<&std::collections::BTreeSet<String>>,
        document_data: bool,
    ) -> Result<Vec<u8>, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        if !self.model_settled.load(Ordering::Acquire) {
            // No same-filter snapshot exists for partial archives; the full cache is a safe
            // superset. Only without a cache return an empty payload (not a failure).
            if let Some(cached) = self.archive_cache.lock_or_recover().clone() {
                log::warn!(
                    "[ara] partial archive store uses the last full snapshot ({} byte(s)); \
                     the host graph is not ready",
                    cached.len()
                );
                return Ok(cached);
            }
            log::warn!(
                "[ara] partial archive store degraded to an empty payload; the host graph is \
                 not ready"
            );
            return Ok(Vec::new());
        }
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        if let Err(error) = edits.reconcile(&self.track_bindings.lock_or_recover()) {
            log::warn!("[ara] partial archive reconcile failed: {error}");
        }
        // Clone the whole state and then trim (starting from default would drop the selected
        // modifications' parameters too). Trim per root track: authority is root-scoped while
        // ARA selects by modification, so keep all curves of any root still serving a selected
        // modification; better one extra track than trimming user data by a guessed edge.
        let mut partial = edits.clone();
        let keep = self
            .track_bindings
            .lock_or_recover()
            .iter()
            .filter(|(_, members)| {
                members.iter().any(|(modification, _)| {
                    modifications.is_none_or(|wanted| wanted.contains(modification))
                })
            })
            .map(|(root, _)| root.clone())
            .collect::<std::collections::BTreeSet<_>>();
        partial.authority.retain_roots(&keep);
        partial
            .param_block_edits
            .retain(|root, _| keep.contains(root));
        if !document_data {
            // Document-level state not selected: leave it out so the restore side does not
            // overwrite it.
            partial.params.clear();
            partial.param_block_edits.clear();
            partial.tracks.clear();
            partial.bindings.clear();
            partial.fades.clear();
            partial.clip_local.clear();
            partial.groups = Default::default();
        }
        match partial.encode() {
            Ok(bytes) => Ok(bytes),
            Err(error) => {
                log::error!("[ara] partial archive store degraded to an empty payload: {error}");
                Ok(Vec::new())
            }
        }
    }

    /// Receive an ARA 2 partial-archive payload, remap `archive -> current` and stage it.
    pub(crate) fn restore_archive_partial(
        &self,
        bytes: &[u8],
        remap: &[(String, String)],
    ) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut restored = crate::state_channel::EditState::default();
        // Same rule as the whole restore: a decode failure must not make the host abort.
        if let Err(error) = restored.restore(bytes) {
            log::error!(
                "[ara] partial archive restore ignored: {error}; the host document restore \
                 continues without these edits"
            );
            return Ok(());
        }
        // Curves are not remapped per modification (see `restore_archive_with_remap`).
        let _ = &remap;
        self.pending_partial_restore
            .lock_or_recover()
            .push(restored);
        Ok(())
    }
    /// **Merge by key** the staged partial payloads into the edit authority (called at
    /// `prepare_renderers` settle); replacing would clear the unselected state.
    fn merge_partial_restores(&self) {
        let pending = self
            .pending_partial_restore
            .lock_or_recover()
            .drain(..)
            .collect::<Vec<_>>();
        if pending.is_empty() {
            return;
        }
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        for partial in pending {
            for (root, authority) in partial.authority.roots {
                edits.authority.roots.insert(root, authority);
            }
            edits.params.extend(partial.params);
            if !partial.groups.is_empty() {
                edits.groups = partial.groups;
            }
            edits.fades.extend(partial.fades);
            edits.clip_local.extend(partial.clip_local);
            edits.revision = edits.revision.saturating_add(1);
        }
    }

    /// Local patch (T8): take over this document controller's graph ledger (kept here so
    /// diagnostics need not hold the bridge type). Taken over once per controller; a rebind
    /// swaps in a new ledger and old readings expire.
    pub(crate) fn set_graph_ledger(
        &self,
        ledger: std::sync::Arc<ara2_bridge::plugin::GraphLedger>,
    ) {
        *self.graph_ledger.lock_or_recover() = Some(ledger);
    }

    pub(crate) fn graph_ledger(&self) -> Option<std::sync::Arc<ara2_bridge::plugin::GraphLedger>> {
        self.graph_ledger.lock_or_recover().clone()
    }
    /// Inject the ARA change-notification queue (called once by `runtime.rs` when building the
    /// plugin).
    pub(crate) fn set_update_emitter(&self, emitter: ara2_bridge::plugin::UpdateEmitter) {
        *self.update_emitter.lock_or_recover() = Some(emitter);
    }

    pub(crate) fn register_modification_handle(
        &self,
        persistent_id: &str,
        handle: ara2_bridge::core::RawHandle,
    ) {
        if persistent_id.is_empty() {
            return;
        }
        self.modification_ids
            .lock_or_recover()
            .insert(handle.identity(), persistent_id.to_owned());
        self.modification_handles
            .lock_or_recover()
            .insert(persistent_id.to_owned(), handle);
    }

    pub(crate) fn forget_modification_handle(&self, persistent_id: &str) {
        if let Some(handle) = self
            .modification_handles
            .lock_or_recover()
            .remove(persistent_id)
        {
            self.modification_ids
                .lock_or_recover()
                .remove(&handle.identity());
        }
    }

    pub(crate) fn modification_id_for_handle(
        &self,
        index: std::num::NonZeroU32,
        session: std::num::NonZeroU64,
    ) -> Option<String> {
        self.modification_ids
            .lock_or_recover()
            .get(&(index, session))
            .cloned()
    }

    /// **Parameters changed: tell the host the persistent state of these modifications changed.**
    /// Over-reporting is fine (notifications are idempotent and coalesced by the bridge's
    /// `UpdateTracker`, while a missed one loses data of an incremental-save host), so every
    /// registered handle is notified. The signal bits stay empty because pitch / formant / breath
    /// changes change the signal (`SIGNAL_REMAINS_UNCHANGED` must not be set).
    pub(crate) fn notify_parameters_changed(&self) {
        let emitter = self.update_emitter.lock_or_recover().clone();
        let Some(emitter) = emitter else {
            return;
        };
        let handles = self
            .modification_handles
            .lock_or_recover()
            .values()
            .copied()
            .collect::<Vec<_>>();
        let mut refused = 0_usize;
        for handle in handles {
            if emitter
                .mark_modification(
                    handle,
                    None,
                    ara2_bridge::core::ContentUpdateScopes::empty(),
                    ara2_bridge::plugin::UpdateOrigin::Application,
                )
                .is_err()
            {
                refused += 1;
            }
        }
        if refused > 0 {
            // The queue is in-process; a failure means "this handle is not of the current
            // session" (host swapped graph). Rate-limited trace; silent swallowing would leave
            // "the host did not save" unexplained.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.update.refused",
                format_args!(
                    "[ara] {refused} modification update notification(s) were refused by the queue; the host will not be told those objects changed"
                ),
            );
        }
        // Document-level private state (groups / blank edits / the authority itself) changed in
        // the same edit.
        emitter.mark_document(ara2_bridge::plugin::UpdateOrigin::Application);
    }

    /// Register the real controllerRef before the factory returns successfully; revoked on
    /// failure or destruction. Sweeps registrations of **dead documents** (the region identity
    /// table is process-wide and a previous document may leave ownerless keys), and asks each
    /// document for liveness because several documents can coexist; never clear the whole table.
    pub fn register(self: &Arc<Self>, key: usize) {
        self.controller.store(key, Ordering::Release);
        let mut table = controllers().lock_or_recover();
        let dead: Vec<usize> = table
            .iter()
            .filter(|(_, weak)| {
                weak.upgrade()
                    .is_none_or(|session| !session.alive.load(Ordering::Acquire))
            })
            .map(|(controller, _)| *controller)
            .collect();
        for controller in &dead {
            table.remove(controller);
        }
        if !dead.is_empty() {
            log::info!(
                "[ara] swept {} controller entrie(s) of dead document(s) before registering \
                 document {}",
                dead.len(),
                self.id
            );
        }
        // Sweep the region table by the same liveness judgement (`close()` already removed
        // closed documents from the controller table, so what is seen here is alive).
        let alive_ids: Vec<u64> = table
            .values()
            .filter_map(|weak| weak.upgrade())
            .filter(|session| session.alive.load(Ordering::Acquire))
            .map(|session| session.id)
            .collect();
        drop(table);
        crate::render::ownership::region_owners()
            .lock_or_recover()
            .retain_alive_documents(&|document| alive_ids.contains(&document));
        controllers()
            .lock_or_recover()
            .insert(key, Arc::downgrade(self));
    }

    /// Close the document synchronously; the renderer's native interface storage is kept but the
    /// permission for model operations is revoked.
    pub fn close(&self) {
        {
            let _transaction = self
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            if !self.alive.swap(false, Ordering::AcqRel) {
                return;
            }
            self.scope_revision.fetch_add(1, Ordering::AcqRel);
        }
        // Release the interleaved views with the document (whole-source copies, hundreds of MB of
        // the process budget). Marking the cache closed also prevents a render that already
        // passed its cancellation check from inserting a fresh window after this clear.
        self.interleaved.close();
        // Do not join while holding the transaction (the actor may be finishing a short one);
        // stop all editing/analysis first, then clear the host graph.
        self.host_undo.close();
        // Drop the undo journal with the document (each entry holds a document-level authority).
        self.param_history.lock_or_recover().clear();
        if let Some(Ok(editor)) = self.editor.get() {
            editor.close();
        }
        self.render_epoch.fetch_add(1, Ordering::AcqRel);
        self.playback.lock_or_recover().take();
        // Document closed means the model no longer settles: use the named entry so the writer
        // set stays enumerable (`scripts/checks/check-ready-writers.py` knows only those names).
        self.mark_model_unsettled();
        // T1: closing is also a render-permission revocation; keep the three false-setting points
        // consistent.
        self.note_content_change();
        // No host session is in progress after close (else the next `ensure_loaded` misjudges it
        // as a deferral).
        self.editing_session.store(false, Ordering::Release);
        let leases = {
            let mut renderers = self.renderers.lock_or_recover();
            self.alive.store(false, Ordering::Release);
            std::mem::take(&mut *renderers)
        };
        let mut controllers = controllers().lock_or_recover();
        let key = self.controller.load(Ordering::Acquire);
        if controllers
            .get(&key)
            .and_then(Weak::upgrade)
            .is_some_and(|current| current.id == self.id)
        {
            controllers.remove(&key);
        }
        drop(controllers);
        for renderer in leases {
            renderer.lease.destroy();
            if let Some(owner) = renderer.owner.upgrade() {
                owner.document_closed();
            }
            // The companion guard is released with the renderer; it must not keep borrowing the
            // controller about to be destroyed.
        }
        self.sequence_regions.lock_or_recover().clear();
        self.sequence_track_index.lock_or_recover().clear();
        self.regions.lock_or_recover().clear();
        // Take this document's clip ids before clearing: the formant generation table in the
        // kernel is process-wide, and clearing it whole would make another open project's
        // background rebuilds give up silently.
        let owned_clip_ids = self
            .clip_ids
            .lock_or_recover()
            .values()
            .cloned()
            .collect::<Vec<_>>();
        self.clip_ids.lock_or_recover().clear();
        Arc::make_mut(
            &mut *self
                .region_items
                .lock_or_recover_ranked(sync::LockRank::RegionItems),
        )
        .clear();
        // Grant / fact maps are released with the document (region destroy callbacks do not
        // reclaim them, so long sessions would leak entries on every split / move / paste).
        self.authorized_takes.lock_or_recover().clear();
        self.authorized_sources.lock_or_recover().clear();
        self.split_media_from.lock_or_recover().clear();
        self.source_failures.lock_or_recover().clear();
        self.source_states.lock_or_recover().clear();
        self.region_rejections.lock_or_recover().clear();
        self.pending_since.lock_or_recover().clear();
        self.skipped_regions.lock_or_recover().clear();
        Arc::make_mut(
            &mut *self
                .ui_tracks
                .lock_or_recover_ranked(sync::LockRank::UiTracks),
        )
        .clear();
        self.ui_known_tracks.lock_or_recover().clear();
        *self.ui_inventory_stamp.lock_or_recover() = None;
        *self.ui_inventory_sampled_at.lock_or_recover() = None;
        *self.render_facts.lock_or_recover() = Default::default();
        self.timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .take();
        self.track_bindings.lock_or_recover().clear();
        *self.edits.lock_or_recover_ranked(sync::LockRank::Edits) = Default::default();
        self.sources.lock_or_recover().clear();
        self.edit_sources.lock_or_recover().clear();
        self.media_facts.lock_or_recover().clear();
        *self.host_tempo_map.lock_or_recover() = None;
        *self.pending_archive_restore.lock_or_recover() = None;
        // Clear this document's entries of the process-wide `FORMANT_REBUILD_GENERATIONS` (grow
        // only, old clip ids never reappear after a project switch); leave other projects alone.
        hifishifter_kernel::formant_cache::forget_formant_rebuild_generations(
            owned_clip_ids.iter().map(String::as_str),
        );
    }

    /// The controller side keeps the lease independently, so the raw extension storage still
    /// lives when the companion is released first.
    pub fn attach(
        &self,
        owner: &Arc<ExtensionOwner>,
        lease: ExtensionControllerLease,
        companion: Option<CompanionControllerBinding<'static>>,
    ) -> Result<(), AraError> {
        let mut renderers = self.renderers.lock_or_recover();
        if !self.alive.load(Ordering::Acquire) {
            return Err(AraError::InvalidState("document is destroyed"));
        }
        renderers.push(RendererLease {
            lease,
            _companion: companion,
            owner: Arc::downgrade(owner),
        });
        self.ever_had_renderer.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn ever_had_renderer(&self) -> bool {
        self.ever_had_renderer.load(Ordering::Acquire)
    }

    /// Detach one owner's lease from this document (the document stays alive). Needed when the
    /// host reuses a processor and migrates an instance to a new document: only **this** owner's
    /// lease goes, never the whole document or other instances of it.
    pub(crate) fn detach_owner(&self, owner: &Arc<ExtensionOwner>) {
        let mut renderers = self.renderers.lock_or_recover();
        renderers.retain(|lease| {
            !lease
                .owner
                .upgrade()
                .is_some_and(|current| Arc::ptr_eq(&current, owner))
        });
    }

    /// **Mark every editor link of this document dirty** (the host marks the project "has unsaved
    /// changes" from it). A document-level fact: the block closes on the receipt thread, which has
    /// no "view" concept, and the list is the same table as `routing::flush_all_dirty`. Returns
    /// the count so the block-close reading shows how many links were marked.
    pub(crate) fn mark_host_dirty(&self) -> usize {
        crate::editor::routing::mark_document_dirty(self.id)
    }

    /// Declare "the project is dirty": **one** link, one atomic write, independent of block close.
    /// The real flush stays on the 20 ms heartbeat (`EditorLink::flush_dirty`); see the design
    /// notes.
    pub(crate) fn note_project_dirty(&self) -> usize {
        let marked = crate::editor::routing::mark_leader_dirty(self.id);
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "undo.project-dirty",
            (
                marked,
                self.edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .revision,
            ),
            || {
                format!(
                    "[undo] setDirty calls={marked} per gesture (leader link only, flushed by the heartbeat)"
                )
            },
        );
        marked
    }
    /// The model has **not** settled: the host's graph could not even be mapped into a usable
    /// timeline. The third legitimate writer of `model_settled` (called from the mapping-failure
    /// branch of `end_editing`, only when no timeline was ever published). Writers must stay
    /// enumerable (`scripts/checks/check-ready-writers.py` knows exactly three names), so never
    /// `store(false)` in place. See the design notes.
    pub(crate) fn mark_model_unsettled(&self) {
        self.model_settled.store(false, Ordering::Release);
    }

    /// The model thread refreshes all live renderers; any source / geometry / access change
    /// triggers re-preparation.
    pub fn prepare_renderers(&self) {
        let _startup_span = crate::startup::Span::new("ara.prepare_renderers", self.id, 0);
        // No blocking on the host thread (see `host_query_transaction`): skip this round, the
        // next tick comes again.
        let Some(_transaction) = self.host_query_transaction() else {
            // WP-6: leave a pending marker for the 20 ms tick and count the skip in the
            // `[render] deferred model-not-settled` ledger.
            self.model_settle_pending.store(true, Ordering::Release);
            crate::render::extension::note_render_deferred("model-not-settled");
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Debug,
                "lock.skipped.prepare-renderers",
                format_args!(
                    "[lock] skipped document.transaction for prepare_renderers on the host thread; this round is deferred"
                ),
            );
            return;
        };
        self.model_settle_pending.store(false, Ordering::Release);
        // T2: `ready` now means only "the model settled", not "input is usable" (the latter
        // cannot be judged: the host can grant 0 sources and everything "succeeds"). Do not
        // clear it by `input_verdict` here: that would turn "host has not given audio" into
        // "render permission revoked" and fail `ara_render_input` in every normal loading window.
        // The verdict's consumer is presentation (`ensure_loaded`, `decorate_host_audio`).
        self.model_settled.store(true, Ordering::Release);
        let owners = self
            .renderers
            .lock_or_recover()
            .iter()
            .filter_map(|lease| lease.owner.upgrade())
            .filter(|owner| !owner.is_closed())
            .collect::<Vec<_>>();
        // The ARA archive is merged by the **document**, not by some owner (the payload is
        // document-level; the old per-instance criterion left it pending forever, and the I3
        // guard then stopped all new edits from reaching disk). One entry:
        // `merge_archive_restore_locked` (candidates = the whole `track_bindings`); partial
        // archives merge first (by key), then the whole one.
        self.merge_partial_restores();
        // `_locked` because this function already holds `transaction` and the public entry takes
        // the same non-reentrant lock (a self-deadlock: "host unresponsive on reopen").
        match self.merge_archive_restore_locked() {
            Ok(true) => log::info!("[ara] document archive merged into the edit authority"),
            Ok(false) => {}
            Err(error) => log::warn!("[ara] document archive merge failed: {error}"),
        }

        // Rate-limit inside the per-owner loop: `owners` is **all** instances (53 measured) and a
        // systemic problem would print dozens at once; the key is shared with the other two sites.
        for owner in &owners {
            if let Err(error) = owner.merge_pending_restore(self) {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.instance-state-unresolved",
                    format_args!("[ara] instance state unresolved: {error}"),
                );
            }
        }
        // The authorized track-row cache is refreshed only here (the sole settle exit, holding
        // the transaction `workspace_timeline_locked` needs): before releasing it.
        self.refresh_workspace_tracks_locked();
        drop(_transaction);
        // B0: one reading after the settle (identical readings are not repeated), after the
        // transaction is released because `diag_line` takes several document locks.
        self.log_diag_if_changed();
        // The fan-out is O(1): only advance the generation; each instance refreshes its own
        // geometry on its `hfs-render-prepare` worker, deduplicated by generation (see
        // `ExtensionOwner::refresh_if_generation_changed`). See `generation_seq` in the notes.
        let generation = self.publish_generation();
        // The project dirty mark is declared here, not on the block-close path (see
        // `note_project_dirty`).
        self.note_project_dirty();
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "ara.model.generation",
            (generation, owners.len()),
            || {
                format!(
                    "[ara] model generation {generation} published to {} instance(s); each refreshes its own geometry",
                    owners.len()
                )
            },
        );
        // Must **never** wait here: the main callers (ARA `end_editing`, archive callbacks) enter
        // synchronously on the host thread, and waiting for the first snapshot stalls the host's
        // message pump (REAPER was judged `AppHangB1`). The notification itself does not wait.
        self.notify_render_input_changed(RenderDirtyReason::ModelSettled);
    }

    pub(crate) fn note_archive_restored(&self, bytes: usize) {
        self.archive_reading.lock_or_recover().restored_bytes = bytes;
    }

    pub(crate) fn note_archive_stored(&self, bytes: usize) {
        self.archive_reading.lock_or_recover().stored_bytes = bytes;
    }

    /// Record "this save handed back the **old payload**" (I3 branch). A count rather than only a
    /// log line: the only direct evidence of "edits cannot reach disk"; it separates "occasional"
    /// from "always" in the diagnostics bundle.
    pub(crate) fn note_archive_unmerged(&self, bytes: usize) {
        let mut reading = self.archive_reading.lock_or_recover();
        reading.unmerged_returns = reading.unmerged_returns.saturating_add(1);
        reading.stored_bytes = bytes;
    }

    pub(crate) fn note_edit_dropped(&self, reason: impl Into<String>) {
        let reason = reason.into();
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Error,
            "ara.edit.dropped",
            format_args!("[ara] edit not applied: {reason}"),
        );
        self.edit_health.lock_or_recover().drop_edit(reason);
    }

    pub(crate) fn edit_health_json(&self) -> serde_json::Value {
        self.edit_health.lock_or_recover().json()
    }

    pub(crate) fn note_archive_merged(&self) {
        self.archive_reading.lock_or_recover().merged_at_ms = Self::monotonic_ms();
    }

    /// Whether this payload was **already merged with the authority untouched since**: digest
    /// (same user data) plus watermark (nobody changed the online authority after the merge); see
    /// [`Self::last_merged`]. Both holding means merging again gives the same result (the merge is
    /// idempotent for itself).
    ///
    /// The second criterion is a watermark, not a digest of the online state (component state is
    /// trimmed per instance, so root sets would differ); see the design notes.
    pub(crate) fn payload_already_merged(&self, digest: u64) -> bool {
        let revision = self
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .revision;
        self.last_merged
            .lock_or_recover()
            .is_some_and(|(merged, at)| merged == digest && at == revision)
    }

    /// Record "this payload was just merged and the authority was at version `revision`". The
    /// revision is read **after** the merge (it advances it); unchanged at the next comparison
    /// means nobody touched the authority.
    pub(crate) fn note_payload_merged(&self, digest: u64) {
        let revision = self
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .revision;
        *self.last_merged.lock_or_recover() = Some((digest, revision));
    }

    pub(crate) fn archive_reading(&self) -> serde_json::Value {
        let pending = self.pending_archive_restore.lock_or_recover().is_some()
            || self
                .renderer_owners()
                .iter()
                .any(|owner| owner.has_pending_restore());
        let reason = self
            .pending_archive_restore
            .lock_or_recover()
            .as_ref()
            .map(|_| "document-payload-not-merged".to_owned())
            .or_else(|| {
                self.renderer_owners()
                    .iter()
                    .find_map(|owner| owner.restore_pending_reason())
            });
        self.archive_reading.lock_or_recover().json(pending, reason)
    }

    /// Merge an archive payload into the **document-level** edit authority (document-level, not
    /// per instance; the candidate set is the whole `track_bindings`; see the design notes).
    ///
    /// The caller must hold `transaction` (lock order `transaction -> edits -> timeline -> host
    /// facts`).
    pub(crate) fn merge_restore_locked(
        &self,
        saved: &crate::state_channel::EditState,
        host: &hifishifter_kernel::state::TimelineState,
        bindings: &crate::state_channel::TrackBindings,
    ) -> Result<RestoreMerge, String> {
        let mut restored = saved.clone();
        // T18: an identity mismatch is "still waiting", not "failed": `reconcile` is strict (an
        // old track without a unique identity in the new graph is `Err`; guessing would attach
        // parameters to someone else's track), but a mismatch has two opposite causes: a broken
        // archive (real failure) or a host graph not grown yet (keep waiting).
        if let Err(error) = restored.reconcile(bindings) {
            match crate::render::extension::ExtensionOwner::classify_restore_identity_error(&error)
            {
                crate::render::extension::RestoreIdentityVerdict::AwaitingHostGraph => {
                    return Ok(RestoreMerge::Waiting(format!(
                        "host-graph-not-rebuilt: {error}"
                    )))
                }
                crate::render::extension::RestoreIdentityVerdict::Fatal => return Err(error),
            }
        }
        // Restore no longer goes through the atlas: parameter edits have one representation
        // (`authority`) and display is composed afterwards by `compose_param_view_with` (see the
        // end of this function). The baseline cache in the archive is not edit truth but the
        // "original values" source of the first cold-restore render; without installing it here the
        // compose below would see an empty host timeline and lack `pitch_orig` (the renderer would
        // take the user curve as "no source F0" and pass the original through). Only roots missing
        // in the document are filled; an already published online baseline always wins.
        for (root, params) in &restored.params {
            if self.baseline_is_ready(root) {
                continue;
            }
            let mut baseline =
                hifishifter_kernel::editor::param_authority::RootBaseline::from_params(params);
            // Seed the layout key too: otherwise `baseline_needs_rebuild` is always true and
            // `baseline_for` retries a rebuild from the still-cold cache every frame.
            baseline.layout_key =
                Some(hifishifter_kernel::pitch_analysis::build_root_pitch_layout_key(host, root));
            baseline.content_key = params.pitch_orig_key.clone();
            if baseline.is_ready() {
                self.publish_baseline(root, baseline);
            }
        }
        // The client is the restored timeline: `merge` takes track/clip settings and display
        // caches from it; curve truth is in the `authority` merge below.
        let mut client = host.clone();
        restored.apply(&mut client);
        let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        let mut merged = edits.merge(host, &client, edits.revision)?;
        merged.groups = restored.groups.clone();
        let clip_ids = host
            .clips
            .iter()
            .map(|clip| clip.id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        // G5: the authority-side merge is not always an overwrite: online state empty (cold
        // start) installs the whole payload; arrival inside an edit session (undo/redo) overwrites;
        // anything else (an old payload handed back) fills missing keys only. G5-2: a host
        // replay is authoritative too (`arrived_in_host_replay` is judged in `restore_state`);
        // without it a native Ctrl+Z would fall into the "fill only" branch and do nothing.
        let authoritative = !restored.from_archive
            || edits.is_pristine()
            || restored.arrived_in_edit_session
            || restored.arrived_in_host_replay
            || self.authoritative_restore();
        if authoritative && restored.arrived_in_host_replay && !edits.is_pristine() {
            // Direction reading only: undo moves authority back and redo forward, both must
            // overwrite, so direction is not a criterion (a "revision must get smaller" assertion
            // would veto redo). The real criteria are judged in `restore_state`.
            log::info!(
                "[param] host replay: live revision={} payload revision={} roots={} (applied as authority)",
                edits.revision,
                restored.revision,
                restored.authority.roots.len()
            );
        }
        // The single authority merge: cold start / undo / replay overwrite, the rest only fill
        // roots absent online. The overwrite is a whole replacement **narrowed to the payload's
        // scope** (declared by the caller through `bindings`; roots the payload mentions are
        // included); roots outside the scope are never touched. See the design notes.
        let scope: std::collections::BTreeSet<String> = bindings
            .keys()
            .chain(restored.params.keys())
            .chain(restored.authority.roots.keys())
            .chain(restored.param_block_edits.keys())
            .cloned()
            .collect();
        let mut kept_live_roots = 0_usize;
        if authoritative {
            merged
                .authority
                .roots
                .retain(|root, _| !scope.contains(root));
            merged
                .authority
                .roots
                .extend(restored.authority.roots.clone());
        } else {
            for (root, authority) in restored.authority.roots.clone() {
                // One lookup instead of two (`contains_key` + `insert` compares string keys twice).
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    merged.authority.roots.entry(root)
                {
                    slot.insert(authority);
                } else {
                    kept_live_roots += 1;
                }
            }
        }
        // The syllable cache is a **rebuildable derived cache**, not authority: inherited whole
        // only on cold restore / undo; an ordinary old payload only fills missing clips/takes.
        if authoritative {
            merged.take_syllables = restored.take_syllables.clone();
        } else {
            for (key, analysis) in &restored.take_syllables {
                merged
                    .take_syllables
                    .entry(key.clone())
                    .or_insert_with(|| analysis.clone());
            }
        }
        merged.validate_take_syllables()?;
        // Parameter blocks follow the authority's semantics: authoritative payloads take over
        // whole (else undoing the first block creation fails), others fill missing roots.
        if authoritative {
            merged
                .param_block_edits
                .retain(|root, _| !scope.contains(root));
            merged
                .param_block_edits
                .extend(restored.param_block_edits.clone());
        } else {
            for (root, edits) in &restored.param_block_edits {
                if !merged.param_block_edits.contains_key(root) {
                    merged.param_block_edits.insert(root.clone(), edits.clone());
                }
            }
        }
        if kept_live_roots > 0 {
            log::info!(
                "[param] restore kept {kept_live_roots} live root(s); stale payload only filled missing roots"
            );
        }
        let items = self.fade_items_locked(&clip_ids);
        if !merged.fades.is_empty() && items.is_empty() && !clip_ids.is_empty() {
            // Fade ownership metadata needs the host geometry refresh; a retryable deferral.
            return Ok(RestoreMerge::Waiting("fade-metadata-pending".into()));
        }
        merged.fades.retain(|item, _| !items.contains(item));
        merged.fades.extend(restored.fades);
        merged.reconcile(&self.track_bindings.lock_or_recover())?;
        merged.authority.sanitize();
        // Display after a restore must be composed from authority at once (not from the payload's
        // empty params), only for roots **in scope**: composition is an O(project frames)
        // allocation, and out-of-scope roots would just yield byte-identical arrays (52 wasted
        // per instance fan-out; the field log had 93 `[param] host replay` lines).
        let mut recomposed = 0_usize;
        for root in host
            .tracks
            .iter()
            .filter(|track| track.parent_id.is_none())
            .map(|track| track.id.clone())
            .filter(|root| scope.contains(root))
            .collect::<Vec<_>>()
        {
            #[cfg(test)]
            {
                note_recomposed_root(&root);
            }
            let view = self.compose_param_view_with(host, &merged, &root);
            merged.params.insert(root, view.params);
            recomposed += 1;
        }
        // Reading: how much this replay actually moved (`scope` = declared range, `recomposed` =
        // roots really recomposed).
        if authoritative && restored.arrived_in_host_replay {
            log::info!(
                "[param] host replay applied: scope={} of {} top-level root(s), recomposed={recomposed}",
                scope.len(),
                host.tracks
                    .iter()
                    .filter(|track| track.parent_id.is_none())
                    .count()
            );
        }
        *edits = merged;
        // The restore replaced the parameter authority: old render snapshots no longer represent
        // user data, so the prepare queue must recompute.
        self.render_epoch.fetch_add(1, Ordering::AcqRel);
        Ok(RestoreMerge::Merged)
    }

    /// Shape of the merge criterion's inputs (see [`Self::archive_merge_input_stamp`]): the
    /// revision, the binding graph with member detail and the host timeline (the archive itself
    /// does not move while pending). Member detail, not just length: `pick_binding` matches
    /// (modification, source) pairs, and a source swap keeps the length.
    fn archive_merge_stamp(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.revision.load(Ordering::Acquire).hash(&mut hasher);
        for (root, members) in self.track_bindings.lock_or_recover().iter() {
            root.hash(&mut hasher);
            members.hash(&mut hasher);
        }
        self.timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .as_ref()
            .map_or(0, |timeline| timeline.clips.len())
            .hash(&mut hasher);
        hasher.finish()
    }

    /// Try to merge the **document-level** ARA archive payload (idempotent, takes its own
    /// transaction because two of its four trigger points are outside the document transaction).
    pub(crate) fn merge_archive_restore(&self) -> Result<bool, String> {
        // No blocking on the host thread (see `host_query_transaction`); leave it for the next
        // tick (it has a 1 s backoff anyway).
        let Some(_transaction) = self.host_query_transaction() else {
            return Ok(false);
        };
        self.merge_archive_restore_locked()
    }

    pub(crate) fn merge_archive_restore_locked(&self) -> Result<bool, String> {
        // Backoff: this is retried on workspace snapshots (33-400 ms); without it an O(curves)
        // rebind would run every frame while the host graph is not grown.
        const RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
        if !self.model_settled.load(Ordering::Acquire) {
            return Ok(false);
        }
        if self.pending_archive_restore.lock_or_recover().is_none() {
            return Ok(false);
        }
        {
            let now = std::time::Instant::now();
            // Changed inputs skip the backoff (see `archive_merge_input_stamp`).
            let stamp = self.archive_merge_stamp();
            let mut last = self.archive_merge_input_stamp.lock_or_recover();
            let mut next = self.archive_merge_next_attempt.lock_or_recover();
            if !archive_merge_due(now, *next, *last, stamp) {
                return Ok(false);
            }
            *last = Some(stamp);
            *next = Some(now + RETRY_INTERVAL);
        }
        let Some(saved) = self.pending_archive_restore.lock_or_recover().take() else {
            return Ok(false);
        };
        let Some(host) = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone()
        else {
            *self.pending_archive_restore.lock_or_recover() = Some(saved);
            return Ok(false);
        };
        let bindings = self.track_bindings.lock_or_recover().clone();
        let outcome = self.merge_restore_locked(&saved, &host, &bindings);
        match outcome {
            Ok(RestoreMerge::Merged) => {
                self.note_archive_merged();
                if let Some(digest) = saved.user_data_digest() {
                    // Shares the watermark with the component-state channel: the component state
                    // the host often re-delivers right after a restore must not merge again.
                    self.note_payload_merged(digest);
                }
                // Re-project once after the merge (views are rebuilt only when geometry changes);
                // else the first frame after reopening shows no curves.
                let mut edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
                let mut host = host;
                if let Err(error) = self.resync_parameter_view_locked(&mut edits, &mut host) {
                    log::warn!("[ara] parameter view resync after archive merge failed: {error}");
                }
                drop(edits);
                *self.archive_merge_next_attempt.lock_or_recover() = None;
                *self.archive_merge_input_stamp.lock_or_recover() = None;
                Ok(true)
            }
            Ok(RestoreMerge::Waiting(reason)) => {
                *self.pending_archive_restore.lock_or_recover() = Some(saved);
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.archive.merge-waiting",
                    format_args!("[ara] archive payload is held: {reason}"),
                );
                Ok(false)
            }
            Err(error) => {
                *self.pending_archive_restore.lock_or_recover() = Some(saved);
                Err(error)
            }
        }
    }

    /// Whether an **unmerged** persistent payload remains (document archive or any instance's
    /// component state). The archive path asks it: while one is pending, `edits` is not the
    /// user's data and `store_document` must hand the host's own payload back.
    pub(crate) fn has_unmerged_restore(&self) -> bool {
        if self.pending_archive_restore.lock_or_recover().is_some() {
            return true;
        }
        self.renderer_owners()
            .iter()
            .any(|owner| owner.has_pending_restore())
    }
    /// The edit authority is shared within one ARA document; output stays isolated per renderer
    /// assignment.
    pub fn renderer_owners(&self) -> Vec<Arc<ExtensionOwner>> {
        self.renderers
            .lock_or_recover()
            .iter()
            .filter_map(|lease| lease.owner.upgrade())
            .filter(|owner| !owner.is_closed())
            .collect()
    }

    /// Push the document-level fact "does any instance hold the playback role" to every instance
    /// and report a reading. Pushed (not queried) because `is_editor_only()` runs on the **audio
    /// thread** and can read only one atomic; called when binding completes and when assignment
    /// changes (the only two moments the role set can change). See the design notes.
    pub(crate) fn report_playback_ownership(&self) {
        let owners = self.renderer_owners();
        if owners.is_empty() {
            return;
        }
        let covered = owners.iter().any(|owner| owner.has_playback_role());
        if covered {
            for owner in &owners {
                owner.set_playback_covered(true);
            }
            return;
        }
        // No instance holds the playback role: promote an editor instance that **already has a
        // prepared snapshot**, never the first one (an unprepared instance would publish zeros
        // and widen silence). See the design notes.
        let promoted = owners.iter().find(|owner| owner.has_prepared_snapshot());
        if let Some(promoted) = promoted {
            for owner in &owners {
                owner.set_playback_covered(false);
            }
            promoted.set_playback_covered(false);
            promoted.promote_to_renderer();
        } else {
            // Nobody can sound: do not take over rendering. Passing the host's original sound
            // through beats publishing zeros (see the design notes); the path runs again once a
            // playback instance appears or one finishes a prepare.
            for owner in &owners {
                owner.set_playback_covered(true);
            }
        }
        // Rate-limited (binding and assignment can fire repeatedly). The line carries every
        // instance's writer_id and role bits (1 = playback, 2 = editor, 4 = view, 3 = both) since
        // role assignment is the first clue for "edits are inaudible".
        // INFO first, WARN only after 5 s: at the first binding the host has not assigned the
        // playback role yet and "no renderer yet" is a normal transition.
        static FIRST_UNASSIGNED: std::sync::OnceLock<std::time::Instant> =
            std::sync::OnceLock::new();
        let first = *FIRST_UNASSIGNED.get_or_init(std::time::Instant::now);
        let level = if first.elapsed() >= std::time::Duration::from_secs(5) {
            log::Level::Warn
        } else {
            log::Level::Info
        };
        hifishifter_kernel::log_limiter::emit_limited_key(
            level,
            "ara.playback.no-renderer",
            format_args!(
                "[ara] playback ownership: {} live renderer instance(s) but NONE holds the \
                 playback role and none has a prepared snapshot (writers/roles: {:?}); audio \
                 passes through the host until a playback instance appears. If this host meant \
                 to provide a playback renderer, its role assignment is the thing to check",
                owners.len(),
                owners
                    .iter()
                    .map(|owner| (owner.writer_id(), owner.roles_bits()))
                    .collect::<Vec<_>>()
            ),
        );
    }

    /// Diagnostic snapshot of the playback renderers (diagnostics bundle): busy / error /
    /// prepared version only, since the bundle can be exported at any time and per-output range
    /// readings would need a full snapshot.
    pub fn renderer_diagnostics(&self) -> serde_json::Value {
        let renderers = self
            .renderer_owners()
            .into_iter()
            .filter(|owner| owner.renders_playback())
            .map(|owner| {
                let (busy, error) = owner.local_preparation_state();
                serde_json::json!({
                    "busy": busy,
                    "error": error,
                    "prepared": owner.prepared_snapshot(),
                    // Whether the host still reads our output (first thing to rule out for "no
                    // sound after editing"; bypassed means rendering was skipped on purpose).
                    "host_bypass": owner.host_bypass().as_str(),
                    // Reading age: `Unknown` (host lacks this API family) differs from "not
                    // sampled for long" (no sampling opportunity found).
                    "host_bypass_age_ms": owner.host_bypass_age().map(|age| age.as_millis() as u64),
                    // Age of the definite reading (`None` = never read); together with the above
                    // it separates "never sampled" from "sampled but not read".
                    "host_bypass_verdict_age_ms": owner
                        .host_bypass_verdict_age()
                        .map(|age| age.as_millis() as u64),
                    // Whether this vote counts (definite + fresh); the render gate's criterion.
                    "host_bypass_vote": owner.fresh_host_bypass().map(|verdict| verdict.as_str()),
                    // Which chain this instance sits on (`track-fx` / `take-fx` / `unbound`);
                    // the bypass reading, inventory span and capability bits derive from it.
                    "host_placement": owner.host_placement().as_str(),
                })
            })
            .collect::<Vec<_>>();
        let placements = self
            .renderer_owners()
            .into_iter()
            .map(|owner| owner.host_placement().as_str())
            .collect::<Vec<_>>();
        serde_json::json!({
            "renderers": renderers,
            // Placement of each live instance (order unrelated to `renderers`; overview only).
            "placements": placements,
            // The document-level gate (equals `combine(renderers[].host_bypass_vote)`): shows at a
            // glance whether nobody voted or someone voted `active`.
            "bypass_verdict": self.host_bypass().as_str(),
            // Generation of each assembly input (see `assembly_consumed`): shows who has not
            // caught up.
            "assembly_inputs": {
                "ui_tracks_stamp": self.ui_tracks_stamp.load(Ordering::Acquire),
                "region_rows_stamp": self.region_rows_stamp.load(Ordering::Acquire),
                "consumed": self.assembly_consumed.lock_or_recover().map(|(items, regions)| {
                    serde_json::json!({ "ui_tracks_stamp": items, "region_rows_stamp": regions })
                }),
                "deferred": self.assembly_deferred_since.lock_or_recover().is_some(),
                "unbound": self.assembly_unbound.lock_or_recover().len(),
            },
        })
    }

    /// Record "the host side changed and the render permission was revoked". A shared helper for
    /// the three false-setting points (`close` / `clear_renderers` / `revoke_snapshots`); see
    /// `last_content_change` and the design notes.
    fn note_content_change(&self) {
        *self.last_content_change.lock_or_recover() = Some(std::time::Instant::now());
    }

    /// Process-wide monotonic milliseconds; 0 is reserved for "no event". An integer (not
    /// `Instant` + `Mutex`) because these times are read on the **audio thread**
    /// (`request_settle_if_overdue` is called from `process`): lock-free, enough for seconds-level
    /// grace periods.
    fn monotonic_ms() -> u64 {
        static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let epoch = EPOCH.get_or_init(std::time::Instant::now);
        // +1 so "just happened" never equals the 0 sentinel.
        (epoch.elapsed().as_millis() as u64).saturating_add(1)
    }

    pub(crate) fn note_editing_started(&self) {
        self.editing_session.store(true, Ordering::Release);
        self.editing_since_ms
            .store(Self::monotonic_ms(), Ordering::Release);
    }

    pub(crate) fn note_editing_finished(&self) {
        self.editing_session.store(false, Ordering::Release);
        self.editing_since_ms.store(0, Ordering::Release);
    }

    /// Record "the model became dirty" (only the first time is stored; later dirtying does not
    /// postpone the deadline).
    pub(crate) fn note_model_dirty(&self) {
        let now = Self::monotonic_ms();
        let _ =
            self.model_dirty_since_ms
                .compare_exchange(0, now, Ordering::AcqRel, Ordering::Relaxed);
    }

    pub(crate) fn note_model_clean(&self) {
        self.model_dirty_since_ms.store(0, Ordering::Release);
    }

    /// Count one ARA model callback (`beginEditing` / `endEditing` / region callbacks). Counted on
    /// the document because the coalescing rate is a **document-level** conclusion.
    pub(crate) fn note_model_callback(&self) {
        self.model_callbacks.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn take_model_callbacks(&self) -> u64 {
        self.model_callbacks.swap(0, Ordering::AcqRel)
    }

    pub(crate) fn bump_model_round(&self) -> u64 {
        self.model_rounds.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Document-level retry tick: wake instances whose backoff is due. Retries cannot depend on
    /// host callbacks (a still project sends none), so the 20 ms view timer driven by the
    /// **leader** instance (see `refresh_host_transport_tick`) is the only tick that always runs.
    /// Cost: one atomic read per instance; no host call, lock, allocation or formatting (it runs
    /// every 20 ms in steady state).
    pub(crate) fn service_render_retries(&self) {
        // WP-6: retry a model settle blocked by the lock on the host thread; if it cannot get the
        // transaction `prepare_renderers` sets the pending marker again.
        if self.model_settle_pending.swap(false, Ordering::AcqRel) {
            self.prepare_renderers();
        }
        let now = crate::render::extension::monotonic_ms();
        for owner in self.renderer_owners() {
            owner.retry_if_due(now);
        }
        crate::render::extension::flush_render_reason_totals();
    }

    pub(crate) fn reset_model_rounds(&self) {
        self.model_rounds.store(0, Ordering::Release);
    }

    fn workspace_tracks_stamp(&self) -> WorkspaceTracksStamp {
        (
            self.revision.load(Ordering::Acquire),
            self.region_rows_stamp.load(Ordering::Acquire),
            self.ui_geometry_revision.load(Ordering::Acquire),
            self.ui_tracks_stamp.load(Ordering::Acquire),
        )
    }

    /// Authorized track rows (O(1) on a cache hit). Returns `Option` instead of recomputing: the
    /// caller (`ara_render_input`) is inside the transaction and `Mutex` is not reentrant, so
    /// "none" sends it down its original (slow but correct) path.
    pub(crate) fn workspace_tracks(&self) -> Option<std::sync::Arc<Vec<Track>>> {
        let stamp = self.workspace_tracks_stamp();
        let cache = self.workspace_tracks.lock_or_recover();
        match cache.as_ref() {
            Some((known, tracks)) if *known == stamp => Some(tracks.clone()),
            _ => None,
        }
    }

    /// Recompute and cache the authorized track rows. **The caller must hold
    /// `document.transaction`.** On failure the old value is kept (the timeline may not be
    /// published yet; clearing would force a whole-workspace rebuild in the costliest round).
    pub(crate) fn refresh_workspace_tracks_locked(&self) {
        // Take the stamp before computing (the reverse would record a change during the
        // computation as "already reflected" and lose it); the worst case is one extra compute.
        let stamp = self.workspace_tracks_stamp();
        let Ok(timeline) = self.workspace_timeline_locked() else {
            return;
        };
        *self.workspace_tracks.lock_or_recover() =
            Some((stamp, std::sync::Arc::new(timeline.tracks)));
    }

    /// The document settled once: record a generation for each instance. **O(instances) atomic
    /// writes, zero host calls.** Invariant I-12: a document-level event costs one atomic write per
    /// instance; no geometry solving, inventory enumeration, host access or string formatting here.
    /// Whoever needs the new generation fetches it on their own thread, deduplicated by generation
    /// (see `ExtensionOwner::refresh_if_generation_changed`).
    pub(crate) fn publish_generation(&self) -> u64 {
        let generation = self.generation_seq.fetch_add(1, Ordering::AcqRel) + 1;
        for owner in self.renderer_owners() {
            owner.note_document_generation(generation);
        }
        generation
    }

    pub(crate) fn model_dirty_elapsed(&self) -> Option<std::time::Duration> {
        let since = self.model_dirty_since_ms.load(Ordering::Acquire);
        (since != 0).then(|| Self::elapsed_since(since))
    }

    pub(crate) fn editing_elapsed(&self) -> Option<std::time::Duration> {
        let since = self.editing_since_ms.load(Ordering::Acquire);
        (since != 0).then(|| Self::elapsed_since(since))
    }

    /// Sentinel of the monotonic-millisecond difference: `u64::MAX` means "start backdated to
    /// infinity" (tests only).
    const BACKDATED: u64 = u64::MAX;

    /// Time elapsed since a start; `BACKDATED` counts as far beyond any grace period.
    fn elapsed_since(since: u64) -> std::time::Duration {
        if since == Self::BACKDATED {
            // Larger than any grace period but still finite (callers may add to it).
            return std::time::Duration::from_secs(86_400);
        }
        std::time::Duration::from_millis(Self::monotonic_ms().saturating_sub(since))
    }

    pub(crate) fn note_readiness(&self, readiness: InputReadiness) {
        *self.readiness.lock_or_recover() = Some(readiness);
    }

    pub(crate) fn readiness(&self) -> Option<InputReadiness> {
        *self.readiness.lock_or_recover()
    }

    /// Current verdict; `None` means "unknown" and callers behave as before.
    pub(crate) fn input_verdict(&self) -> Option<InputVerdict> {
        self.readiness().map(|readiness| readiness.verdict)
    }

    /// **T6: turn "stuck" into a self-describing reading** (each silent early exit becomes a named
    /// number). Printed only when `verdict != Ready`, rate-limited by the caller.
    pub(crate) fn stuck_report(&self) -> String {
        let readiness = self.readiness();
        let scope_regions = self.sequence_regions.lock_or_recover().len();
        let assignments = self.renderer_owners().len();
        let ui_tracks = self.ui_tracks_snapshot().len();
        let region_items = self.region_items_snapshot().len();
        let editing = self.editing_elapsed().map(|elapsed| elapsed.as_millis());
        // T11: the graph ledger joins this line ("the host sent no graph" vs "we rejected the
        // graph" would otherwise look the same).
        let graph = self
            .graph_ledger
            .lock_or_recover()
            .as_ref()
            .map(|ledger| ledger.summary());
        // T-B0-3: read-cursor seam reading (block level, not on the audio thread).
        let seam = self
            .renderer_owners()
            .first()
            .map(|owner| owner.seam_summary())
            .unwrap_or_else(|| "seam=none".to_owned());
        format!(
            "doc={} {} settled={} editing={:?} dirty={:?} sequences={} renderers={} \
             ui_tracks={} region_items={} {} {}",
            self.id,
            readiness.map_or_else(|| "verdict=unknown".to_owned(), |r| r.summary()),
            self.model_settled.load(Ordering::Acquire),
            editing,
            self.model_dirty_elapsed()
                .map(|elapsed| elapsed.as_millis()),
            scope_regions,
            assignments,
            ui_tracks,
            region_items,
            graph.unwrap_or_else(|| "graph=unbound".to_owned()),
            seam,
        ) + "\n"
            + &self.diag_line()
    }

    /// One copyable diagnostic line: "why does this clip have no audio" split into countable
    /// integers along the chain regions -> items -> authorized -> pcm -> clips_src (all plain
    /// counts, comparable between runs); how to read each break is in the design notes.
    pub(crate) fn diag_line(&self) -> String {
        let regions = self.regions.lock_or_recover().len();
        let items = self.region_items_snapshot().len();
        let authorized = self.authorized_takes.lock_or_recover().len();
        let pcm = self.edit_sources.lock_or_recover().len();
        let facts = self.media_facts.lock_or_recover().len();
        let (published, failed) = {
            let states = self.source_states.lock_or_recover();
            (
                states
                    .values()
                    .filter(|state| **state == SourceState::Published)
                    .count(),
                states
                    .values()
                    .filter(|state| **state == SourceState::Failed)
                    .count(),
            )
        };
        let (clips, clips_src) = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let clips = timeline.as_ref().map_or(0, |timeline| timeline.clips.len());
            let with_source = timeline.as_ref().map_or(0, |timeline| {
                timeline
                    .clips
                    .iter()
                    .filter(|clip| clip.source_path().is_some())
                    .count()
            });
            (clips, with_source)
        };
        // T-S2-7: `dupes` is a presentation-layer reading (duplicate clips collapsed by the last
        // `present_host_inventory`; the render timeline only ever holds one).
        let dupes = self.presentation_dupes.load(Ordering::Acquire);
        // `dirty` reads the "notify, do not wait" discipline: it should return to zero in steady
        // state; permanently non-zero means "notified but nobody computes" (queue dead / version
        // gate never matching).
        let owners = self.renderer_owners();
        let dirty = owners.iter().filter(|owner| owner.render_dirty()).count();
        // Interleaved-view reading: how many bytes the cache holds (direct evidence of who eats
        // the budget).
        let (interleaved_count, interleaved_bytes) = self.interleaved.readout();
        // Admission reading: `active/ceiling` = how many whole-span syntheses run at once (the
        // only bound decided by us in a chain whose concurrency the host decides).
        let admission = crate::render::admission::global_admission();
        let admission_readout = format!("{}/{}", admission.active(), admission.ceiling());
        // A histogram by reason, not "the first dirty instance's reason" (53 instances can have 53
        // reasons; see `RenderDirtyReason::name_of_code` for why names and not codes).
        let dirty_reason = {
            let mut counts: Vec<(u8, usize)> = Vec::new();
            for owner in owners.iter().filter(|owner| owner.render_dirty()) {
                let code = owner.render_dirty_reason();
                match counts.iter_mut().find(|(seen, _)| *seen == code) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((code, 1)),
                }
            }
            counts.sort_by_key(|(code, _)| *code);
            if counts.is_empty() {
                "none".to_owned()
            } else {
                counts
                    .iter()
                    .map(|(code, count)| {
                        format!(
                            "{}:{count}",
                            crate::render::extension::RenderDirtyReason::name_of_code(*code)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            }
        };
        format!(
            "[hfs] diag v1 ara{{regions={regions} items={items} authorized={authorized} \
pcm={pcm} facts={facts} published={published} failed={failed} clips={clips} \
clips_src={clips_src} dupes={dupes} interleaved={interleaved_count}/{interleaved_bytes}B \
 admission={admission_readout} dirty={dirty}/{instances} dirty_reason={dirty_reason}}}",
            instances = owners.len()
        )
    }

    /// Print the diagnostic reading when it changes (identical readings are not repeated; it runs
    /// at every settle).
    pub(crate) fn log_diag_if_changed(&self) {
        // Union of change and time: print on change at once, otherwise every 10 s (change-only
        // dedup leaves steady-state sessions without any diag line).
        const DIAG_REPEAT: std::time::Duration = std::time::Duration::from_secs(10);
        let line = self.diag_line();
        let mut last = self.last_diag.lock_or_recover();
        if let Some((previous, at)) = last.as_ref() {
            if previous == &line && at.elapsed() < DIAG_REPEAT {
                return;
            }
        }
        *last = Some((line.clone(), std::time::Instant::now()));
        log::info!("{line}");
    }

    /// Test only: backdate both deadline starts to "long overdue" (equivalent to a host stuck for
    /// 30 s, without a `sleep`).
    #[cfg(test)]
    pub(crate) fn backdate_settle(&self) {
        for slot in [&self.editing_since_ms, &self.model_dirty_since_ms] {
            if slot.load(Ordering::Acquire) != 0 {
                slot.store(Self::BACKDATED, Ordering::Release);
            }
        }
    }

    /// **T23: give the three "host stops calling back" dead ends a plugin-side exit.** `ready`
    /// returns to true only through four host-owned entries; this sets two atomics that the
    /// controller consumes at the entry of the **next callback of any kind** (the bridge's
    /// `PluginRuntime` is not `Send`/`Sync`). Idempotent, callable on the audio thread. If the host
    /// never calls back at all, the fallback is the VST3 `getState` / `setActive`. See the design
    /// notes.
    pub fn request_settle_if_overdue(&self) {
        if self
            .editing_elapsed()
            .is_some_and(|elapsed| elapsed >= FORCED_EDIT_CLOSE_GRACE)
        {
            self.forced_edit_close.store(true, Ordering::Release);
        }
        if self
            .model_dirty_elapsed()
            .is_some_and(|elapsed| elapsed >= EDIT_SETTLE_GRACE)
        {
            self.forced_model_flush.store(true, Ordering::Release);
        }
    }

    /// Register a host **structural change**: only sets flags, **no** O(n) work. The only thing
    /// per-item callbacks may do (see [`StructureChange`]); takes no lock (it is called
    /// synchronously on the host main thread), callable from any thread at any time.
    pub(crate) fn note_structure_change(&self, change: StructureChange) {
        self.structure.note(change);
    }

    /// Register "the model settle was blocked by a lock on the host thread" (WP-6); O(1), no lock.
    pub(crate) fn note_model_settle_pending(&self) {
        self.model_settle_pending.store(true, Ordering::Release);
    }

    /// Register "the host asked for a resync" (`setActive` etc.); merged into one by the structure
    /// settle.
    pub(crate) fn note_host_resync_pending(&self) {
        self.pending_host_resync.store(true, Ordering::Release);
    }

    pub(crate) fn take_host_resync_pending(&self) -> bool {
        self.pending_host_resync.swap(false, Ordering::AcqRel)
    }

    /// Register "content changed" with **no** O(n) work. ARA region callbacks must use this path
    /// (see `pending_content_invalidation` in the notes).
    pub(crate) fn note_content_invalidation(&self) {
        self.pending_content_invalidation
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Collapse the accumulated content changes into **one** [`Self::clear_renderers`]. `swap`
    /// (not load + reset) so that of two concurrent callers (`end_editing` and the view-timer
    /// backstop) only one sees non-zero. Without the transaction the count is kept for the next
    /// tick (both run on the host thread; waiting there would move the stall to the heartbeat, and
    /// 20 ms later costs nothing).
    pub(crate) fn flush_content_invalidation(&self) -> bool {
        if self.pending_content_invalidation.load(Ordering::Acquire) == 0 {
            return false;
        }
        let Some(_transaction) = self.host_query_transaction() else {
            return false;
        };
        if self.pending_content_invalidation.swap(0, Ordering::AcqRel) == 0 {
            return false;
        }
        self.clear_renderers_locked();
        true
    }

    /// Immediately revoke the **render permission and generation** before old content may change;
    /// published snapshots themselves stay. The name is historical: the renderers list is not
    /// cleared (that is [`Self::close`] / [`Self::detach_owner`]). The previous snapshot is kept
    /// because clearing it would make every audio block pure zero; `ready` still falls back (it
    /// answers "can we re-layout and publish now"). See the design notes.
    pub fn clear_renderers(&self) {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        self.clear_renderers_locked();
    }

    fn clear_renderers_locked(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.render_epoch.fetch_add(1, Ordering::AcqRel);
        self.model_settled.store(false, Ordering::Release);
        // Record "the host just changed content" (`ensure_loaded` then treats the following
        // not-ready window as waiting for the host, not a conflict).
        self.note_content_change();
        for owner in self.renderer_owners() {
            owner.cancel_preparation();
            // Invalidate the revision gates (`processed_ready` / `raw_tape_ready`) and output
            // generation but leave `current`: the previous snapshot stays audible.
            owner
                .snapshots
                .iter()
                .for_each(|snapshot| snapshot.invalidate_generation());
            owner.raw_tape.invalidate_generation();
        }
    }

    /// A grant switch only revokes the playback permission; the optimistic-concurrency version of
    /// host content / layout is unchanged.
    pub fn revoke_renderers(&self) {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        self.revoke_snapshots();
    }

    /// Only advance the render generation, **no** owner notification (see `refresh_ui_inventory`):
    /// a pure geometry change (host move / trim) makes the published snapshot stale, but the
    /// re-layout must be timer-driven; calling `prepare()` on the inventory-refresh stack could
    /// self-deadlock (that stack may be on the session actor, which `prepare` posts back to).
    pub(crate) fn note_render_geometry_changed(&self) {
        self.render_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Render input invalidated: advance `render_epoch` and **notify all owners of this
    /// document** to re-layout. Document-level and over all owners because "who found the change"
    /// and "who holds the snapshot" are different instances; it takes no `transaction` (a
    /// notification, not a change that must commit atomically with document state; `prepare_job`
    /// re-validates all versions in its own transaction). See the design notes.
    pub fn invalidate_render_input(&self) {
        self.render_epoch.fetch_add(1, Ordering::AcqRel);
        self.note_render_epoch_pressure();
        self.notify_render_input_changed(RenderDirtyReason::RenderEpoch);
    }

    /// A document-level change only **notifies**: each instance is marked dirty and wakes **its
    /// own** worker; no path waits (the old "prepare every owner" waited for the first snapshot on
    /// the caller thread, 53 x 250 ms on the host pump). The bypass cache is refreshed first so a
    /// just-unbypassed instance does not return early as "I am bypassed". See the design notes.
    pub(crate) fn notify_render_input_changed(&self, reason: RenderDirtyReason) {
        for owner in self.renderer_owners() {
            owner.refresh_host_bypass_cache();
            owner.mark_render_dirty(reason);
        }
    }

    /// Whether **this project** would still sound now (tri-state, see `FxBypass`), **derived** from
    /// each instance's own reading with `fx_state::combine` (bypass is per FX, and a shared cell
    /// would let tracks overwrite each other). "No reading" is an abstention, not a
    /// veto (see [`crate::render::extension::ExtensionOwner::fresh_host_bypass`]). See the design
    /// notes.
    pub(crate) fn host_bypass(&self) -> crate::host::reaper::FxBypass {
        self.bypass_sample().0
    }

    /// The conclusion plus the source of every vote: `(writer, is playback instance, last definite
    /// reading, reading age ms)`. For logs / diagnostics only, not a criterion (that is
    /// [`Self::host_bypass`]).
    pub(crate) fn bypass_sample(
        &self,
    ) -> (
        crate::host::reaper::FxBypass,
        Vec<(u64, bool, crate::host::reaper::FxBypass, Option<u64>)>,
    ) {
        let owners = self.renderer_owners();
        let mut table = Vec::with_capacity(owners.len());
        let mut votes = Vec::with_capacity(owners.len());
        for owner in &owners {
            let verdict = owner.host_bypass();
            let age = owner
                .host_bypass_verdict_age()
                .map(|age| age.as_millis() as u64);
            table.push((owner.writer_id(), owner.renders_playback(), verdict, age));
            if let Some(fresh) = owner.fresh_host_bypass() {
                votes.push(fresh);
            }
        }
        // No playback / editor split: bypass is a property of **this FX** and both instance kinds
        // read the same TrackFX record; filtering by role would drop the only vote that can speak
        // while the playback instance is unsampled.
        (crate::host::reaper::combine_fx_bypass(&votes), table)
    }

    /// Session heartbeat: sample the instance that most needs a resample, one per round (a sample
    /// is a host-thread round trip of up to 250 ms; instances not reached are covered by expiry:
    /// an expired reading abstains, never silencing a track). Needed because the other two
    /// sampling points only cover **visible** instances. See the design notes.
    pub(crate) fn service_host_bypass_samples(&self) {
        /// Instances with a reading: refreshed every 750 ms (validity 5 s, six chances).
        const INTERVAL_MS: u64 = 750;
        /// Instances that never read anything: back off to once per 3 s (the host lacks the API
        /// family or the FX is not found on this track; the heartbeat runs on the session actor and
        /// a worst-case 250 ms block every 750 ms would queue UI commands).
        const NEVER_READ_MS: u64 = 3_000;
        let owners = self.renderer_owners();
        let Some(owner) = owners
            .iter()
            .filter(|owner| owner.renders_playback())
            .max_by_key(|owner| owner.host_bypass_sample_age_ms())
        else {
            return;
        };
        let interval = if owner.host_bypass_verdict_age().is_none() {
            NEVER_READ_MS
        } else {
            INTERVAL_MS
        };
        if owner.host_bypass_sample_age_ms() < interval {
            return;
        }
        // `sample_host_bypass` and not `refresh_host_bypass_cache`: the two transition actions
        // (drop the queue on entering bypass, re-layout on leaving) must happen with the sampling.
        owner.sample_host_bypass();
    }

    /// Too many invalidations within one second: report once (the only trace of "render never
    /// stops"). Threshold 8: a normal edit round has at most two or three, so 8 per second means a
    /// criterion reads "unchanged" as "changed".
    fn note_render_epoch_pressure(&self) {
        const WINDOW: std::time::Duration = std::time::Duration::from_secs(1);
        const THRESHOLD: u32 = 8;
        let mut window = self.render_epoch_window.lock_or_recover();
        let now = std::time::Instant::now();
        let (since, count) = &mut *window;
        if since.is_none_or(|at| now.duration_since(at) >= WINDOW) {
            *since = Some(now);
            *count = 0;
        }
        *count += 1;
        if *count == THRESHOLD {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.render.epoch-storm",
                format_args!(
                    "[render] the render input was invalidated {THRESHOLD} times within one second; something re-invalidates it every tick, so the published snapshot can never be reused — this is what a render that never stops looks like from the inside"
                ),
            );
        }
    }

    fn revoke_snapshots(&self) {
        self.render_epoch.fetch_add(1, Ordering::AcqRel);
        // Do **not** touch `model_settled` here: revoking PCM is an input problem, not a model
        // problem (the old implementation did and the exit of
        // `apply_workspace_edits_with_progress` reported code 17; see the design notes). "Can this
        // version be reused" is answered by the ticket (`epoch` was just advanced above).
        // T1: this is also a "host-side change" and must record the observation time like
        // `clear_renderers()`, else `ensure_loaded` judges the not-ready window caused by
        // `refresh_source_pcm` a real conflict.
        self.note_content_change();
        let owners = self
            .renderers
            .lock_or_recover()
            .iter()
            .filter_map(|lease| lease.owner.upgrade())
            .collect::<Vec<_>>();
        for owner in owners {
            owner.cancel_preparation();
            // A **hard clear** here (not just a generation advance): `revoke_renderers()` means the
            // host revoked source access / source content changed, and playing the old snapshot
            // would play an invalid render. The frequently called `clear_renderers()` only
            // invalidates the generation.
            owner.snapshots.iter().for_each(|snapshot| snapshot.clear());
            // The product is gone, so stop claiming this version was computed (else the version
            // gate skips the recompute after the input recovers).
            owner.forget_published();
        }
    }

    /// Whether at least one instance is playing in real time (the audio thread advancing); decides
    /// whether a content update revokes the render permission **at once** (revoking a snapshot
    /// during playback leaves a hole; the old snapshot is the previous version, same discipline as
    /// `StaleProcessed`).
    pub(crate) fn realtime_playing(&self) -> bool {
        self.renderer_owners()
            .iter()
            .any(|owner| owner.realtime_flow_active())
    }

    /// Record "this plugin refused to create a region". The real cause is kept so
    /// `decorate_host_audio` can turn `awaiting_regions` into `region_rejected` ("the plugin
    /// refused" rather than "still waiting").
    pub fn note_region_rejection(&self, reason: impl Into<String>) {
        const REGION_REJECTION_LIMIT: usize = 32;
        let mut rejections = self.region_rejections.lock_or_recover();
        if rejections.len() == REGION_REJECTION_LIMIT {
            rejections.pop_front();
        }
        rejections.push_back(reason.into());
    }

    pub fn last_region_rejection(&self) -> Option<String> {
        self.region_rejections.lock_or_recover().back().cloned()
    }

    /// Lend only live documents; refuse destroyed ones or controllers not of this plugin.
    pub fn lookup(key: usize) -> Option<Arc<Self>> {
        controllers()
            .lock_or_recover()
            .get(&key)
            .and_then(Weak::upgrade)
            .filter(|session| session.alive.load(Ordering::Acquire))
    }

    /// Controller keys still alive in this process (diagnostics; bounded to 16): shows at a glance
    /// whether a controller ref unknown to `bind` means "no new document in the table" or "the new
    /// document used another ref".
    pub(crate) fn live_controller_keys() -> Vec<usize> {
        const MAX_KEYS: usize = 16;
        controllers()
            .lock_or_recover()
            .iter()
            .filter(|(_, weak)| {
                weak.upgrade()
                    .is_some_and(|session| session.alive.load(Ordering::Acquire))
            })
            .map(|(key, _)| *key)
            .take(MAX_KEYS)
            .collect()
    }
}

#[cfg(test)]
mod input_verdict_tests {
    use super::InputVerdict;

    /// The render side has PCM while the host granted no ARA samples (the real REAPER-Linux shape):
    /// the "two truths" seam (`authorized=0 published=0` but `pcm=1`). The old criterion gave
    /// `AwaitingSamples` and the editor believed the material never arrived; the new one goes by
    /// the PCM that can sound.
    #[test]
    fn usable_pcm_outranks_a_missing_sample_access_grant() {
        assert_eq!(
            InputVerdict::decide(1, 0, 0, 1),
            InputVerdict::Ready,
            "a published PCM must count as usable even when the host never granted sample access"
        );
    }

    /// With nothing at all it still reports "waiting for regions" / "waiting for samples".
    #[test]
    fn an_empty_document_still_reports_what_it_is_waiting_for() {
        assert_eq!(
            InputVerdict::decide(0, 0, 0, 0),
            InputVerdict::AwaitingRegions
        );
        assert_eq!(
            InputVerdict::decide(2, 0, 0, 0),
            InputVerdict::AwaitingSamples
        );
        assert_eq!(InputVerdict::decide(2, 1, 0, 0), InputVerdict::Ready);
    }

    /// PCM exists but some sources failed: usable, yet reported as `Degraded`, not as all fine.
    #[test]
    fn a_partial_failure_degrades_a_usable_document() {
        assert_eq!(InputVerdict::decide(3, 2, 1, 2), InputVerdict::Degraded);
        assert_eq!(InputVerdict::decide(1, 0, 1, 0), InputVerdict::Degraded);
    }
}

#[cfg(test)]
mod presentation_revision_tests;

#[cfg(test)]
mod model_settled_tests;
// Test only: the roots this merge **really recomposed** (the scope narrowing is invisible in the
// data, so without this counter deleting the `.filter()` in `merge_restore_locked` would keep all
// tests green).
#[cfg(test)]
std::thread_local! {
    static RECOMPOSED_ROOTS: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn note_recomposed_root(root: &str) {
    RECOMPOSED_ROOTS.with(|log| log.borrow_mut().push(root.to_owned()));
}

#[cfg(test)]
fn take_recomposed_roots() -> Vec<String> {
    RECOMPOSED_ROOTS.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

#[cfg(test)]
mod restore_identity_tests;
