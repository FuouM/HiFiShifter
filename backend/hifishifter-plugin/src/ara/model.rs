//! Accumulates the host's ARA model callbacks into one [`AraDocument`].
//!
//! Design notes: docs/backend/hifishifter-plugin/ara/model.md

use crate::render::document::DocumentSession;
use crate::render::ownership::{region_owners, DocumentId};
use ara2_bridge::core::{
    ApiGeneration, AraError, AudioModificationProperties, AudioSourceProperties, BarSignatures,
    ContentTimeRange, ContentUpdateScopes, DocumentProperties, KeySignatures,
    MusicalContextProperties, PlaybackRegionProperties, RegionSequenceProperties, Tempo,
};
use ara2_bridge::plugin::{
    AudioModifications, AudioSources, CreateContext, DocumentLifecycle, HostContentScope,
    MusicalContexts, PlaybackRegions, RegionSequences,
};
use hifishifter_ara::mapping::{
    self, AraAudioModification, AraAudioSource, AraDocument, AraMusicalContext, AraPlaybackRegion,
    AraRegionSequence,
};
use hifishifter_kernel::state::TimelineState;
use hifishifter_plugin_core::sync::{self, MutexExt};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Consecutive `endEditing` calls inside this window publish once (first one immediately).
const MODEL_REMAP_SETTLE: std::time::Duration = std::time::Duration::from_millis(16);
/// Latest a merged round must be re-issued (about two host frames).
const MODEL_REMAP_DEADLINE: std::time::Duration = std::time::Duration::from_millis(33);
/// Longest a merge may last (stops a continuous stream of rounds deferring publish forever).
const MODEL_REMAP_MAX_DEFER: std::time::Duration = std::time::Duration::from_millis(200);

/// Per-stage timing of one remap round (see `remap_and_log`); logs only over-budget stages.
struct RemapStage {
    started: std::time::Instant,
}

impl RemapStage {
    fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
        }
    }

    fn lap(&mut self, stage: &'static str) {
        let elapsed = self.started.elapsed();
        self.started = std::time::Instant::now();
        note_remap_stage(stage, elapsed);
    }
}

/// A stage slower than this leaves one log line (one host frame is 16 ms).
const REMAP_STAGE_BUDGET_MS: u128 = 16;

fn note_remap_stage(stage: &'static str, elapsed: std::time::Duration) {
    let ms = elapsed.as_millis();
    if ms < REMAP_STAGE_BUDGET_MS {
        return;
    }
    hifishifter_kernel::log_limiter::emit_limited_key(
        log::Level::Warn,
        "ara.remap.stage",
        format_args!("[remap] stage={stage} elapsed_ms={ms}"),
    );
}

type HandleKey = ara2_bridge::core::RawHandle;

/// Session state of one audio source.
#[derive(Clone, Default)]
pub struct SourceState {
    /// Stable host id (REAPER uses the absolute media path).
    pub persistent_id: String,
    /// Whether the host has granted sample access; `false` means revoked, not refused.
    pub sample_access_enabled: bool,
    /// Host-reported content version, bumped by every `update_audio_source_content`; folded
    /// into `Clip.source_file_fingerprint` so the render cache never reuses old content.
    pub content_version: u64,
}

#[derive(Clone, Default)]
pub struct ModificationState {
    pub persistent_id: String,
    pub source_persistent_id: String,
}

#[derive(Clone, Default)]
pub struct RegionState {
    /// Index of its region sequence in accumulation order.
    pub sequence_index: Option<usize>,
}

/// Per-document-controller model (one document, one model; never shared across documents).
pub struct ModelHandle {
    /// Session-unique document identity; host model-ref keys are valid only within the owning
    /// document's lifetime.
    document_id: DocumentId,
    session: Arc<DocumentSession>,
    region_keys: Vec<u64>,
    /// Host persistentID per region sequence, indexed like the flattened
    /// `document.musical_contexts[].region_sequences`; an empty string marks a slot the host
    /// no longer acknowledges.
    sequence_persistent_ids: Vec<String>,
    /// Destroyed region sequence slots (same convention as `destroyed_regions`).
    destroyed_sequences: HashSet<usize>,
    /// G3: claimable identities of destroyed sequences: `(order_index, name, persistent key)`.
    /// A new sequence that uniquely matches on `(order_index, name)` reuses the key. Session
    /// only; never persisted.
    pending_sequence_deaths: Vec<(i32, Option<String>, String)>,
    source_reads: HashMap<usize, crate::render::source_reads::SourceRead>,
    retired_source_reads: Vec<(usize, crate::render::source_reads::SourceRead)>,
    head_tail: Option<Arc<ara2_bridge::plugin::RealtimeHeadTailAdapter>>,
    /// head/tail snapshot has unpublished region additions/removals (WP-6); `publish_head_tail`
    /// is deferred to the round close to avoid O(N^2) rebuilds.
    pending_head_tail: bool,
    document: AraDocument,
    /// Mapped timeline (available after `end_editing`).
    timeline: Option<TimelineState>,
    generation: Option<ApiGeneration>,
    /// Source grants may be called back inside a host transaction; do not prepare/associate
    /// restored edits before the full graph closes.
    editing: bool,
    /// Whether the model changed since the timeline was last published successfully (drives
    /// the `notifyModelUpdates` fallback).
    model_dirty: bool,
    /// When `remap_and_log` last actually ran (base of the merge window).
    last_remap_at: Option<std::time::Instant>,
    /// A round was merged away and must be re-issued after `remap_deadline`.
    deferred_remap: bool,
    deferred_since: Option<std::time::Instant>,
    remap_deadline: Option<std::time::Instant>,
    sequence_index_by_handle: HashMap<HandleKey, usize>,
    source_index_by_handle: HashMap<HandleKey, usize>,
    modification_index_by_handle: HashMap<HandleKey, usize>,
    /// Content generation of each ARA source, keyed by persistentID (not slot index, so it
    /// lines up with the `ClipContentIdentity` token).
    content_versions: std::collections::BTreeMap<String, u64>,
    /// Destroyed region slots; numbers are kept so other host objects' state indices stay put.
    destroyed_regions: HashSet<usize>,
    /// Region sequence ModelRef pointer to index (assigned in first-seen order).
    sequence_index_by_model_ref: HashMap<usize, usize>,
    /// Snapshot of the previous frame's regions, used to recognise split children borrowing
    /// the parent's media.
    lineage_frame: Vec<RegionFrame>,
    /// Fingerprint of the model consumed by the last successful remap (see
    /// [`ModelHandle::remap_and_log`]); an unchanged model is not remapped again.
    remap_stamp: Option<Vec<RemapInput>>,
    /// Graph ledger (T8) of this model's document controller; an empty ledger when absent
    /// (pure observation, the plugin must work without it).
    ledger: std::sync::Arc<ara2_bridge::plugin::GraphLedger>,
    /// Last emitted graph summary (T8); logged only on change.
    last_graph_summary: std::sync::Mutex<Option<String>>,
    /// Budget readings of the publish rounds (WP-4; see [`ModelHandle::note_publish_round`]).
    publish_budget: PublishBudget,
}

/// Duration statistics of the ARA publish rounds (WP-4).
#[derive(Default)]
struct PublishBudget {
    rounds: u64,
    /// Rounds eaten by the merge window (no real remap).
    merged: u64,
    deferred: u64,
    budget_hit: u64,
}

/// Budget of one ARA round close in milliseconds (one frame).
const HOST_CALLBACK_BUDGET_MS: u64 = 16;

/// Model inputs consumed by one remap (one row per live region); contains no self-drifting
/// quantity. Geometry is compared via `to_bits()`. Starts with the slot, not the key (see the
/// design notes).
type RemapInput = (
    usize,
    u64,
    Option<String>,
    String,
    String,
    u64,
    u64,
    u64,
    u64,
    Option<usize>,
    bool,
);

/// ARA geometry of one live region in a frame; serves only "split child borrows the parent's
/// media" (see `register_split_media`); curves do not need it.
#[derive(Clone, PartialEq)]
struct RegionFrame {
    key: u64,
    item: Option<String>,
    audio_source: String,
    play_start: f64,
    play_dur: f64,
}

impl RegionFrame {
    /// Identity criterion: the same region with unchanged geometry between two mappings. The
    /// region key is not a stable identity (`allocate_region` reuses destroyed slots).
    fn geometry(&self) -> (String, u64, u64, u64, u64) {
        (
            self.audio_source.clone(),
            self.play_start.to_bits(),
            self.play_dur.to_bits(),
            self.item.as_deref().unwrap_or_default().len() as u64,
            self.key,
        )
    }
}

/// Converts a host color (three 0..1 components) to the timeline's `#rrggbb` (same format as
/// `ClipLocalState::color`); `None` when any component is non-finite, so the track keeps its
/// default color.
fn host_color_hex(color: Option<&ara2_bridge::core::Color>) -> Option<String> {
    let color = color?;
    let components = [color.red(), color.green(), color.blue()];
    if components.iter().any(|value| !value.is_finite()) {
        return None;
    }
    Some(format!(
        "#{:02x}{:02x}{:02x}",
        (components[0].clamp(0., 1.) * 255.).round() as u8,
        (components[1].clamp(0., 1.) * 255.).round() as u8,
        (components[2].clamp(0., 1.) * 255.).round() as u8,
    ))
}

impl Default for ModelHandle {
    fn default() -> Self {
        static NEXT_DOCUMENT: AtomicU64 = AtomicU64::new(1);
        let document_id = NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed);
        Self {
            document_id,
            session: DocumentSession::new(document_id),
            region_keys: Vec::new(),
            sequence_persistent_ids: Vec::new(),
            destroyed_sequences: HashSet::new(),
            pending_sequence_deaths: Vec::new(),
            source_reads: HashMap::new(),
            retired_source_reads: Vec::new(),
            head_tail: {
                // No `expect`: this runs on every document creation inside the host. Fall back
                // to the minimal capacity, then to `None` (head/tail is only a realtime
                // optimisation).
                let make = |capacity| {
                    ara2_bridge::plugin::RealtimeHeadTailAdapter::new(capacity)
                        .map(Arc::new)
                        .ok()
                };
                make(8192).or_else(|| {
                    log::warn!("[ara] head/tail snapshot capacity 8192 refused; falling back to 1");
                    make(1).or_else(|| {
                        log::warn!("[ara] head/tail adapter unavailable at any capacity");
                        None
                    })
                })
            },
            pending_head_tail: false,
            document: AraDocument::default(),
            timeline: None,
            generation: None,
            editing: false,
            model_dirty: false,
            last_remap_at: None,
            deferred_remap: false,
            deferred_since: None,
            remap_deadline: None,
            sequence_index_by_handle: HashMap::new(),
            source_index_by_handle: HashMap::new(),
            modification_index_by_handle: HashMap::new(),
            content_versions: std::collections::BTreeMap::new(),
            destroyed_regions: HashSet::new(),
            sequence_index_by_model_ref: HashMap::new(),
            lineage_frame: Vec::new(),
            remap_stamp: None,
            ledger: std::sync::Arc::new(ara2_bridge::plugin::GraphLedger::default()),
            last_graph_summary: std::sync::Mutex::new(None),
            publish_budget: PublishBudget::default(),
        }
    }
}

impl ModelHandle {
    /// Head/tail snapshot adapter; `None` when creation failed on resource exhaustion.
    pub(crate) fn head_tail(&self) -> Option<Arc<ara2_bridge::plugin::RealtimeHeadTailAdapter>> {
        self.head_tail.clone()
    }
    /// Fades sit inside clip bounds, so there is no extra head/tail; queries use the SDK's
    /// zero-allocation snapshot interface.
    fn publish_head_tail(&self) -> Result<(), AraError> {
        let Some(head_tail) = self.head_tail.as_ref() else {
            // Degrade when the adapter could not be created: head/tail is only an optimisation.
            // Must not error: the caller is on the remap main path.
            log::warn!("[ara] head/tail adapter unavailable; skipping snapshot publish");
            return Ok(());
        };
        let entries = self
            .region_keys
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.destroyed_regions.contains(index))
            .map(|(_, key)| ara2_bridge::core::HeadTailEntry::new(*key, 0., 0.))
            .collect::<Result<Vec<_>, _>>()?;
        head_tail.install(entries)
    }

    fn flush_pending_head_tail(&mut self) -> bool {
        if !self.pending_head_tail {
            return false;
        }
        self.pending_head_tail = false;
        if let Err(error) = self.publish_head_tail() {
            log::error!("head/tail snapshot failed: {error}");
        }
        true
    }
    pub fn session(&self) -> Arc<DocumentSession> {
        self.session.clone()
    }

    /// Local patch: this model's graph ledger (T8); the diagnostics path reads it.
    pub fn ledger(&self) -> &std::sync::Arc<ara2_bridge::plugin::GraphLedger> {
        &self.ledger
    }

    /// Local patch: adopts the ledger the upstream controller already built (T8).
    pub(crate) fn adopt_ledger(
        &mut self,
        ledger: std::sync::Arc<ara2_bridge::plugin::GraphLedger>,
    ) {
        self.session
            .set_graph_ledger(std::sync::Arc::clone(&ledger));
        self.ledger = ledger;
    }
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates a region slot, registers the identity and stores the region data. Reuses the
    /// smallest destroyed slot so the tables stay bounded by the live region count (see the
    /// design notes).
    fn allocate_region(&mut self, key: u64, region: AraPlaybackRegion) -> Result<usize, AraError> {
        let reused = self.destroyed_regions.iter().copied().min();
        let index = match reused {
            Some(slot) => slot,
            None => self.document.playback_regions.len(),
        };
        region_owners()
            .lock_or_recover()
            .register(key, self.document_id, index)
            .map_err(|error| {
                // Feed the real cause into the state chain: the host sees only a null region
                // and then stops delivering regions altogether.
                let reason = format!("region identity rejected: {error:?}");
                self.session.note_region_rejection(reason);
                AraError::InvalidState("region identity already owned or invalid")
            })?;
        match reused {
            Some(slot) => {
                self.region_keys[slot] = key;
                self.destroyed_regions.remove(&slot);
                self.document.playback_regions[slot] = region;
            }
            None => {
                self.region_keys.push(key);
                self.document.playback_regions.push(region);
            }
        }
        Ok(index)
    }

    fn region_frames(&self) -> Vec<RegionFrame> {
        let items = self.session.region_items_snapshot();
        self.document
            .playback_regions
            .iter()
            .enumerate()
            .filter(|(slot, _)| !self.destroyed_regions.contains(slot))
            .filter_map(|(slot, region)| {
                let key = *self.region_keys.get(slot)?;
                Some(RegionFrame {
                    key,
                    item: items.get(&key).cloned(),
                    audio_source: region.audio_source_persistent_id.clone(),
                    play_start: region.start_in_playback_time,
                    play_dur: region.duration_in_playback_time,
                })
            })
            .collect()
    }

    /// After a split, lets child segments borrow the parent's media identity (audio grant
    /// only, not parameter ownership; see `derive_split_media`).
    fn register_split_media(&mut self) {
        let current = self.region_frames();
        let previous = std::mem::take(&mut self.lineage_frame);
        self.lineage_frame = current.clone();
        if previous.is_empty() {
            return;
        }
        let current_geometry: HashSet<_> = current.iter().map(RegionFrame::geometry).collect();
        let previous_geometry: HashSet<_> = previous.iter().map(RegionFrame::geometry).collect();
        let disappeared = previous
            .iter()
            .filter(|frame| !current_geometry.contains(&frame.geometry()))
            .collect::<Vec<_>>();
        let appeared = current
            .iter()
            .filter(|frame| !previous_geometry.contains(&frame.geometry()))
            .collect::<Vec<_>>();
        if disappeared.is_empty() || appeared.is_empty() {
            return;
        }
        let mut registered = 0_usize;
        for parent in disappeared {
            let Some(parent_item) = parent.item.as_deref() else {
                continue;
            };
            for child in &appeared {
                let Some(child_item) = child.item.as_deref() else {
                    continue;
                };
                // The segment keeping the parent item GUID already carries the media.
                if child_item == parent_item || child.audio_source != parent.audio_source {
                    continue;
                }
                // Containment, not adjacency: a delete plus an unrelated create can be
                // adjacent; only a child inside the parent's play range can be its split.
                if child.play_start < parent.play_start - 1e-6
                    || child.play_start + child.play_dur
                        > parent.play_start + parent.play_dur + 1e-6
                {
                    continue;
                }
                self.session
                    .split_media_from
                    .lock_or_recover()
                    .insert(child_item.to_owned(), parent_item.to_owned());
                registered += 1;
            }
        }
        if registered > 0 {
            log::info!(
                "[ara] split media lineage: {registered} child item(s) borrow their parent's media"
            );
        }
    }

    pub fn document(&self) -> &AraDocument {
        &self.document
    }

    pub fn timeline(&self) -> Option<&TimelineState> {
        self.timeline.as_ref()
    }

    pub fn generation(&self) -> Option<ApiGeneration> {
        self.generation
    }

    /// G3: remembers a destroyed sequence's identity for the rebuild that follows; bounded to
    /// the latest 64 (enough for any rebuild window).
    fn remember_sequence_death(&mut self, order: i32, name: Option<String>, key: String) {
        const MAX_PENDING_SEQUENCE_DEATHS: usize = 64;
        self.pending_sequence_deaths
            .retain(|(_, _, known)| *known != key);
        self.pending_sequence_deaths.push((order, name, key));
        while self.pending_sequence_deaths.len() > MAX_PENDING_SEQUENCE_DEATHS {
            self.pending_sequence_deaths.remove(0);
        }
    }

    /// G3: whether a new sequence can claim a destroyed sequence's identity; only a unique
    /// `(order_index, name)` match counts (a tie would attach parameters to another track).
    fn claim_sequence_death(&mut self, order: i32, name: Option<&str>) -> Option<String> {
        let matches = self
            .pending_sequence_deaths
            .iter()
            .enumerate()
            .filter(|(_, (known_order, known_name, _))| {
                *known_order == order && known_name.as_deref() == name
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let [index] = matches.as_slice() else {
            return None;
        };
        Some(self.pending_sequence_deaths.remove(*index).2)
    }
    /// Sets `slots[index]` to `value`, padding the vector to `index + 1` first. Overwrites on
    /// purpose: `insert` would shift the identity table (see `create_region_sequence`).
    fn set_sequence_slot<T: Default>(slots: &mut Vec<T>, index: usize, value: T) {
        if slots.len() <= index {
            slots.resize_with(index + 1, T::default);
        }
        slots[index] = value;
    }

    /// Syncs the model graph into the session's derived tables; cheap, so every mutation
    /// callback calls it directly.
    fn sync_session_derived_tables(&mut self) {
        {
            let mut regions = self.session.regions.lock_or_recover();
            regions.clear();
            for (slot, region) in self.document.playback_regions.iter().enumerate() {
                if !self.destroyed_regions.contains(&slot) {
                    if let Some(key) = self.region_keys.get(slot) {
                        regions.insert(*key, region.clone());
                    }
                }
            }
        }
        // T13: `clip_ids` has exactly one writer, `remap_and_log`. Only fill absent keys here;
        // never overwrite published values (see the design notes).
        let live_keys: Vec<u64> = self
            .region_keys
            .iter()
            .enumerate()
            .filter(|(slot, _)| !self.destroyed_regions.contains(slot))
            .map(|(_, key)| *key)
            .collect();
        let mut clip_ids = self.session.clip_ids.lock_or_recover();
        // Drop destroyed slots; live slots keep their published form.
        clip_ids.retain(|key, _| live_keys.contains(key));
        for key in live_keys {
            clip_ids
                .entry(key)
                .or_insert_with(|| format!("ara-region-{key}"));
        }
    }

    /// Syncs the session derived tables (`regions`, `clip_ids`) for one slot only. Must stay
    /// item-for-item equivalent to the full rebuild (checked by
    /// `a_slot_sync_matches_a_full_rebuild`).
    fn sync_session_derived_slot(&mut self, slot: usize) {
        let live = !self.destroyed_regions.contains(&slot);
        let key = self.region_keys.get(slot).copied();
        let region = self.document.playback_regions.get(slot).cloned();
        if let Some(key) = key {
            let mut regions = self.session.regions.lock_or_recover();
            if live {
                if let Some(region) = region {
                    regions.insert(key, region);
                }
            } else {
                regions.remove(&key);
            }
            drop(regions);
            let mut clip_ids = self.session.clip_ids.lock_or_recover();
            if live {
                // Same rule as the full version: fill absent keys only, never overwrite the
                // `ara-item-{guid}` form written by `remap_and_log`.
                clip_ids
                    .entry(key)
                    .or_insert_with(|| format!("ara-region-{key}"));
            } else {
                clip_ids.remove(&key);
            }
        }
    }

    /// Full fingerprint of the remap inputs, sorted by row (see [`RemapInput`]); sorting keeps
    /// the fingerprint stable when the host delivers the same model in another order.
    fn remap_fingerprint(&self) -> Vec<RemapInput> {
        let items = self.session.region_items_snapshot();
        let mut rows = self
            .document
            .playback_regions
            .iter()
            .enumerate()
            .filter(|(slot, _)| !self.destroyed_regions.contains(slot))
            .map(|(slot, region)| {
                // Use 0 ("unknown") for an unassigned identity; dropping the row would degrade
                // the fingerprint.
                let key = self.region_keys.get(slot).copied().unwrap_or(0);
                let sample_access = self
                    .document
                    .audio_sources
                    .iter()
                    .find(|source| source.persistent_id == region.audio_source_persistent_id)
                    .is_some_and(|source| source.sample_access_enabled);
                (
                    slot,
                    key,
                    items.get(&key).cloned(),
                    region.audio_source_persistent_id.clone(),
                    region.audio_modification_persistent_id.clone(),
                    region.start_in_modification_time.to_bits(),
                    region.duration_in_modification_time.to_bits(),
                    region.start_in_playback_time.to_bits(),
                    region.duration_in_playback_time.to_bits(),
                    region.region_sequence_index,
                    sample_access,
                )
            })
            .collect::<Vec<_>>();
        rows.sort();
        rows
    }

    /// Whether this `end_editing` can skip the remap: a timeline was published and the model
    /// fingerprint is unchanged. A pure function so the criterion itself is testable.
    fn remap_is_redundant(&self) -> bool {
        self.timeline.is_some() && self.remap_stamp.as_ref() == Some(&self.remap_fingerprint())
    }

    fn mark_model_dirty(&mut self) {
        self.model_dirty = true;
        // T23: expose the dirty age to the plugin side; non-ARA threads need the deadline.
        self.session.note_model_dirty();
    }

    fn publish_remap_now(&mut self, now: std::time::Instant) {
        self.remap_and_log();
        self.flush_pending_head_tail();
        self.last_remap_at = Some(now);
        self.deferred_remap = false;
        self.deferred_since = None;
        self.remap_deadline = None;
    }

    /// Whether this round close can merge into the previous one (does not change whether a
    /// remap is needed; see the design notes).
    fn defer_remap_if_recent(&mut self, now: std::time::Instant) -> bool {
        let recent = self
            .last_remap_at
            .is_some_and(|at| now.duration_since(at) < MODEL_REMAP_SETTLE);
        if !recent {
            return false;
        }
        let since = *self.deferred_since.get_or_insert(now);
        // Bounded trailing: each round pushes the deadline back but never past
        // `MODEL_REMAP_MAX_DEFER`, or a continuous edit stream would defer publish forever.
        if now.duration_since(since) >= MODEL_REMAP_MAX_DEFER {
            return false;
        }
        let deadline = (now + MODEL_REMAP_DEADLINE).min(since + MODEL_REMAP_MAX_DEFER);
        self.deferred_remap = true;
        self.remap_deadline = Some(deadline);
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Debug,
            "ara.remap.coalesced",
            format_args!(
                "[ara] endEditing coalesced into the current remap window; publishing within {} ms",
                MODEL_REMAP_DEADLINE.as_millis()
            ),
        );
        true
    }

    fn remap_and_log(&mut self) {
        let _startup_span = crate::startup::Span::new("ara.remap", self.session.id, 0);
        let mut stage = RemapStage::new();
        // Round timing (see `DocumentSession::model_rounds`); before every early return.
        let round_started = std::time::Instant::now();
        let round = self.session.bump_model_round();
        self.sync_session_derived_tables();
        stage.lap("derived-tables");
        // Orphaned authority is deliberately not reclaimed here. Authority is keyed by
        // root track, and a track without regions this round is normal (plug-in just
        // inserted, items all deleted, host still delivering geometry); deleting runs on
        // that signal would discard the user's curves. `EditState::apply` keeps entries it
        // cannot bind and does not apply them.
        if self.remap_is_redundant() {
            self.model_dirty = false;
            // T23: an unchanged model is also a successful close; clear the deadline too.
            self.session.note_model_clean();
            // Normal-path trace: gated by log level, not rate-limited (see `view.rs::EnterExit`).
            log::debug!(
                "[ara] endEditing delivered an unchanged model ({} region(s)); \
                 the published timeline is kept without a re-map",
                self.remap_stamp.as_ref().map_or(0, Vec::len)
            );
            self.log_model_round(round, round_started, false);
            // Keep the prepare queue running: the host may have just granted PCM access.
            self.session.prepare_renderers();
            return;
        }
        let fingerprint = self.remap_fingerprint();
        let session = self.session.clone();
        // Host thread must not block: `document.transaction` is held by the editor actor (see
        // `host_query_transaction`). When it is busy, skip the whole round; `model_dirty` stays
        // true and the next callback reruns the same model.
        let Some(transaction) = session.host_query_transaction() else {
            // WP-9: after skipping, schedule the next attempt ourselves (`deferred_remap` +
            // `remap_deadline`, plus `forced_model_flush` for the plugin-side timeout channel
            // checked by `request_settle_if_overdue`); see the design notes.
            self.deferred_remap = true;
            self.remap_deadline = Some(std::time::Instant::now() + MODEL_REMAP_DEADLINE);
            self.session
                .forced_model_flush
                .store(true, std::sync::atomic::Ordering::Release);
            static REMAP_RETRIES: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            let total = REMAP_RETRIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "lock.skipped.remap",
                format_args!(
                    "[lock] skipped document.transaction for the model remap on the host thread; \
                     a retry is scheduled in {} ms (total={total})",
                    MODEL_REMAP_DEADLINE.as_millis()
                ),
            );
            return;
        };
        let mut document = self.document.clone();
        document.playback_regions = document
            .playback_regions
            .into_iter()
            .enumerate()
            .filter(|(index, _)| !self.destroyed_regions.contains(index))
            .map(|(_, region)| region)
            .collect();
        // Inject the project sample rate (ARA has none) from the first non-zero renderer
        // `setupProcessing` rate; see the design notes.
        document.project_sample_rate = session
            .renderer_owners()
            .into_iter()
            .map(|owner| owner.setup_sample_rate())
            .find(|rate| *rate > 0.0);
        // Identity from region key + sequence persistentID: position-derived ids shift after
        // host deletes/reorders (see `MappingIdentities`).
        let live_keys: Vec<u64> = self
            .region_keys
            .iter()
            .enumerate()
            .filter(|(slot, _)| !self.destroyed_regions.contains(slot))
            .map(|(_, key)| *key)
            .collect();
        let identities = mapping::MappingIdentities {
            region_keys: live_keys,
            // Destroyed slots are not filtered (that would shift later identities); they keep
            // an empty string and `live_sequences` says "generate no track".
            sequence_ids: self.sequence_persistent_ids.clone(),
            live_sequences: (0..self.sequence_persistent_ids.len())
                .map(|slot| !self.destroyed_sequences.contains(&slot))
                .collect(),
        };
        stage.lap("model-copy");
        // Whether this round really produced output: set at the end of `Ok`, so a mapping
        // failure reports `changed = false`.
        let mut published = false;
        match mapping::ara_document_to_rows(&document, Some(&identities)) {
            Ok(mapped) => {
                let mapping::MappingRows {
                    tracks: region_tracks,
                    rows: region_rows,
                    clip_regions,
                    skipped,
                } = mapped;
                let _ = &clip_regions;
                // Store the assembly inputs through the single write entry
                // `DocumentSession::replace_region_rows`; clips are produced only by
                // `rebuild_timeline_locked`.
                self.session
                    .replace_region_rows(region_rows.clone(), region_tracks.clone());
                stage.lap("map");
                self.session
                    .ara_model_seen
                    .store(true, std::sync::atomic::Ordering::Release);
                if !skipped.is_empty() {
                    // A per-region skip is local: log it and keep the session usable.
                    log::warn!(
                        "[ara] skipped {} of {} playback region(s): {}",
                        skipped.len(),
                        document.playback_regions.len(),
                        skipped
                            .iter()
                            .map(|s| format!("{}:{}", s.index, s.reason.as_str()))
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                }
                // Tell the UI too (see `DocumentSession::skipped_regions`).
                *self.session.skipped_regions.lock_or_recover() = skipped
                    .iter()
                    .map(|s| (s.index, s.reason.as_str().to_owned()))
                    .collect();
                // Neither the default compose switch nor clip identity is written here: track
                // defaults are seeded by `DocumentSession::rebuild_timeline_locked`, and
                // `clip_ids` has that assembly as its only writer (see the design notes).
                // Lock order: `transaction` is held; `transaction -> edits -> timeline -> host
                // facts` makes taking `edits` legal.
                //
                // Identity is built only from real region-to-sequence edges and host
                // persistentIDs, never inferred from names or ordinals.
                let mut bindings: crate::state_channel::TrackBindings = region_tracks
                    .iter()
                    .map(|t| (t.id.clone(), vec![]))
                    .collect();
                for row in &region_rows {
                    // No unwrap: a panic here would be a hard panic inside the host.
                    if let Some(members) = bindings.get_mut(&row.track_id) {
                        members.push((row.modification_id.clone(), row.source_id.clone()));
                    }
                }
                for members in bindings.values_mut() {
                    members.sort();
                    members.dedup();
                }
                *self.session.track_bindings.lock_or_recover() = bindings.clone();
                // Host getters may re-enter ARA: publish the base graph (region form, one clip
                // per region) and release the transaction before the host inventory.
                if let Err(error) = self.session.rebuild_timeline_locked() {
                    log::error!("[ara] timeline assembly failed before the inventory: {error}");
                }
                stage.lap("assemble-regions");
                drop(transaction);
                for owner in self.session.renderer_owners() {
                    owner.refresh_host_state_for_model();
                }
                stage.lap("refresh-owners");
                // Register only, do not enumerate (host main thread); the document gate closes
                // once on the next beat.
                self.session
                    .note_structure_change(crate::render::document::StructureChange::EditSession);
                stage.lap("structure-note");
                let Some(transaction) = session.host_query_transaction() else {
                    // Model still dirty: the next callback reruns this block.
                    return;
                };
                stage.lap("wait-transaction");
                // Inventory is back: assemble again; clips become item-shaped here.
                if let Err(error) = self.session.rebuild_timeline_locked() {
                    log::error!("[ara] timeline assembly failed after the inventory: {error}");
                }
                stage.lap("assemble-items");
                let timeline = self
                    .session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline)
                    .clone()
                    .unwrap_or_default();
                // Record the active take GUID at the moment of the grant.
                {
                    let items = self.session.region_items_snapshot();
                    let take_by_item = {
                        let tracks = self.session.ui_tracks_snapshot();
                        tracks
                            .values()
                            .flat_map(|track| &track.items)
                            .map(|item| {
                                (item.geometry.item_id.clone(), item.geometry.take_id.clone())
                            })
                            .collect::<std::collections::HashMap<_, _>>()
                    };
                    // Also the source file path, the fallback identity (see
                    // `DocumentSession::authorized_sources`).
                    let source_by_item = {
                        let tracks = self.session.ui_tracks_snapshot();
                        tracks
                            .values()
                            .flat_map(|track| &track.items)
                            .filter_map(|item| {
                                item.geometry
                                    .source_file_name
                                    .clone()
                                    .map(|name| (item.geometry.item_id.clone(), name))
                            })
                            .collect::<std::collections::HashMap<_, _>>()
                    };
                    let mut takes = self.session.authorized_takes.lock_or_recover();
                    let mut sources = self.session.authorized_sources.lock_or_recover();
                    // Grants follow the item via the assembler's `spans` (looped items never bind).
                    let spans = self.session.assembly_spans.lock_or_recover().clone();
                    for (clip_id, row_indices) in &spans {
                        let Some(item) = crate::editor::workspace::host_item_guid(clip_id) else {
                            continue;
                        };
                        for index in row_indices {
                            let Some(row) = region_rows.get(*index) else {
                                continue;
                            };
                            if row.key == 0 {
                                continue;
                            }
                            if let Some(take) = take_by_item.get(item) {
                                takes.insert(row.key, take.clone());
                            }
                            if let Some(source) = source_by_item.get(item) {
                                sources.insert(row.key, source.clone());
                            }
                        }
                    }
                    // No `clear()`: a key missing from one remap does not mean the grant is gone.
                    for (key, item) in items.iter() {
                        if let Some(take) = take_by_item.get(item) {
                            takes.insert(*key, take.clone());
                        }
                        if let Some(source) = source_by_item.get(item) {
                            sources.insert(*key, source.clone());
                        }
                    }
                }
                {
                    let mut edits = self
                        .session
                        .edits
                        .lock_or_recover_ranked(sync::LockRank::Edits);
                    if !edits.needs_rebind {
                        // Single geometry-transaction entry: split/trim produce no Move, so no
                        // curve is copied or resampled.
                        let frame = self.session.geometry_frame(&timeline, true);
                        if let Err(error) = self
                            .session
                            .reconcile_parameter_geometry_locked(&frame, &mut edits)
                        {
                            // Only this round's parameter placement is affected; retried.
                            log::error!("[ara] source parameter geometry deferred: {error}");
                        }
                        // A track without active regions may merely be muted; keep its curves.
                        edits
                            .tracks
                            .retain(|track| bindings.contains_key(&track.id));
                    } else {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "ara.rebind.stuck",
                            format_args!(
                                "[ara] parameter geometry skipped: the loaded edit state still asks \
                                 for a rebind ({} authority root(s)).",
                                edits.authority.roots.len()
                            ),
                        );
                    }
                }
                // Media derivation must precede the parameter projection.
                self.register_split_media();
                stage.lap("geometry");
                if let Err(error) = self
                    .session
                    .edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .reconcile(&bindings)
                {
                    log::error!("[ara] edit identity unresolved: {error}");
                }
                log::info!("{}", mapping::summary_line(&document, &timeline));
                // Deduplicated by change (see `clip_starts_line`, first 8 only).
                {
                    let starts = mapping::clip_starts_line(&timeline);
                    hifishifter_kernel::log_limiter::emit_on_change(
                        log::Level::Info,
                        "ara.clip-starts",
                        starts.as_str(),
                        || starts.clone(),
                    );
                }
                // T8: one graph reading per close (creates seen / rejected).
                {
                    let summary = self.ledger.summary();
                    let mut last = self.last_graph_summary.lock_or_recover();
                    if last.as_deref() != Some(summary.as_str()) {
                        log::info!("[ara] {summary}");
                        *last = Some(summary);
                    }
                }
                self.log_published_revisions(&timeline);
                self.log_identity_readings(&timeline);
                self.timeline = Some(timeline);
                // Record the fingerprint only on a successful publish, so failure retries.
                self.remap_stamp = Some(fingerprint);
                self.model_dirty = false;
                self.session.note_model_clean();
                self.publish_readiness();
                stage.lap("publish");
                // After releasing the lock: keep this out of the writer critical section.
                drop(transaction);
                published = true;
            }
            Err(err) => {
                // Log it. Only document-level structural errors reach here: keep a published
                // timeline and keep serving; `ready=false` only when nothing was ever mapped.
                log::error!("[ara] mapping failed: {err:?}");
                if self.timeline.is_none() {
                    // Named writer of `model_settled` (`DocumentSession::mark_model_unsettled`).
                    self.session.mark_model_unsettled();
                    return;
                }
                log::warn!(
                    "[ara] keeping the previously published timeline; the host model will be \
                     re-mapped on the next edit"
                );
                // Release: `prepare_renderers()` takes the same non-reentrant `transaction`.
                drop(transaction);
            }
        }
        if published {
            self.log_model_round(round, round_started, true);
            // A real close resets the round counter.
            self.session.reset_model_rounds();
        }
        self.session.prepare_renderers();
        // Import promotion runs after publish and `prepare_renderers`. The snapshot must not
        // block (host thread; `ui_tracks` may be held): skip the round, promotion retries.
        match self.session.import_claims() {
            Some(claims) => self.session.publish_pending_imports(&claims),
            None => {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Debug,
                    "ara.import-claims.deferred",
                    format_args!(
                        "[ara] import claims deferred: the inventory is held by another thread"
                    ),
                );
            }
        }
    }

    /// One edge-triggered line: callbacks, duration and whether the round produced output.
    fn log_model_round(&self, round: u64, started: std::time::Instant, changed: bool) {
        let callbacks = self.session.take_model_callbacks();
        let revision = self
            .session
            .revision
            .load(std::sync::atomic::Ordering::Acquire);
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "ara.model.round",
            (revision, round, changed),
            || {
                format!(
                    "[ara] model round gen={revision} rounds={round} callbacks={callbacks} \
                     elapsed_ms={} changed={changed}",
                    started.elapsed().as_millis()
                )
            },
        );
    }

    /// Records one round's duration; leaves a `[pub]` line only when over budget.
    fn note_publish_round(
        &mut self,
        elapsed: std::time::Duration,
        merged: bool,
        was_deferred: bool,
    ) {
        self.publish_budget.rounds = self.publish_budget.rounds.saturating_add(1);
        if merged {
            self.publish_budget.merged = self.publish_budget.merged.saturating_add(1);
        }
        if !merged && was_deferred {
            self.publish_budget.deferred = self.publish_budget.deferred.saturating_add(1);
        }
        let ms = elapsed.as_millis() as u64;
        if ms <= HOST_CALLBACK_BUDGET_MS {
            return;
        }
        self.publish_budget.budget_hit = self.publish_budget.budget_hit.saturating_add(1);
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Warn,
            "ara.publish.budget",
            (self.publish_budget.budget_hit, ms / 10),
            || {
                format!(
                    "[pub] rounds={} merged={} deferred={} budget_hit={} elapsed_ms={ms} \
                     (end_editing held the host thread past its {HOST_CALLBACK_BUDGET_MS} ms budget)",
                    self.publish_budget.rounds,
                    self.publish_budget.merged,
                    self.publish_budget.deferred,
                    self.publish_budget.budget_hit,
                )
            },
        );
    }

    /// T-A0-5: one line on the identity chain (do the authorities still recognise these clips).
    fn log_identity_readings(&self, timeline: &TimelineState) {
        let live: Vec<u64> = self
            .region_keys
            .iter()
            .enumerate()
            .filter(|(slot, _)| !self.destroyed_regions.contains(slot))
            .map(|(_, key)| *key)
            .collect();
        let bound = {
            let items = self.session.region_items_snapshot();
            live.iter().filter(|key| items.contains_key(key)).count()
        };
        let (authorities, derived, unbound) = {
            let edits = self
                .session
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits);
            (
                edits.authority.roots.len(),
                edits.authority.run_count(),
                edits.unbound.len(),
            )
        };
        let unmatched = live.len().saturating_sub(bound);
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Info,
            "ara.identity.readings",
            (
                live.len(),
                bound,
                unmatched,
                timeline.clips.len(),
                authorities,
                derived,
                unbound,
            ),
            || {
                format!(
                    "[ara] identity: regions={} bound={bound} unmatched={unmatched} clips={} \
                     authorities={authorities} derived={derived} unbound={unbound}",
                    live.len(),
                    timeline.clips.len(),
                )
            },
        );
    }

    /// One line on which versions the readers see after a close.
    fn log_published_revisions(&self, timeline: &TimelineState) {
        // Read the atomics directly instead of `editor_versions()`, which takes the document
        // `transaction` lock; no hidden lock-order dependency.
        let edits_revision = self
            .session
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .revision;
        let model_revision = self.session.revision.load(Ordering::Acquire);
        let scope_revision = self.session.scope_revision.load(Ordering::Acquire);
        let ready = self.session.model_settled.load(Ordering::Acquire);
        let editing = self.session.editing_session.load(Ordering::Acquire);
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Info,
            "ara.end-editing.published",
            (
                timeline.clips.len(),
                model_revision,
                edits_revision,
                scope_revision,
                ready,
                editing,
            ),
            || {
                format!(
                    "[ara] endEditing published: regions={} model_rev={model_revision} edit_rev={edits_revision} \
                     scope_rev={scope_revision} settled={ready} editing={editing}",
                    timeline.clips.len(),
                )
            },
        );
    }
}

impl ModelHandle {
    /// Called from the ARA model thread: drains the host-thread queue (only playback requests
    /// may be queued, see `editor::host_threads::PlaybackRequest`).
    fn service_model_thread(&self) {
        crate::host::marshal::pump();
    }
}

impl DocumentLifecycle for ModelHandle {
    type Document = ();

    fn create_document(
        &mut self,
        context: &CreateContext,
        properties: DocumentProperties,
    ) -> Result<Self::Document, AraError> {
        self.generation = Some(context.generation());
        *self.session.generation.lock_or_recover() = self.generation;
        self.document.document_name = properties.name().unwrap_or("").to_string();
        log::info!(
            "[ara] document controller created: apiGeneration={:?}",
            context.generation()
        );
        Ok(())
    }

    /// Records the host edit session, distinguishing "host did not notify" from "delegate
    /// callback not handled". Does not `clear_renderers()` here (see the design notes).
    fn begin_editing(&mut self, _document: &mut Self::Document) -> Result<(), AraError> {
        let _host_thread = crate::host::RoleGuard::enter(crate::host::HostThreadRole::AraModel);
        let _callback = crate::host::AraCallbackGuard::enter("begin_editing");
        // Merge-ratio denominator (see `DocumentSession::model_callbacks`).
        self.session.note_model_callback();
        self.service_model_thread();
        self.editing = true;
        // G5: an archive payload arriving in a session is an undo/redo (overwrite).
        self.session.set_in_edit_session(true);
        // T23: also record the start time (the session age decides "host will not close it").
        self.session.note_editing_started();
        log::info!("[ara] begin_editing");
        Ok(())
    }

    fn end_editing(
        &mut self,
        _document: &mut Self::Document,
        _host: &HostContentScope<'_, '_>,
    ) -> Result<(), AraError> {
        let _host_thread = crate::host::RoleGuard::enter(crate::host::HostThreadRole::AraModel);
        let _callback = crate::host::AraCallbackGuard::enter("end_editing");
        self.session.note_model_callback();
        crate::host::mark_progress("end_editing:prune_source_reads");
        self.source_reads.retain(|_, job| !job.finished());
        self.retired_source_reads.retain(|(_, job)| !job.finished());
        self.service_model_thread();
        self.editing = false;
        self.session.set_in_edit_session(false);
        self.session.note_editing_finished();
        // One invalidation for the whole batch; before assembly (`clear_renderers` resets `ready`).
        self.session.flush_content_invalidation();
        // Stall-watchdog stage mark (see host::stall_watch).
        crate::host::mark_progress("end_editing:remap_and_log");
        // The model remap stays on the ARA thread, not on the structure gate.
        let rollup_started = std::time::Instant::now();
        let was_deferred = self.deferred_remap;
        let now = std::time::Instant::now();
        let merged = self.defer_remap_if_recent(now);
        if !merged {
            self.publish_remap_now(now);
        }
        self.note_publish_round(rollup_started.elapsed(), merged, was_deferred);
        Ok(())
    }

    fn destroy_document(&mut self, _document: Self::Document) {
        // Merge-window leftovers are void after destroy.
        self.deferred_remap = false;
        self.deferred_since = None;
        self.remap_deadline = None;
        self.last_remap_at = None;
        self.session.close();
        region_owners()
            .lock_or_recover()
            .remove_document(self.document_id);
        log::info!("[ara] document destroyed");
    }

    fn flush_pending_model_updates(&mut self) -> bool {
        let _host_thread = crate::host::RoleGuard::enter(crate::host::HostThreadRole::AraModel);
        self.service_model_thread();
        // Install the head/tail snapshot left by region changes before the host's next query.
        self.flush_pending_head_tail();
        let now = std::time::Instant::now();
        let deferred_due = self.deferred_remap && self.remap_deadline.is_none_or(|at| now >= at);
        if !self.model_dirty && !deferred_due {
            return false;
        }
        if self.deferred_remap && !deferred_due {
            return false;
        }
        log::info!("[ara] flushing pending model changes without endEditing");
        crate::host::mark_progress("flush_pending_model_updates:remap_and_log");
        self.publish_remap_now(now);
        true
    }

    /// T23: takes the plugin-side "force-close the edit session" request (atomic `swap`:
    /// consumed exactly once).
    fn take_forced_edit_close(&mut self) -> bool {
        self.service_model_thread();
        self.session
            .forced_edit_close
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    /// T23: takes the "flush the pending model changes once" request.
    fn take_forced_model_flush(&mut self) -> bool {
        self.session
            .forced_model_flush
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }
}

impl MusicalContexts for ModelHandle {
    type MusicalContext = ();

    fn create_musical_context(
        &mut self,
        _context: &CreateContext,
        properties: MusicalContextProperties,
        host: &HostContentScope<'_, '_>,
    ) -> Result<Self::MusicalContext, AraError> {
        self.mark_model_dirty();
        self.document.musical_contexts.push(AraMusicalContext {
            name: properties.name().map(str::to_owned),
            region_sequences: Vec::new(),
        });
        // Read here: the only reliable arrival point; unreadable stays `None` (VST3 tempo).
        self.session
            .set_host_tempo_map(read_host_musical_content(host));
        Ok(())
    }

    fn update_musical_context(
        &mut self,
        _state: &mut Self::MusicalContext,
        properties: MusicalContextProperties,
        _host: &HostContentScope<'_, '_>,
    ) -> Result<(), AraError> {
        // The name is document-level display information; it lands on the first context.
        self.mark_model_dirty();
        if let Some(context) = self.document.musical_contexts.first_mut() {
            context.name = properties.name().map(str::to_owned);
        }
        Ok(())
    }

    fn update_musical_context_content(
        &mut self,
        _state: &mut Self::MusicalContext,
        range: Option<ContentTimeRange>,
        flags: ContentUpdateScopes,
        host: &HostContentScope<'_, '_>,
    ) -> Result<(), AraError> {
        // A host tempo change arrives here: re-read the tempo map (the projection cache is
        // keyed on it); `playback_rate` follows via `update_playback_region`.
        log::info!(
            "[ara] musical_context content updated: range={:?} scopes={:?}",
            range,
            flags
        );
        self.mark_model_dirty();
        self.session
            .set_host_tempo_map(read_host_musical_content(host));
        self.sync_session_derived_tables();
        Ok(())
    }

    fn destroy_musical_context(&mut self, _state: Self::MusicalContext) {
        self.mark_model_dirty();
        // Sequences under a deleted context vanish with it. Only the last context is handled
        // (symmetric with `create_region_sequence`).
        if self.document.musical_contexts.len() > 1 {
            self.document.musical_contexts.pop();
        }
        log::info!("[ara] musical_context destroyed");
        self.sync_session_derived_tables();
    }
}

/// The real tempo map and bar signatures the host supplies through the ARA musical context
/// (see `HostTempoMap` in the design notes for why they are really read).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct HostTempoMap {
    /// `(seconds, BPM)`, ascending.
    pub tempo: Vec<(f64, f64)>,
    /// `(seconds, numerator, denominator)`, ascending.
    pub meter: Vec<(f64, u32, u32)>,
}

impl HostTempoMap {
    /// BPM at a time (last point not later than it; the first point when earlier than all).
    pub(crate) fn bpm_at(&self, position_sec: f64) -> Option<f64> {
        self.tempo
            .iter()
            .rev()
            .find(|(at, _)| *at <= position_sec + 1e-9)
            .or_else(|| self.tempo.first())
            .map(|(_, bpm)| *bpm)
    }

    pub(crate) fn meter_at(&self, position_sec: f64) -> Option<(u32, u32)> {
        self.meter
            .iter()
            .rev()
            .find(|(at, _, _)| *at <= position_sec + 1e-9)
            .or_else(|| self.meter.first())
            .map(|(_, numerator, denominator)| (*numerator, *denominator))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tempo.is_empty() && self.meter.is_empty()
    }
}

/// Converts a quarter-note position to seconds by piecewise-linear tempo segments.
fn quarters_to_seconds(tempo: &[(f64, f64, f64)], quarter: f64) -> Option<f64> {
    // `tempo` is `(seconds, quarter notes, bpm)`, ascending by quarter.
    let first = tempo.first()?;
    if quarter <= first.1 {
        return Some(first.0);
    }
    for pair in tempo.windows(2) {
        let (sec0, q0, bpm) = pair[0];
        let (sec1, q1, _) = pair[1];
        if quarter <= q1 {
            if bpm <= 0.0 {
                return Some(sec0);
            }
            return Some(sec0 + (quarter - q0) * 60.0 / bpm);
        }
        let _ = sec1;
    }
    // After the last point: extrapolate.
    let (sec, q, bpm) = *tempo.last()?;
    if bpm <= 0.0 {
        return Some(sec);
    }
    Some(sec + (quarter - q) * 60.0 / bpm)
}

/// Reads the host's tempo map and time signatures; `None` when unreadable (single-point tempo).
fn read_host_musical_content(host: &HostContentScope<'_, '_>) -> Option<HostTempoMap> {
    let Some(context) = host.current_musical_context() else {
        log::info!("[ara] musical content: no current context in this scope");
        return None;
    };
    for (name, grade) in [
        ("tempo", host.musical_context_grade::<Tempo>(context)),
        (
            "bar_signatures",
            host.musical_context_grade::<BarSignatures>(context),
        ),
        (
            "key_signatures",
            host.musical_context_grade::<KeySignatures>(context),
        ),
    ] {
        match grade {
            Ok(grade) => log::info!("[ara] musical content {name}: grade={grade:?}"),
            Err(error) => log::info!("[ara] musical content {name}: unavailable ({error})"),
        }
    }

    // BPM derives from adjacent points.
    let mut raw_tempo: Vec<(f64, f64, f64)> = Vec::new();
    match host.musical_context::<Tempo>(context, None) {
        Ok(mut reader) => {
            for index in 0..reader.len() {
                let Ok(event) = reader.event(index) else {
                    continue;
                };
                raw_tempo.push((event.time_position(), event.quarter_position(), 0.0));
            }
        }
        Err(error) => log::info!("[ara] tempo entries unavailable: {error}"),
    }
    raw_tempo.sort_by(|a, b| a.1.total_cmp(&b.1));
    raw_tempo.dedup_by(|a, b| (a.1 - b.1).abs() < 1e-9);
    for index in 0..raw_tempo.len() {
        let bpm = if index + 1 < raw_tempo.len() {
            let (sec0, q0, _) = raw_tempo[index];
            let (sec1, q1, _) = raw_tempo[index + 1];
            let dq = q1 - q0;
            let dt = sec1 - sec0;
            if dq > 1e-9 && dt > 1e-9 {
                60.0 * dq / dt
            } else {
                0.0
            }
        } else {
            0.0
        };
        raw_tempo[index].2 = bpm;
    }
    // The last segment reuses the previous segment's speed.
    if raw_tempo.last().is_some_and(|(_, _, bpm)| *bpm <= 0.0) {
        let previous = raw_tempo
            .iter()
            .rev()
            .find(|(_, _, bpm)| *bpm > 0.0)
            .map(|(_, _, bpm)| *bpm)
            .unwrap_or(0.0);
        if let Some(last) = raw_tempo.last_mut() {
            last.2 = previous;
        }
    }
    let tempo: Vec<(f64, f64)> = raw_tempo
        .iter()
        .filter(|(_, _, bpm)| *bpm > 0.0)
        .map(|(sec, _, bpm)| (*sec, *bpm))
        .collect();

    // Bar signatures carry quarter positions only.
    let mut meter: Vec<(f64, u32, u32)> = Vec::new();
    match host.musical_context::<BarSignatures>(context, None) {
        Ok(mut reader) => {
            for index in 0..reader.len() {
                let Ok(event) = reader.event(index) else {
                    continue;
                };
                let Some(sec) = quarters_to_seconds(&raw_tempo, event.position()) else {
                    continue;
                };
                let numerator = u32::try_from(event.numerator()).unwrap_or(0);
                let denominator = u32::try_from(event.denominator()).unwrap_or(0);
                if numerator == 0 || denominator == 0 {
                    continue;
                }
                meter.push((sec, numerator, denominator));
            }
        }
        Err(error) => log::info!("[ara] bar signatures unavailable: {error}"),
    }
    meter.sort_by(|a, b| a.0.total_cmp(&b.0));

    let map = HostTempoMap { tempo, meter };
    if map.is_empty() {
        log::info!("[ara] musical content: the host supplied no tempo or bar-signature entries");
        None
    } else {
        log::info!(
            "[ara] musical content: {} tempo point(s), {} bar signature(s)",
            map.tempo.len(),
            map.meter.len()
        );
        Some(map)
    }
}

impl RegionSequences for ModelHandle {
    type RegionSequence = usize;

    fn create_region_sequence(
        &mut self,
        context: &CreateContext,
        properties: RegionSequenceProperties,
    ) -> Result<Self::RegionSequence, AraError> {
        self.mark_model_dirty();
        // First (usually only) musical context; create one if absent.
        if self.document.musical_contexts.is_empty() {
            self.document.musical_contexts.push(AraMusicalContext {
                name: None,
                region_sequences: Vec::new(),
            });
        }
        // T7: reuse a destroyed slot first so the flat vectors do not grow.
        let reused = self
            .document
            .musical_contexts
            .iter()
            .flat_map(|context| context.region_sequences.iter())
            .enumerate()
            .find(|(slot, _)| self.destroyed_sequences.contains(slot))
            .map(|(slot, _)| slot);
        let index = match reused {
            Some(index) => {
                // Overwrite the placeholder `destroy_region_sequence` kept.
                if let Some(slot) = self
                    .document
                    .musical_contexts
                    .iter_mut()
                    .flat_map(|context| context.region_sequences.iter_mut())
                    .nth(index)
                {
                    slot.name = properties.name().map(str::to_owned);
                    slot.order_index = properties.order_index();
                    slot.color = host_color_hex(properties.color());
                    slot.playback_region_count = 0;
                }
                self.destroyed_sequences.remove(&index);
                index
            }
            None => {
                let index = self
                    .document
                    .musical_contexts
                    .iter()
                    .map(|context| context.region_sequences.len())
                    .sum();
                let context_index = self.document.musical_contexts.len() - 1;
                self.document.musical_contexts[context_index]
                    .region_sequences
                    .push(AraRegionSequence {
                        name: properties.name().map(str::to_owned),
                        order_index: properties.order_index(),
                        color: host_color_hex(properties.color()),
                        playback_region_count: 0,
                    });
                index
            }
        };
        // Identity is the realtime key: `ARARegionSequenceProperties` has no persistentID
        // (`ARAInterface.h:775-793`). Without a key the mapping layer uses the position identity.
        let sequence_key = context.realtime_key().unwrap_or(0);
        // T10: overwrite a slot, never insert (`insert` would shift identities). The three tables
        // (`sequence_persistent_ids`, `sequence_refs`, `region_sequences`) must keep the same
        // length and indices. G3: claim a just-destroyed sequence's identity first.
        let identity = self
            .claim_sequence_death(properties.order_index(), properties.name())
            .unwrap_or_else(|| sequence_key.to_string());
        Self::set_sequence_slot(&mut self.sequence_persistent_ids, index, identity);
        // One-to-one with the flat slots (a region's `sequence_model_ref` maps back through it).
        Self::set_sequence_slot(&mut self.document.sequence_refs, index, sequence_key);
        if let Some(handle) = context.object_handle() {
            self.sequence_index_by_handle.insert(handle, index);
        }
        if let Some(key) = context.realtime_key() {
            self.sequence_index_by_model_ref.insert(key as usize, index);
            self.session
                .sequence_regions
                .lock_or_recover()
                .insert(key, HashSet::new());
            // An empty sequence must also count as a parameter root.
            self.session
                .sequence_track_index
                .lock_or_recover()
                .insert(key, index);
        }
        Ok(index)
    }

    fn update_region_sequence(
        &mut self,
        state: &mut Self::RegionSequence,
        properties: RegionSequenceProperties,
    ) -> Result<(), AraError> {
        self.mark_model_dirty();
        let sequences = self
            .document
            .musical_contexts
            .iter_mut()
            .flat_map(|context| context.region_sequences.iter_mut())
            .nth(*state);
        let Some(sequence) = sequences else {
            return Err(AraError::InvalidState(
                "region sequence state is not in the document",
            ));
        };
        sequence.name = properties.name().map(str::to_owned);
        sequence.order_index = properties.order_index();
        sequence.color = host_color_hex(properties.color());
        log::info!(
            "[ara] region_sequence #{state} updated: name={:?} orderIndex={}",
            sequence.name,
            sequence.order_index
        );
        self.sync_session_derived_tables();
        Ok(())
    }

    fn destroy_region_sequence(&mut self, state: Self::RegionSequence) {
        self.mark_model_dirty();
        // `region_sequences` is push-only: indices are not compacted, only the host identity is
        // erased (position identity from then on).
        self.destroyed_sequences.insert(state);
        // G3: record it as claimable before blanking; do not reorder.
        {
            let key = self
                .sequence_persistent_ids
                .get(state)
                .cloned()
                .unwrap_or_default();
            if !key.is_empty() {
                let (order, name) = self
                    .document
                    .musical_contexts
                    .iter()
                    .flat_map(|context| context.region_sequences.iter())
                    .nth(state)
                    .map(|sequence| (sequence.order_index, sequence.name.clone()))
                    .unwrap_or((0, None));
                self.remember_sequence_death(order, name, key);
            }
        }
        if let Some(id) = self.sequence_persistent_ids.get_mut(state) {
            id.clear();
        }
        // T7: erase from the ref tables too (`region_sequence_of` resolves by
        // `sequence_model_ref` first); zero, not delete, to keep indices aligned.
        if let Some(reference) = self.document.sequence_refs.get_mut(state) {
            let old = *reference;
            *reference = 0;
            if old != 0 {
                self.sequence_index_by_model_ref.remove(&(old as usize));
            }
        }
        self.sequence_index_by_handle
            .retain(|_, index| *index != state);
        if let Some(sequences) = self
            .document
            .musical_contexts
            .iter_mut()
            .flat_map(|context| context.region_sequences.iter_mut())
            .nth(state)
        {
            sequences.name = None;
            sequences.playback_region_count = 0;
        }
        // Drop the parameter root edges of the destroyed sequence.
        self.session
            .sequence_regions
            .lock_or_recover()
            .retain(|key, _| {
                self.session
                    .sequence_track_index
                    .lock_or_recover()
                    .get(key)
                    .copied()
                    != Some(state)
            });
        self.session
            .sequence_track_index
            .lock_or_recover()
            .retain(|_, index| *index != state);
        log::info!("[ara] region_sequence destroyed #{state}");
        self.sync_session_derived_tables();
    }
}

impl AudioSources for ModelHandle {
    type AudioSource = usize;

    /// A source geometry change revokes the old PCM.
    fn update_audio_source(
        &mut self,
        state: &mut Self::AudioSource,
        properties: AudioSourceProperties,
        host: &HostContentScope<'_, '_>,
    ) -> Result<(), AraError> {
        self.mark_model_dirty();
        let source = self
            .document
            .audio_sources
            .get_mut(*state)
            .ok_or(AraError::InvalidArgument("unknown source"))?;
        self.session.clear_renderers();
        self.session
            .sources
            .lock_or_recover()
            .remove(&source.persistent_id);
        self.session
            .edit_sources
            .lock_or_recover()
            .remove(&source.persistent_id);
        source.persistent_id = properties.persistent_id().to_string();
        source.name = properties.name().map(str::to_owned);
        source.sample_rate = properties.sample_rate();
        source.sample_count = properties.sample_count();
        source.channel_count = properties.channel_count();
        source.duration_seconds = source.sample_count as f64 / source.sample_rate;
        let persistent_id = source.persistent_id.clone();
        self.source_content_version_bump(&persistent_id);
        self.refresh_source_pcm(*state, host);
        Ok(())
    }

    /// Deactivation revokes the prepared PCM; re-read on restore.
    fn deactivate_audio_source(
        &mut self,
        state: &mut Self::AudioSource,
        deactivate: bool,
        host: &HostContentScope<'_, '_>,
    ) -> Result<(), AraError> {
        self.mark_model_dirty();
        if let Some(source) = self.document.audio_sources.get_mut(*state) {
            source.deactivated = deactivate;
        }
        if deactivate {
            self.session.clear_renderers();
            if let Some(source) = self.document.audio_sources.get(*state) {
                self.session
                    .edit_sources
                    .lock_or_recover()
                    .remove(&source.persistent_id);
            }
        }
        // Both directions: reactivation must re-read the PCM.
        self.refresh_source_pcm(*state, host);
        Ok(())
    }

    /// Destroying a source revokes access and snapshots.
    fn destroy_audio_source(&mut self, state: Self::AudioSource, host: &HostContentScope<'_, '_>) {
        self.cancel_source_read(state);
        self.mark_model_dirty();
        self.session.clear_renderers();
        if let Some(source) = self.document.audio_sources.get(state) {
            self.session
                .edit_sources
                .lock_or_recover()
                .remove(&source.persistent_id);
        }
        // T7: destruction is one of the cases where published PCM vanishes.
        if let Some(source) = self.document.audio_sources.get(state) {
            self.session
                .source_states
                .lock_or_recover()
                .remove(&source.persistent_id);
        }
        if let Some(source) = self.document.audio_sources.get_mut(state) {
            source.sample_access_enabled = false;
        }
        self.refresh_source_pcm(state, host);
    }

    fn retry_failed_source_read(
        &mut self,
        state: &mut Self::AudioSource,
        host: &HostContentScope<'_, '_>,
    ) -> bool {
        let Some(source) = self.document.audio_sources.get(*state) else {
            return false;
        };
        let id = source.persistent_id.clone();
        let readable = source.sample_access_enabled && !source.deactivated;
        if !readable {
            return false;
        }
        // T9: retry also covers "readable but no PCM"; driven by the bridge, 1 s limit.
        let needs_read = {
            let states = self.session.source_states.lock_or_recover();
            states.get(&id) != Some(&crate::render::document::SourceState::Published)
        };
        if !needs_read {
            return false;
        }
        self.refresh_source_pcm(*state, host);
        !self
            .session
            .source_failures
            .lock_or_recover()
            .contains_key(&id)
    }

    fn create_audio_source(
        &mut self,
        context: &CreateContext,
        properties: AudioSourceProperties,
        _host: &HostContentScope<'_, '_>,
    ) -> Result<Self::AudioSource, AraError> {
        self.mark_model_dirty();
        let persistent_id = properties.persistent_id().to_string();
        let sample_rate = properties.sample_rate();
        let sample_count = properties.sample_count();
        let index = self.document.audio_sources.len();
        self.document.audio_sources.push(AraAudioSource {
            persistent_id: persistent_id.clone(),
            name: properties.name().map(str::to_owned),
            sample_rate,
            sample_count,
            // Derived: the ARA object model has no duration field.
            duration_seconds: if sample_rate > 0.0 {
                sample_count as f64 / sample_rate
            } else {
                0.0
            },
            channel_count: properties.channel_count(),
            sample_access_enabled: false,
            deactivated: false,
        });
        if let Some(handle) = context.object_handle() {
            self.source_index_by_handle.insert(handle, index);
        }
        log::info!(
            "[ara] audio_source #{index}: persistentID={persistent_id} sampleRate={sample_rate} sampleCount={sample_count}"
        );
        Ok(index)
    }

    fn update_audio_source_content(
        &mut self,
        state: &mut Self::AudioSource,
        _range: Option<ContentTimeRange>,
        _flags: ContentUpdateScopes,
        host: &HostContentScope<'_, '_>,
    ) -> Result<(), AraError> {
        // Content changed: the version advances (design 4.5).
        self.mark_model_dirty();
        // T-A1-4: not revoked during playback (the old snapshot beats silence).
        if !self.session.realtime_playing() {
            self.session.clear_renderers();
        }
        // T12: only advance the version; `refresh_source_pcm` replaces the copy after reading.
        let persistent_id = self
            .document
            .audio_sources
            .get(*state)
            .map(|source| source.persistent_id.clone())
            .unwrap_or_default();
        self.source_content_version_bump(&persistent_id);
        self.refresh_source_pcm(*state, host);
        Ok(())
    }

    fn enable_audio_source_samples_access(
        &mut self,
        state: &mut Self::AudioSource,
        enable: bool,
        host: &HostContentScope<'_, '_>,
    ) -> Result<(), AraError> {
        if let Some(source) = self.document.audio_sources.get_mut(*state) {
            source.sample_access_enabled = enable;
        }
        // Feeds the ledger's `access=` counters.
        self.ledger.note_enable_access(enable);
        if enable {
            self.session
                .samples_access_granted
                .store(true, std::sync::atomic::Ordering::Release);
        }
        log::info!("[ara] audio_source samples_access enable={enable}");
        self.refresh_source_pcm(*state, host);
        Ok(())
    }
}

impl ModelHandle {
    fn cancel_source_read(&mut self, index: usize) {
        if let Some(job) = self.source_reads.remove(&index) {
            job.cancel(&self.session);
            self.retired_source_reads.push((index, job));
        }
    }

    /// Refreshes a source's PCM after an authorization/content change. Published PCM vanishes
    /// only on destruction, a new ready version or close; "temporarily unreadable" keeps the
    /// previous copy (see the design notes).
    fn refresh_source_pcm(&mut self, index: usize, host: &HostContentScope<'_, '_>) {
        // T-A1-4: also runs on the 1 s retry; revoke only when held PCM becomes unreadable.
        let Some(source) = self.document.audio_sources.get(index).cloned() else {
            return;
        };
        self.retired_source_reads
            .retain(|(source, job)| *source != index || !job.finished());
        let version = self.source_content_version(&source.persistent_id);
        let id = source.persistent_id.clone();
        let readable = source.sample_access_enabled && !source.deactivated;
        if !readable {
            self.cancel_source_read(index);
            // T7: revoke the render entry, keep the edit-side copy (UI waveform source).
            self.session.sources.lock_or_recover().remove(&id);
            // B5: `Revoked` only when we hold the PCM (never granted is not revoked).
            let had_pcm = {
                // Lock order: `edit_sources` before `source_states` (as in `publish_readiness`).
                self.session
                    .edit_sources
                    .lock_or_recover()
                    .contains_key(&id)
            };
            if had_pcm {
                // Access withdrawn: input really lost.
                self.session.revoke_renderers();
            }
            let mut states = self.session.source_states.lock_or_recover();
            if had_pcm {
                states.insert(id, crate::render::document::SourceState::Revoked);
            } else {
                states.remove(&id);
            }
            drop(states);
            self.publish_readiness();
            if !self.editing {
                self.session.prepare_renderers();
            }
            return;
        }
        if self.source_reads.get(&index).is_some_and(|job| {
            job.matches(
                version,
                usize::try_from(source.sample_count).unwrap_or(0),
                source.channel_count.max(1) as usize,
                source.sample_rate as u32,
            ) && !job.finished()
        }) {
            return;
        }
        if self.source_reads.get(&index).is_some_and(|job| {
            !job.matches(
                version,
                usize::try_from(source.sample_count).unwrap_or(0),
                source.channel_count.max(1) as usize,
                source.sample_rate as u32,
            )
        }) {
            self.cancel_source_read(index);
        } else {
            self.source_reads.remove(&index);
        }
        let cached = self
            .session
            .edit_sources
            .lock_or_recover()
            .get(&id)
            .cloned();
        let current = cached.as_ref().is_some_and(|pcm| {
            pcm.version == version
                && pcm.planes.len() == source.channel_count.max(1) as usize
                && pcm.sample_rate == source.sample_rate as u32
                && pcm.planes.first().map(Vec::len) == usize::try_from(source.sample_count).ok()
        });
        if current {
            if self.session.source_states.lock_or_recover().get(&id)
                == Some(&crate::render::document::SourceState::Published)
            {
                return;
            }
            // T7/WP-6: re-admit the cached PCM without re-reading when it still matches.
            if let Some(pcm) = cached {
                self.session
                    .sources
                    .lock_or_recover()
                    .insert(id.clone(), pcm);
                self.session
                    .source_states
                    .lock_or_recover()
                    .insert(id.clone(), crate::render::document::SourceState::Published);
                self.session.source_failures.lock_or_recover().remove(&id);
                log::info!(
                    "[ara] source {id} re-admitted the cached PCM after re-access (no read)"
                );
                self.session.note_presentation_changed();
                self.publish_readiness();
                if self.session.model_settled.load(Ordering::Acquire) {
                    self.session.notify_render_input_changed(
                        crate::render::extension::RenderDirtyReason::SourcePublished,
                    );
                }
                if !self.editing {
                    self.session.prepare_renderers();
                }
                return;
            }
        }
        if let Ok(frames) = usize::try_from(source.sample_count) {
            if frames
                .saturating_mul(source.channel_count.max(1) as usize)
                .saturating_mul(4)
                > 64 * 1024
                && source.sample_rate == source.sample_rate.round()
            {
                match crate::render::source_reads::SourceRead::start(
                    host,
                    &self.session,
                    id.clone(),
                    frames,
                    source.channel_count.max(1) as usize,
                    source.sample_rate as u32,
                    version,
                ) {
                    Ok(Some(job)) => {
                        self.source_reads.insert(index, job);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.session
                            .source_states
                            .lock_or_recover()
                            .insert(id.clone(), crate::render::document::SourceState::Failed);
                        self.session
                            .source_failures
                            .lock_or_recover()
                            .insert(id, error);
                    }
                }
                self.publish_readiness();
                return;
            }
        }
        let result = usize::try_from(source.sample_count)
            .ok()
            .filter(|_| source.sample_rate == source.sample_rate.round())
            .ok_or(AraError::InvalidArgument("unsupported sample geometry"))
            .and_then(|frames| {
                crate::render::source::read_source_pcm(
                    host,
                    frames,
                    // `.max(1)`: a host may report 0 channels meaning "unknown"; read as mono.
                    source.channel_count.max(1) as usize,
                    source.sample_rate as u32,
                    self.source_content_version(&source.persistent_id),
                )
            });
        match result {
            Ok(pcm) => {
                log::info!(
                    "[ara] host PCM ready source={index} frames={} version={}",
                    source.sample_count,
                    pcm.version
                );
                let pcm = Arc::new(pcm);
                self.session.source_failures.lock_or_recover().remove(&id);
                self.session
                    .source_states
                    .lock_or_recover()
                    .insert(id.clone(), crate::render::document::SourceState::Published);
                self.session.publish_source_pcm(id, pcm);
            }
            Err(error) => {
                // Real cause for `decorate_host_media_locked` (`source_read_failed`).
                log::warn!("[ara] host PCM unavailable: {error:?}");
                // T7: a read failure also keeps the previous copy.
                self.session
                    .source_states
                    .lock_or_recover()
                    .insert(id.clone(), crate::render::document::SourceState::Failed);
                self.session
                    .source_failures
                    .lock_or_recover()
                    .insert(id, format!("{error:?}"));
            }
        }
        self.publish_readiness();
        if !self.editing {
            self.session.prepare_renderers();
        }
    }

    /// Computes how usable the input is and publishes it to the document (T2).
    fn publish_readiness(&self) {
        let regions = self.session.regions.lock_or_recover().len();
        let with_source = self
            .session
            .regions
            .lock_or_recover()
            .values()
            .filter(|region| {
                self.session
                    .edit_sources
                    .lock_or_recover()
                    .contains_key(&region.audio_source_persistent_id)
            })
            .count();
        // Usable PCM first (see `InputVerdict::decide`).
        let usable = self.session.edit_sources.lock_or_recover().len();
        let states = self.session.source_states.lock_or_recover();
        let sources = self.document.audio_sources.len();
        let authorized = self
            .document
            .audio_sources
            .iter()
            .filter(|source| source.sample_access_enabled && !source.deactivated)
            .count();
        let published = states
            .values()
            .filter(|state| **state == crate::render::document::SourceState::Published)
            .count();
        let failed = states
            .values()
            .filter(|state| **state == crate::render::document::SourceState::Failed)
            .count();
        drop(states);
        let model_published = self
            .session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .is_some();
        // The verdict is decided only in `InputVerdict::decide`.
        let verdict =
            crate::render::document::InputVerdict::decide(sources, published, failed, usable);
        self.session
            .note_readiness(crate::render::document::InputReadiness {
                regions,
                regions_with_source: with_source,
                sources,
                sources_authorized: authorized,
                sources_published: published,
                sources_failed: failed,
                model_published,
                verdict,
            });
    }

    fn source_content_version_bump(&mut self, persistent_id: &str) {
        // Own table (folded into `RegionRow::content_generation` by `stamp_region_generations`).
        let entry = self
            .content_versions
            .entry(persistent_id.to_owned())
            .or_insert(0);
        *entry += 1;
        let version = *entry;
        log::info!("[ara] audio_source content_version {persistent_id}: {version}");
    }
}

impl ModelHandle {
    /// Host content version of a source (0 = never changed).
    pub fn source_content_version(&self, persistent_id: &str) -> u64 {
        self.content_versions
            .get(persistent_id)
            .copied()
            .unwrap_or(0)
    }

    /// Declares a source's content changed (programmatic `updateAudioSourceContent`); false for
    /// an empty id.
    pub fn note_source_content_changed(&mut self, persistent_id: &str) -> bool {
        if persistent_id.is_empty() {
            return false;
        }
        self.source_content_version_bump(persistent_id);
        let generation = self.source_content_version(persistent_id);
        // Bump and invalidate together (see `pitch_analysis::cache::content_generation`).
        for token in [
            format!("ara://{persistent_id}"),
            format!("file://{persistent_id}"),
            format!("file://ara://{persistent_id}"),
        ] {
            hifishifter_kernel::pitch_analysis::cache::note_content_generation(&token, generation);
            hifishifter_kernel::pitch_analysis::cache::invalidate_content_token(&token);
        }
        // No geometry moved: the assembly dirty flag is not set.
        true
    }
}

impl AudioModifications for ModelHandle {
    type AudioModification = usize;
    /// Same type as `AudioSources::AudioSource` (local patch).
    type AudioSource = usize;

    fn create_audio_modification(
        &mut self,
        context: &CreateContext,
        source: &Self::AudioSource,
        properties: AudioModificationProperties,
    ) -> Result<Self::AudioModification, AraError> {
        self.mark_model_dirty();
        let persistent_id = properties.persistent_id().to_string();
        // The modification-to-source edge comes from the local patch's trait parameter.
        let audio_source_persistent_id = self
            .document
            .audio_sources
            .get(*source)
            .map(|s| s.persistent_id.clone())
            .unwrap_or_default();
        let index = self.document.audio_modifications.len();
        self.document
            .audio_modifications
            .push(AraAudioModification {
                persistent_id: persistent_id.clone(),
                audio_source_persistent_id,
            });
        // Trace: create vs clone decides whether the new half has a parent to inherit from.
        log::info!(
            "[ara] createAudioModification #{index} persistentID={persistent_id} \
             (no parent: parameters start empty)"
        );
        if let Some(handle) = context.object_handle() {
            self.modification_index_by_handle.insert(handle, index);
            // Both keys are known only now (see `DocumentSession::notify_parameters_changed`).
            self.session
                .register_modification_handle(&persistent_id, handle);
        }
        Ok(index)
    }

    fn clone_audio_modification(
        &mut self,
        context: &CreateContext,
        source: &Self::AudioModification,
        audio_source: &Self::AudioSource,
        properties: AudioModificationProperties,
    ) -> Result<Self::AudioModification, AraError> {
        self.mark_model_dirty();
        // Paired with `create_audio_modification`: shows which primitive the host used.
        log::info!(
            "[ara] cloneAudioModification from #{source} -> persistentID={}",
            properties.persistent_id()
        );
        // A cloned modification shares the source (several clips under one `Clip.source_path`).
        let mut cloned = self
            .document
            .audio_modifications
            .get(*source)
            .cloned()
            .unwrap_or_default();
        let parent_persistent_id = cloned.persistent_id.clone();
        cloned.persistent_id = properties.persistent_id().to_string();
        cloned.audio_source_persistent_id = self
            .document
            .audio_sources
            .get(*audio_source)
            .map(|s| s.persistent_id.clone())
            .unwrap_or_else(|| cloned.audio_source_persistent_id.clone());
        let child_persistent_id = cloned.persistent_id.clone();
        let index = self.document.audio_modifications.len();
        self.document.audio_modifications.push(cloned);
        if let Some(handle) = context.object_handle() {
            self.modification_index_by_handle.insert(handle, index);
            self.session
                .register_modification_handle(&child_persistent_id, handle);
        }
        // No curve copy: parameter runs live in project time.
        log::info!(
            "[ara] clone: modification cloned {parent_persistent_id} -> {child_persistent_id}"
        );
        Ok(index)
    }

    fn update_audio_modification(
        &mut self,
        state: &mut Self::AudioModification,
        properties: AudioModificationProperties,
    ) -> Result<(), AraError> {
        // Regions reference a modification by persistentID; a stale id breaks them.
        self.mark_model_dirty();
        let Some(modification) = self.document.audio_modifications.get_mut(*state) else {
            return Err(AraError::InvalidState(
                "audio modification state is not in the document",
            ));
        };
        let previous = std::mem::replace(
            &mut modification.persistent_id,
            properties.persistent_id().to_string(),
        );
        if previous != modification.persistent_id {
            log::info!(
                "[ara] audio_modification #{state} persistentID: {previous} -> {}",
                modification.persistent_id
            );
            // Move the notification handle registration with the id.
            let handle = self
                .modification_index_by_handle
                .iter()
                .find(|(_, index)| **index == *state)
                .map(|(handle, _)| *handle);
            self.session.forget_modification_handle(&previous);
            if let Some(handle) = handle {
                let current = modification.persistent_id.clone();
                self.session.register_modification_handle(&current, handle);
            }
            // Curves need no move (authority key: root, param, project seconds).
            let _ = &previous;
        }
        // The region's reference key changed: sync the derived tables at once.
        self.sync_session_derived_tables();
        Ok(())
    }

    fn destroy_audio_modification(&mut self, state: Self::AudioModification) {
        self.mark_model_dirty();
        // Push-only table: indices are not compacted, the slot is marked gone (empty id).
        if let Some(modification) = self.document.audio_modifications.get_mut(state) {
            self.session
                .forget_modification_handle(&modification.persistent_id);
            modification.persistent_id.clear();
            modification.audio_source_persistent_id.clear();
        }
        log::info!("[ara] audio_modification destroyed #{state}");
        // Sync the derived tables at once.
        self.sync_session_derived_tables();
    }
}

/// Rate-limited log of undecoded `transformationFlags` bits (only the low four are decoded).
fn log_unknown_transformation_flags(flags: i32) {
    const DECODED_TRANSFORMATION_FLAGS: i32 = 0b1111;
    let unknown = flags & !DECODED_TRANSFORMATION_FLAGS;
    if unknown != 0 {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            &format!("ara:unknown-transformation-flags:{unknown:#x}"),
            format_args!(
                "[ara] playback region carries transformationFlags 0x{flags:X}; unknown bits {unknown:#x} ignored"
            ),
        );
    }
}

impl PlaybackRegions for ModelHandle {
    type PlaybackRegion = usize;
    type AudioModification = usize;
    type RegionSequence = usize;

    fn create_playback_region(
        &mut self,
        context: &CreateContext,
        modification: &Self::AudioModification,
        sequence: &Self::RegionSequence,
        properties: PlaybackRegionProperties,
    ) -> Result<Self::PlaybackRegion, AraError> {
        // Timed: host main thread, hundreds of calls per paste.
        let _callback = crate::host::AraCallbackGuard::enter("create_playback_region");
        self.session.note_instance_created();
        // Both edges come from the local patch's trait parameters.
        self.mark_model_dirty();
        let sequence_index = Some(*sequence);
        let modification_persistent_id = self
            .document
            .audio_modifications
            .get(*modification)
            .map(|m| m.persistent_id.clone())
            .unwrap_or_default();
        let source_persistent_id = self
            .document
            .audio_modifications
            .get(*modification)
            .map(|m| m.audio_source_persistent_id.clone())
            .unwrap_or_default();

        let flags = properties.transformation_flags();
        log_unknown_transformation_flags(flags);
        // ARA content-based fade flags (FadeAtHead = 8, Tail = 4), from ARAInterface.h.
        let has_content_based_fade_at_head = (flags & 8) != 0;
        let has_content_based_fade_at_tail = (flags & 4) != 0;
        let key = context
            .realtime_key()
            .ok_or(AraError::InvalidState("missing region key"))?;
        let index = self.allocate_region(
            key,
            AraPlaybackRegion {
                name: properties.name().map(str::to_owned),
                audio_source_persistent_id: source_persistent_id.clone(),
                audio_modification_persistent_id: modification_persistent_id,
                region_sequence_index: sequence_index,
                // Ownership resolves by the host handle.
                sequence_model_ref: properties
                    .region_sequence()
                    .map(|reference| reference.as_raw() as u64),
                start_in_modification_time: properties.start_in_modification_time(),
                duration_in_modification_time: properties.duration_in_modification_time(),
                start_in_playback_time: properties.start_in_playback_time(),
                duration_in_playback_time: properties.duration_in_playback_time(),
                // Stretch is the duration ratio; the flag is only a declaration.
                is_timestretch_enabled: (flags & 1) != 0,
                has_content_based_fade_at_head,
                has_content_based_fade_at_tail,
            },
        )?;
        // WP-6: register only; install at the close.
        self.pending_head_tail = true;
        if let Some(sequence) = properties.region_sequence() {
            self.session
                .sequence_regions
                .lock_or_recover()
                .entry(sequence.as_raw() as usize as u64)
                .or_default()
                .insert(key);
        }
        // Per-object lines are debug (52 per paste); see `log_identity_readings`.
        log::debug!(
            "[ara] playback_region #{}: source={} startMod={:.6} durationMod={:.6} startPlay={:.6} durationPlay={:.6} flags=0x{:X}",
            index,
            source_persistent_id,
            properties.start_in_modification_time(),
            properties.duration_in_modification_time(),
            properties.start_in_playback_time(),
            properties.duration_in_playback_time(),
            flags as u32,
        );
        // Register only (a split is destroy + create + create); the close invalidates once (see
        // `DocumentSession::note_content_invalidation`).
        self.session.note_content_invalidation();
        // Sync this one slot at once (see `sync_session_derived_slot`).
        self.sync_session_derived_slot(index);
        Ok(index)
    }

    /// Replaces the geometry on a host move, trim or stretch.
    fn update_playback_region(
        &mut self,
        state: &mut Self::PlaybackRegion,
        properties: PlaybackRegionProperties,
    ) -> Result<(), AraError> {
        // Invalidate only on a real geometry change (`host_value_compatible`, not `!=`).
        let _callback = crate::host::AraCallbackGuard::enter("update_playback_region");
        let flags = properties.transformation_flags();
        log_unknown_transformation_flags(flags);
        self.mark_model_dirty();
        let close = crate::host::geometry::host_value_compatible;
        let changed = self
            .document
            .playback_regions
            .get(*state)
            .is_some_and(|region| {
                !close(
                    region.start_in_modification_time,
                    properties.start_in_modification_time(),
                ) || !close(
                    region.duration_in_modification_time,
                    properties.duration_in_modification_time(),
                ) || !close(
                    region.start_in_playback_time,
                    properties.start_in_playback_time(),
                ) || !close(
                    region.duration_in_playback_time,
                    properties.duration_in_playback_time(),
                ) || region.is_timestretch_enabled != ((flags & 1) != 0)
                    || region.has_content_based_fade_at_head != ((flags & 8) != 0)
                    || region.has_content_based_fade_at_tail != ((flags & 4) != 0)
            });
        if changed {
            // Register only; the close invalidates once.
            self.session.note_content_invalidation();
        }
        if let Some(sequence) = properties.region_sequence() {
            let sequence_key = sequence.as_raw() as usize;
            if let Some(index) = self.sequence_index_by_model_ref.get(&sequence_key).copied() {
                if let Some(key) = self.region_keys.get(*state) {
                    let mut members = self.session.sequence_regions.lock_or_recover();
                    for regions in members.values_mut() {
                        regions.remove(key);
                    }
                    members.entry(sequence_key as u64).or_default().insert(*key);
                }
                if let Some(region) = self.document.playback_regions.get_mut(*state) {
                    region.region_sequence_index = Some(index);
                }
            }
        }
        // `state` is used several times below: copy it out.
        let slot = *state;
        let region = self
            .document
            .playback_regions
            .get_mut(slot)
            .ok_or(AraError::InvalidArgument("unknown playback region"))?;
        region.name = properties.name().map(str::to_owned);
        region.start_in_modification_time = properties.start_in_modification_time();
        region.duration_in_modification_time = properties.duration_in_modification_time();
        region.start_in_playback_time = properties.start_in_playback_time();
        region.duration_in_playback_time = properties.duration_in_playback_time();
        region.is_timestretch_enabled = (flags & 1) != 0;
        region.has_content_based_fade_at_head = (flags & 8) != 0;
        region.has_content_based_fade_at_tail = (flags & 4) != 0;
        // Follow the host's latest delivery.
        region.sequence_model_ref = properties
            .region_sequence()
            .map(|reference| reference.as_raw() as u64);
        // Log only when the play position changed.
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "ara.playback-region.updated",
            (slot, region.start_in_playback_time.to_bits()),
            || {
                format!(
                    "[ara] playback_region updated #{slot}: startPlay={:.6}",
                    region.start_in_playback_time
                )
            },
        );
        // Sync this slot at once.
        self.sync_session_derived_slot(slot);
        Ok(())
    }

    fn destroy_playback_region(&mut self, state: Self::PlaybackRegion) {
        let _callback = crate::host::AraCallbackGuard::enter("destroy_playback_region");
        self.mark_model_dirty();
        // Register only, like create/update.
        self.session.note_content_invalidation();
        if let Some(key) = self.region_keys.get(state) {
            let key = *key;
            region_owners().lock_or_recover().remove(key);
            for regions in self.session.sequence_regions.lock_or_recover().values_mut() {
                regions.remove(&key);
            }
            // Destroy is the only moment the key is never used again: clear the key-indexed maps.
            Arc::make_mut(
                &mut *self
                    .session
                    .region_items
                    .lock_or_recover_ranked(sync::LockRank::RegionItems),
            )
            .remove(&key);
            self.session.authorized_takes.lock_or_recover().remove(&key);
            self.session
                .authorized_sources
                .lock_or_recover()
                .remove(&key);
            self.session.clip_ids.lock_or_recover().remove(&key);
            // Clear the lineage edges both ways (child key and parent value); a stale edge would
            // misattribute once the key is reused.
            let clip_id = format!("ara-region-{key}");
            let mut lineage = self.session.split_media_from.lock_or_recover();
            lineage.remove(&clip_id);
            lineage.retain(|_, parent| *parent != clip_id);
        }
        self.destroyed_regions.insert(state);
        self.pending_head_tail = true;
        log::debug!("[ara] playback_region destroyed #{}", state);
        // Remove this slot from the derived tables at once.
        self.sync_session_derived_slot(state);
    }
}

impl Drop for ModelHandle {
    fn drop(&mut self) {
        self.session.close();
        for job in self.source_reads.values() {
            job.wait();
        }
        for (_, job) in &self.retired_source_reads {
            job.wait();
        }
        // Initialization failure may drop the model without a destroy_document callback.
        region_owners()
            .lock_or_recover()
            .remove_document(self.document_id);
    }
}

/// Out-of-range or non-finite components return `None`, not an unparseable string.
#[test]
fn host_colors_clamp_into_a_parseable_hex_string() {
    let color = ara2_bridge::core::Color::new(0.2, 0.4, 0.6).unwrap();
    assert_eq!(host_color_hex(Some(&color)).as_deref(), Some("#336699"));
    assert_eq!(host_color_hex(None), None);
}

#[cfg(test)]
mod tests;
