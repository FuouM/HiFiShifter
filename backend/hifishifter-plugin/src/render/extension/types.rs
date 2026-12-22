//! Value types around `ExtensionOwner`: geometry cache, binding readings, scope, host audio
//! readings, mode and capture verdicts.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/types.md
use super::*;
/// Read-only metadata for non-realtime readers (collected by UI/model; the audio thread never
/// touches this cache or locks the owner).
///
/// `value` is a **per-region** binding list, not one geometry per instance: an FX on a folder
/// track gets a whole group of regions while `parent(2)` can cover only one. See
/// [`ExtensionOwner::host_geometries`].
#[derive(Clone)]
pub(super) struct CachedHostGeometry {
    pub(super) model: u64,
    pub(super) scope: u64,
    pub(super) change: Option<i32>,
    pub(super) value: Result<Vec<crate::host::geometry::BoundHostGeometry>, GeometryFailure>,
}

/// A **comparable reading** of one region-to-host-item binding solve (a fingerprint). It
/// holds only identities and counts, never geometry, so identical fingerprints mean "no new
/// information" and are not logged again.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct BindingReport {
    pub(super) assigned: Vec<u64>,
    pub(super) bound: Vec<u64>,
    pub(super) unmatched: Vec<u64>,
    pub(super) dropped: usize,
    pub(super) candidates: usize,
}

/// Wording of the two **structural** binding failures (the display text carried by
/// `GeometryFailure::Structural`). Classification does not depend on these strings: backoff
/// is decided by the [`GeometryFailure`] variant.
pub(super) const BINDING_NO_UNIQUE_ITEM: &str = "no assigned ARA region matched a unique host item";
pub(super) const BINDING_GEOMETRY_INCOMPATIBLE: &str =
    "direct take geometry incompatible with assigned ARA playback window";
/// Binding is "waiting for the host": several rounds neither verified nor solved, and bounded
/// backoff began. Separate wording because the next step lies with the host, not the user.
pub(super) const BINDING_AWAITING_HOST_AUDIO: &str =
    "waiting for the host to expose the item behind this ARA region";

/// Why one region-to-host-item geometry solve failed. A type, not a string, so the backoff
/// decision never depends on error wording (see the docs page).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GeometryFailure {
    /// Decided by the host project structure: identical on every retry, worth backing off.
    Structural(&'static str),
    /// State change (authorization revoked / document closed / extension gone): self-heals or
    /// is terminal, never back off.
    Transient(String),
}

impl GeometryFailure {
    /// Whether this is the "decided by host project structure, will not change on its own"
    /// class; only this class deserves backoff.
    pub(super) fn is_structural(&self) -> bool {
        matches!(self, Self::Structural(_))
    }

    /// Human-readable wording (logs / UI / test assertions).
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Structural(message) => message.to_string(),
            Self::Transient(message) => message,
        }
    }
}

impl std::fmt::Display for GeometryFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Structural(message) => message,
            Self::Transient(message) => message,
        })
    }
}

// Other failure points just write a readable sentence; they are state changes and default to
// `Transient`.
impl From<&str> for GeometryFailure {
    fn from(message: &str) -> Self {
        Self::Transient(message.to_string())
    }
}

impl From<String> for GeometryFailure {
    fn from(message: String) -> Self {
        Self::Transient(message)
    }
}

/// Whether two host/ARA floats are compatible; the single global criterion is
/// `host::geometry::host_value_compatible` (shared by binding, split planning, write-back
/// pre-checks and the clipboard, avoiding "planning accepts, binding rejects").
pub(super) fn compatible(a: f64, b: f64) -> bool {
    crate::host::geometry::host_value_compatible(a, b)
}

/// Finds the **unique** matching geometry among candidate host items for one ARA region.
///
/// Three-level criterion (rationale in the docs page): 1. containment: the region's playback
/// interval must lie inside the item's; 2. disambiguate only when several items remain, first
/// by rate then by in-source start, each filter applied only if its result is non-empty;
/// 3. smallest span, then smallest start, otherwise ambiguous and not bound. `preferred` (the
/// item GUID of the previous binding) is disambiguation for stability, not relaxation. The
/// tolerance `CONTAINMENT_EPS_SEC` is shared with
/// `hifishifter_kernel::editor::assembly::region_belongs_to`.
pub(super) fn unique_geometry_for_region(
    region: &hifishifter_ara::mapping::AraPlaybackRegion,
    candidates: &[crate::host::geometry::HostClipGeometry],
    preferred: Option<&str>,
) -> Option<crate::host::geometry::HostClipGeometry> {
    const EPS: f64 = hifishifter_kernel::editor::assembly::CONTAINMENT_EPS_SEC;
    // A zero-length / non-finite region has nothing to bind; the mapping layer already rejects
    // it (`NonPositivePlaybackDuration`), guarded again here.
    if !(region.duration_in_playback_time.is_finite() && region.duration_in_playback_time > 0.0) {
        return None;
    }
    let region_start = region.start_in_playback_time;
    let region_end = region_start + region.duration_in_playback_time;
    if !(region_start.is_finite() && region_end.is_finite()) {
        return None;
    }
    let contains = |candidate: &crate::host::geometry::HostClipGeometry| {
        let item_start = candidate.start_sec;
        let item_end = candidate.start_sec + candidate.duration_sec.max(0.0);
        item_start.is_finite()
            && item_end.is_finite()
            && region_start >= item_start - EPS
            && region_end <= item_end + EPS
    };
    // 1. Previous binding: if it is among the candidates and still contains the region, take it.
    if let Some(preferred) = preferred {
        if let Some(found) = candidates
            .iter()
            .find(|candidate| candidate.item_id == preferred)
        {
            if contains(found) {
                return Some(found.clone());
            }
        }
    }
    let mut pool: Vec<&crate::host::geometry::HostClipGeometry> = candidates
        .iter()
        .filter(|candidate| contains(candidate))
        .collect();
    if pool.is_empty() {
        return None;
    }
    // 2. No disambiguation with a single candidate (see the docs page).
    if pool.len() > 1 {
        let rate = if region.duration_in_playback_time > 0.0 {
            region.duration_in_modification_time / region.duration_in_playback_time
        } else {
            f64::NAN
        };
        let by_rate: Vec<_> = pool
            .iter()
            .copied()
            .filter(|candidate| compatible(candidate.playback_rate, rate))
            .collect();
        if !by_rate.is_empty() {
            pool = by_rate;
        }
    }
    if pool.len() > 1 {
        let by_source: Vec<_> = pool
            .iter()
            .copied()
            .filter(|candidate| {
                compatible(
                    candidate.source_start_sec,
                    region.start_in_modification_time,
                )
            })
            .collect();
        if !by_source.is_empty() {
            pool = by_source;
        }
    }
    // 3. Smallest span; equal spans take the smallest start; still equal means ambiguous.
    let mut best: Option<(&crate::host::geometry::HostClipGeometry, f64, f64)> = None;
    let mut ambiguous = false;
    for candidate in pool {
        let span = candidate.duration_sec.max(0.0);
        let start = candidate.start_sec;
        match best {
            None => {
                best = Some((candidate, span, start));
                ambiguous = false;
            }
            Some((_, best_span, best_start)) => {
                let same_span = (span - best_span).abs() <= EPS;
                let same_start = (start - best_start).abs() <= EPS;
                if same_span && same_start {
                    ambiguous = true;
                } else if span < best_span - EPS || (same_span && start < best_start) {
                    best = Some((candidate, span, start));
                    ambiguous = false;
                }
            }
        }
    }
    if ambiguous {
        return None;
    }
    best.map(|(candidate, _, _)| candidate.clone())
}

/// Render cache key: a recompute may be skipped only when none of the five components
/// changed. `assignment` is **this instance's** assignment version (see
/// [`crate::render::extension::ExtensionOwner::assignment_revision`]), not the document
/// scope version; rationale in the docs page.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PreparedVersion {
    pub(super) model: u64,
    pub(super) edit: u64,
    pub(super) epoch: u64,
    /// This instance's assignment version (instance level).
    pub(super) assignment: u64,
    pub(super) keys: Vec<u64>,
}

impl PreparedVersion {
    /// Which component made the version change compared with the last round; the one word
    /// goes into the log so a report need not be reverse-engineered from 8 MiB of log.
    pub(crate) fn deciding_component<'a>(
        previous: &'a PreparedVersion,
        current: &'a PreparedVersion,
    ) -> &'static str {
        if previous.model != current.model {
            "model"
        } else if previous.edit != current.edit {
            "edit"
        } else if previous.epoch != current.epoch {
            "epoch"
        } else if previous.assignment != current.assignment {
            "assignment"
        } else if previous.keys != current.keys {
            "keys"
        } else {
            "unchanged"
        }
    }
}

/// Repeat-render gate for one `PreparedVersion` (I8: self-excitation must be detectable and
/// stoppable). Counts renders of the **same** version inside a short window; distinct
/// versions (real edits) always `Proceed`. Once suppressed, it stays so until any of
/// `model / edit / epoch / assignment / keys` really changes. See the docs page.
pub(crate) struct RepeatRenderGate {
    window: std::time::Duration,
    limit: u32,
    last: Option<PreparedVersion>,
    first_seen: std::time::Instant,
    count: u32,
}

/// Verdict of one `observe`.
pub(crate) enum RepeatVerdict {
    /// Pass (version changed, or among the first few within the window).
    Proceed,
    /// Suppress: the same version was already rendered `count` times within the window.
    Suppress {
        count: u32,
        elapsed: std::time::Duration,
    },
}

/// Detection window: the same version rendered more than 4 times within 8 s is judged
/// self-excitation (see the docs page for why these numbers).
pub(crate) const REPEAT_RENDER_WINDOW: std::time::Duration = std::time::Duration::from_secs(8);
/// Renders of the same version allowed within the window.
pub(crate) const REPEAT_RENDER_LIMIT: u32 = 4;

impl Default for RepeatRenderGate {
    fn default() -> Self {
        Self {
            window: REPEAT_RENDER_WINDOW,
            limit: REPEAT_RENDER_LIMIT,
            last: None,
            first_seen: std::time::Instant::now(),
            count: 0,
        }
    }
}

impl RepeatRenderGate {
    pub(crate) fn observe(
        &mut self,
        version: &PreparedVersion,
        now: std::time::Instant,
    ) -> RepeatVerdict {
        let same = self.last.as_ref() == Some(version);
        if !same {
            self.last = Some(version.clone());
            self.first_seen = now;
            self.count = 1;
            return RepeatVerdict::Proceed;
        }
        let elapsed = now.saturating_duration_since(self.first_seen);
        if elapsed > self.window {
            // Window expired: a replay after a long gap (user replays / host refetches
            // audio); count afresh.
            self.first_seen = now;
            self.count = 1;
            return RepeatVerdict::Proceed;
        }
        self.count = self.count.saturating_add(1);
        if self.count > self.limit {
            RepeatVerdict::Suppress {
                count: self.count,
                elapsed,
            }
        } else {
            RepeatVerdict::Proceed
        }
    }
}

/// This instance's conclusion of "which regions it should see this round", together with
/// **how it was derived**: "the host gave nothing" (deferred) and "the host gave an empty
/// set" (truly empty) look identical in the UI but need opposite handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopeSource {
    /// The host said so explicitly (`addPlaybackRegion` / assignment observer).
    HostAssignment,
    /// Not told yet; derived from the document-level `sequence_regions` (union semantics only).
    DocumentDerived,
    /// The host said so and it is really empty; or still empty after derivation.
    Empty,
}

impl ScopeSource {}

/// Pairing of [`ScopeSource`] and the region set.
#[derive(Clone, Debug)]
pub(crate) struct AssignedScope {
    pub keys: Vec<u64>,
    pub source: ScopeSource,
}

/// Whether host audio has reached this instance: a language-independent classification (the
/// frontend catalog localizes the text). Not a boolean "has audio": folder-parent use needs
/// specific guidance while plain waiting does not. Wording must not claim "the ARA spec does
/// not support cross-track"; REAPER chooses to manage ARA instances per track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HostAudioState {
    /// No waiting item (including an empty project): nothing to complain about.
    #[default]
    Ready,
    /// Instances of this generation are still being created: the host is handing this track's
    /// regions over (REAPER builds one per playback region, 52 in the reference project).
    Connecting,
    /// The inventory has items but this instance got no region yet: not assigned by the host.
    AwaitingRegions,
    /// Same, and this FX's track is a folder parent: child-track audio is not given to it.
    FolderParentWithoutRegions,
    /// The host **assigned** regions but none binds to a unique host item. Previously this
    /// existed only in the (spammy) logs, see [`BindingReport`].
    UnmatchedRegions,
    /// The host **assigned** regions but none has a solved binding yet: we are not done
    /// computing (deferred, not "unmatched").
    AwaitingBinding,
    /// Regions assigned, but the host has not enabled sample access yet.
    AwaitingSamplesAccess,
    /// The host enabled access but reading samples failed (real fault, terminal).
    SourceReadFailed,
    /// The host delivered material but this plugin **rejected** region creation (real fault,
    /// terminal); `DocumentSession::region_rejections` holds the first reason.
    RegionRejected,
    /// Host and binding are fine but the last saved state could not be merged (actionable).
    RestoreUnresolved,
    /// This instance has no usable ARA renderer / document binding at all (terminal).
    ///
    /// No producer yet: see the docs page. The definition is kept because the frontend
    /// (`hostAudio.ts` `isNotBound` and `HostAudioNotice`) is already wired for it.
    #[allow(dead_code)]
    NotBound,
}

impl HostAudioState {
    /// Language-independent class name; the frontend looks it up in its catalog (same
    /// principle as `ara_host_fields:`).
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            HostAudioState::Ready => "ready",
            HostAudioState::Connecting => "connecting",
            HostAudioState::AwaitingRegions => "awaiting_regions",
            HostAudioState::FolderParentWithoutRegions => "folder_parent_without_regions",
            HostAudioState::UnmatchedRegions => "unmatched_regions",
            HostAudioState::AwaitingBinding => "awaiting_binding",
            HostAudioState::AwaitingSamplesAccess => "awaiting_samples_access",
            HostAudioState::SourceReadFailed => "source_read_failed",
            HostAudioState::RegionRejected => "region_rejected",
            HostAudioState::RestoreUnresolved => "restore_unresolved",
            HostAudioState::NotBound => "not_bound",
        }
    }
}

/// T18: the two owners of a `reconcile` identity failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RestoreIdentityVerdict {
    /// The host graph is not built yet (regions not delivered on reopen): keep waiting and
    /// report `pending`.
    AwaitingHostGraph,
    /// A real failure (corrupt archive, revision exhausted): report `failed`.
    Fatal,
}
/// The set of host facts read by one status poll (<= 20 ms). A named struct (not positional
/// parameters) so adding a criterion cannot silently misorder call sites; `Option` fields
/// distinguish "host gave nothing" (`0`) from "unreadable this round" (`None`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostAudioFacts {
    /// Number of ARA playback regions known to the document (`DocumentSession::regions`):
    /// how many the host **really** assigned, independent of geometry solving.
    pub assigned: usize,
    /// How many of them have a unique host item solved (`DocumentSession::region_items`).
    pub bound: usize,
    /// Items in the published inventory.
    pub items: usize,
    /// Of those, MIDI items (ARA 2.0 has no MIDI; they are never claimed).
    pub midi_items: usize,
    /// Inventory items claimed by some region.
    pub claimed: usize,
    /// Instances created in this generation (`renderer_owners().len()`).
    pub instances: usize,
    /// Reading of the last **successful** geometry solve: `(assigned regions, bound count)`.
    /// `None` = no successful solve in this generation yet.
    pub solve: Option<(usize, usize)>,
    /// `I_FOLDERDEPTH` of this instance's track; `None` = unreadable this round.
    pub folder_depth: Option<i32>,
}

/// Host audio reading from the latest status poll.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostAudioStatus {
    pub state: HostAudioState,
    /// Inventory items **not yet claimed by any assigned region** (clips "still waiting for
    /// audio").
    pub waiting_items: usize,
}

/// A reading, the facts it was computed from, and when it was written. `at` lets a reading
/// prove its freshness ("stalled" and "waiting" look identical in the UI); `facts` explain
/// why the state is what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HostAudioReading {
    pub status: HostAudioStatus,
    pub facts: HostAudioFacts,
    pub at: std::time::Instant,
}

impl Default for HostAudioReading {
    fn default() -> Self {
        Self {
            status: HostAudioStatus::default(),
            facts: HostAudioFacts::default(),
            at: std::time::Instant::now(),
        }
    }
}

impl HostAudioReading {
    /// Milliseconds since written; the UI uses it to show a stalled reading.
    pub(crate) fn age_ms(&self) -> u64 {
        u64::try_from(self.at.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// Pure function: derives the state from host-side facts; unit-testable without REAPER.
///
/// Only verifiable facts are used, and every branch names who moves next:
///
/// | facts | verdict | next step |
/// |---|---|---|
/// | `assigned > 0 && bound > 0` | `Ready` (some may still wait) | none |
/// | `bound == 0`, solve covered the assignment with 0 | `UnmatchedRegions` | change usage |
/// | `bound == 0`, instances still arriving | `Connecting` | wait |
/// | `bound == 0`, otherwise | `AwaitingBinding` | wait (we are still computing) |
/// | `assigned == 0` on a folder parent | `FolderParentWithoutRegions` | change usage |
/// | `assigned == 0` otherwise | `AwaitingRegions` | wait |
///
/// Both the region counts (binding side) and `claimed` (inventory side) are needed; "assigned
/// but none bound" exists only on the binding side.
pub(crate) fn classify_host_audio(facts: &HostAudioFacts) -> HostAudioStatus {
    // A MIDI item is not an "item waiting for audio": ARA 2.0 has no MIDI, so counting it
    // would lock the whole document in `AwaitingRegions` (a self-lock, see the docs page).
    // Waiting is computed on **audio items** only; a MIDI-only project is Ready.
    let audio_items = facts.items.saturating_sub(facts.midi_items);
    let waiting_items = audio_items.saturating_sub(facts.claimed);
    // Without a host item inventory (ARA-only hosts) these criteria have no verifiable facts:
    // "regions but no inventory" would read as "regions, not bound" and show a false fault
    // banner. Such hosts' "still waiting" comes from the ARA in-flight count (see
    // `decorate_host_audio`); this classification covers hosts that have an inventory.
    if facts.items == 0 {
        return HostAudioStatus {
            state: HostAudioState::Ready,
            waiting_items: 0,
        };
    }
    let waiting = |state: HostAudioState| HostAudioStatus {
        state,
        // Ready means "no waiting the user must act on", so waiting_items is zeroed.
        waiting_items: if state == HostAudioState::Ready {
            0
        } else {
            waiting_items
        },
    };
    if facts.assigned > 0 {
        if facts.bound > 0 {
            // Any binding means the path works. Not "all must be bound": some items never get
            // a region (not on an ARA track, disabled, offline); `waiting_items` has the rest.
            return waiting(HostAudioState::Ready);
        }
        // Regions assigned but none bound: three causes with opposite handling, kept apart.
        if facts
            .solve
            .is_some_and(|(solved, bound)| bound == 0 && solved >= facts.assigned)
        {
            // The solve **ran**, covered the whole current assignment, and bound none: the
            // geometry really does not match.
            return waiting(HostAudioState::UnmatchedRegions);
        }
        if facts.instances < facts.assigned {
            // Instances still arriving (REAPER makes one per playback region).
            return waiting(HostAudioState::Connecting);
        }
        // All instances arrived, we just have not solved the binding: deferred, not a fault.
        return waiting(HostAudioState::AwaitingBinding);
    }
    if facts.claimed > 0 || audio_items == 0 {
        // Claims without a region (the host switched documents), or no audio items (MIDI-only
        // / empty project): nothing to wait for either way.
        return waiting(HostAudioState::Ready);
    }
    if facts.folder_depth.is_some_and(|depth| depth >= 1) {
        return waiting(HostAudioState::FolderParentWithoutRegions);
    }
    waiting(HostAudioState::AwaitingRegions)
}

/// One-line reading of the graph ledger (T8); a readable "unbound" line when absent, not an
/// empty string.
pub(super) fn graph_summary_of(document: &super::document::DocumentSession) -> String {
    document
        .graph_ledger()
        .map_or_else(|| "graph=unbound".to_owned(), |ledger| ledger.summary())
}
/// The instance's **run mode**: how the host hands audio to us. Stored as one atomic reading
/// so the audio thread (`audio_process_inner`, once per block) evaluates it lock-free.
/// `Undetermined` is first-class: ARA binding may happen before `setActive`, so asserting
/// "no ARA" before the window closes is premature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceMode {
    /// The binding window is still open: the host may still bind this instance to an ARA
    /// document.
    Undetermined,
    /// The host bound this instance to an ARA document: material is authorized per region.
    Ara,
    /// The host did not bind ARA: material can only be captured from the VST3 input bus
    /// (Capture path).
    Capture,
}

impl InstanceMode {
    pub(super) const fn from_raw(raw: i32) -> Self {
        match raw {
            1 => InstanceMode::Ara,
            2 => InstanceMode::Capture,
            _ => InstanceMode::Undetermined,
        }
    }

    pub(super) const fn raw(self) -> i32 {
        match self {
            InstanceMode::Undetermined => 0,
            InstanceMode::Ara => 1,
            InstanceMode::Capture => 2,
        }
    }
}

/// Output verdict of this block on the Capture path (see [`ExtensionOwner::capture_output`]).
/// One value instead of several booleans, so each branch is assertable and "silence" has a
/// single meaning ("there really is no material").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureOutput {
    /// This stage does **not intervene**: continue on the existing snapshot path. Covers
    /// instances bound to an ARA document and instances whose shape is undecided with **no**
    /// material ("do not touch the output if not recording" is an existing contract, see
    /// `an_unarmed_capture_path_leaves_the_snapshot_output_alone`).
    Untouched,
    /// Recording: output passes through (monitoring) or is silent.
    Recording,
    /// Has material and the processed result is the **current** take: output the result.
    Processed,
    // A "stale processed" tier (published result from the **previous** take) was removed: it
    // violated I-2 (one content source per playback). The gap it covered is now played from
    // `Raw` (see the docs page).
    /// Has material but the processed result is not the current take: output the **raw tape**
    /// (unprocessed capture).
    Raw,
    /// Has material but **neither publisher is ready** (just recorded, background synthesis
    /// unfinished). Kept apart from `PassThrough`: same output (host signal) but this one is
    /// "a result should exist and does not".
    PendingSynthesis,
    /// Known to be Capture but no material yet: host signal passes through.
    PassThrough,
}

impl CaptureOutput {
    /// Language-independent class name; the frontend looks it up in its catalog, so the user
    /// does not have to guess which version they hear.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            CaptureOutput::Untouched => "untouched",
            CaptureOutput::Recording => "recording",
            CaptureOutput::Processed => "processed",
            CaptureOutput::Raw => "raw",
            CaptureOutput::PendingSynthesis => "pending_synthesis",
            CaptureOutput::PassThrough => "passthrough",
        }
    }

    /// Code to tier; unknown codes (including the removed `3`) give `None`.
    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(CaptureOutput::Untouched),
            1 => Some(CaptureOutput::Recording),
            2 => Some(CaptureOutput::Processed),
            4 => Some(CaptureOutput::Raw),
            5 => Some(CaptureOutput::PendingSynthesis),
            6 => Some(CaptureOutput::PassThrough),
            _ => None,
        }
    }

    /// Stable code (block diagnostics only). Append-only.
    pub(crate) fn code(self) -> u8 {
        match self {
            CaptureOutput::Untouched => 0,
            CaptureOutput::Recording => 1,
            CaptureOutput::Processed => 2,
            // 3 was the removed `StaleProcessed`; codes are append-only, so it stays vacant.
            CaptureOutput::Raw => 4,
            CaptureOutput::PendingSynthesis => 5,
            CaptureOutput::PassThrough => 6,
        }
    }
}

/// Verdict of [`ExtensionOwner::capture_stage`] for the caller.
pub(crate) enum CaptureStage {
    /// This stage already wrote the output: the caller returns, no snapshot path.
    Handled,
    /// Continue on the existing snapshot path.
    Snapshot {
        /// Which publisher to read.
        source: SnapshotSource,
        /// Whether frames **outside** the snapshot range pass the host signal through.
        /// Capture does (only the recorded part is replaced); ARA does not (the whole track is
        /// owned by ARA, silent outside the range).
        layered: bool,
    },
}

/// Which publisher the snapshot path reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotSource {
    /// Synthesis result (`ExtensionOwner::snapshots`).
    Processed,
    /// Unprocessed capture of the active take (`ExtensionOwner::raw_tape`).
    Raw,
}

/// The full evidence of **this block** within one `process` callback, passed within the same
/// callback so gating, output arbitration and capture see the same block (computed by
/// `capture_observe`, handed unchanged to `capture_stage` and the recorder).
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct BlockEvidence {
    pub stream: ProcessStream,
    /// Effective project start (may come from the continuous/music fallback); with a split
    /// this is the first part's start, per-part geometry is in `split`.
    pub position: i64,
    /// **Project position** (project domain), used to read snapshots and for the UI playhead;
    /// differs from `position` on a pinned stream (see the docs page).
    pub project_position: i64,
    /// Whether `project_position` is meaningful (mapped / not a pinned stream).
    pub project_position_valid: bool,
    /// Why there is no project position: "not computed yet" (defect) or "by design" (see the
    /// docs page).
    pub anchor_absence: AnchorAbsence,
    pub frames: usize,
    pub playing: bool,
    pub recording: bool,
    /// Rising edges of `kPlaying` / `kRecording`.
    pub playing_rising: bool,
    pub recording_rising: bool,
    /// Transport phase relative to the previous block of the same stream.
    pub phase: TransportPhase,
    /// Whether a previous block was seen in this stream.
    pub had_previous: bool,
    /// Whether gating allows this block to write content (only realtime streams can be false).
    pub allow_output: bool,
    /// The pinned window opened by a play/record rising edge is still open; clearing its
    /// silence would step from zero to content.
    pub start_window: bool,
    /// Whether this block may advance the position / write capture.
    pub transport_active: bool,
    /// The session of this block already stopped (kPlaying fell).
    pub transport_paused: bool,
    /// This block starts with a timebase switch: the take shifted, audio is still continuous.
    pub rebase_frames: i64,
    /// This block starts with a loop wrap (declick must not treat it as a read-position jump).
    pub cycle_wrap: bool,
    /// Equals the previous block exactly and is non-zero (FL repeated delivery on stop).
    pub repeated_nonzero: bool,
    /// Loop-boundary split (1 or 2 parts).
    pub split: BlockSplit,
    /// Capture epoch of this block (`CaptureStore::capture_epoch`).
    pub capture_epoch: u64,
    /// This block belongs to an offline/frozen-preview pass (`ProcessingKind` code).
    pub processing: u8,
    /// The position may be published (`HostClock` `position_trusted`); output arbitration needs
    /// it too, since `PendingAbsolute` pre-roll blocks must only listen to the input.
    pub position_trusted: bool,
    /// UI playhead correction (frames): fed position minus host UI playhead (see
    /// `StreamBlock::playhead_offset`).
    pub playhead_offset: i64,
    /// The position is not published for now (`PendingAbsolute`).
    pub publish_deferred: bool,
    /// Domain switch at this block start: discard the discontinuous prefix before this local
    /// position.
    pub prune_before: i64,
    /// Global pass sequence of this block (shared by session and processing).
    pub pass_sequence: u64,
    /// Transport generation (advanced by `reset_transport_session` / `capture_start`).
    pub transport_generation: u64,
    /// This block comes from a frozen preview pass.
    pub preview: bool,
}

impl Default for BlockEvidence {
    fn default() -> Self {
        Self {
            stream: ProcessStream::Realtime,
            position: 0,
            project_position: 0,
            project_position_valid: true,
            anchor_absence: AnchorAbsence::None,
            frames: 0,
            playing: false,
            recording: false,
            playing_rising: false,
            recording_rising: false,
            phase: TransportPhase::Resting,
            had_previous: false,
            allow_output: true,
            start_window: false,
            transport_active: false,
            transport_paused: false,
            playhead_offset: 0,
            rebase_frames: 0,
            cycle_wrap: false,
            repeated_nonzero: false,
            split: BlockSplit::default(),
            capture_epoch: 0,
            processing: 0,
            position_trusted: true,
            publish_deferred: false,
            prune_before: 0,
            pass_sequence: 0,
            transport_generation: 0,
            preview: false,
        }
    }
}

#[cfg(test)]
mod tests;
