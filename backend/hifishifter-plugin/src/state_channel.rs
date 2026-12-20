//! Plug-in side edit state: clients may only submit parameters; host clip geometry is always
//! authoritative.
//!
//! Design notes: docs/backend/hifishifter-plugin/state_channel.md
use hifishifter_kernel::editor::param_authority::{
    compose_root_view, ParamAuthority, RootBaseline,
};
use hifishifter_kernel::state::{TimelineState, Track, TrackParamsState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Session track keys are for live association only; values are host persistent IDs.
pub type TrackBindings = BTreeMap<String, Vec<(String, String)>>;

/// Archive format version written by `EditState::encode`; a public wire contract.
pub const STATE_VERSION: u64 = EditState::STATE_VERSION;

pub fn empty_state_payload() -> Vec<u8> {
    EditState::default().encode().unwrap_or_else(|error| {
        log::warn!("[state] empty state payload failed to encode: {error}");
        Vec::new()
    })
}

/// Per-clip plug-in properties the host cannot express, keyed by clip id (`ara-item-{GUID}`).
/// Stored separately because `session.timeline` is replaced on every `ensure_loaded`.
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipLocalState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Render input (read by the kernel DSP): must be seeded with the clip, or the sound
    /// reverts to unmorphed after a reload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formant_morph: Option<hifishifter_kernel::state::ClipFormantMorph>,
}

/// Key of the MIDI role / preview settings: clip and take identity joined by a unit separator.
/// The GUI session namespace is stripped so the editor (write) and document (read) timelines
/// agree on one key space.
pub(crate) fn midi_take_key(clip_id: &str, take_id: &str) -> String {
    let clip = crate::editor::capture_edits::strip_session_namespace(clip_id);
    let take = crate::editor::capture_edits::strip_session_namespace(take_id);
    format!("{clip}\u{001f}{take}")
}

/// Clip-level default for the pitch source (the key has no take segment). The take-level key
/// ([`midi_take_key`]) wins when present.
pub(crate) fn midi_clip_pitch_source_key(clip_id: &str) -> String {
    crate::editor::capture_edits::strip_session_namespace(clip_id).to_owned()
}

fn normalize_midi_key(key: &str) -> String {
    match key.split_once('\u{001f}') {
        Some((clip, take)) => midi_take_key(clip, take),
        None => midi_clip_pitch_source_key(key),
    }
}

/// `Channel(n)` maps to a mask with only bit n.
pub(crate) fn legacy_pitch_source_options(
    options: Option<hifishifter_kernel::midi_take::LegacyPitchReferenceOptions>,
) -> hifishifter_kernel::midi_take::PitchSourceOptions {
    use hifishifter_kernel::midi_take::{
        MidiFlattenMode, MidiFlattenModeLegacy, PitchSourceOptions,
    };
    let Some(options) = options else {
        return PitchSourceOptions::default();
    };
    PitchSourceOptions {
        channels: match options.flatten {
            MidiFlattenModeLegacy::Channel(n) => 1u16 << n.min(15),
            _ => hifishifter_kernel::midi_take::default_pitch_source_channels(),
        },
        flatten: match options.flatten {
            MidiFlattenModeLegacy::Lowest => MidiFlattenMode::Lowest,
            _ => MidiFlattenMode::Highest,
        },
        fill_gaps: options.fill_gaps,
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct EditState {
    pub revision: u64,
    /// The only user-edit authority: sparse runs in project time; no display arrays, no defaults.
    #[serde(default)]
    pub authority: ParamAuthority,
    /// Display cache kept for old archives/tests; no runtime read path may treat it as edit truth.
    #[serde(default)]
    pub params: BTreeMap<String, TrackParamsState>,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub bindings: TrackBindings,
    /// HFS-owned fade shapes keyed by the stable REAPER item GUID (not written to the host).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fades: BTreeMap<String, crate::fade::FadeStyle>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clip_local: BTreeMap<String, ClipLocalState>,
    #[serde(
        default,
        with = "take_syllable_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub take_syllables:
        BTreeMap<TakeSyllableKey, hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis>,
    /// Plug-in private pitch sources. A present key means "the user decided" (`Some` = a source,
    /// `None` = not); absent = never decided (keep the import default).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub midi_pitch_sources: BTreeMap<String, hifishifter_kernel::midi_take::PitchSourceState>,
    /// Old archives: MIDI role table. Folded into `midi_pitch_sources` on read, then cleared.
    #[serde(default, skip_serializing, rename = "midi_roles")]
    pub legacy_midi_roles: BTreeMap<String, hifishifter_kernel::midi_take::MidiTakeRole>,
    /// Old archives: pitch-reference options, read only when the role is "reference".
    #[serde(default, skip_serializing, rename = "midi_pitch_references")]
    pub legacy_midi_pitch_references:
        BTreeMap<String, hifishifter_kernel::midi_take::LegacyPitchReferenceOptions>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub midi_previews: BTreeMap<String, hifishifter_kernel::midi_take::MidiPreviewSettings>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub param_block_edits: BTreeMap<String, hifishifter_kernel::param_blocks::ParamBlockEditSet>,
    /// Plug-in private parameter groups; no part in REAPER folders or audio routing.
    #[serde(
        default,
        skip_serializing_if = "crate::editor::private_groups::TrackGroups::is_empty"
    )]
    pub groups: crate::editor::private_groups::TrackGroups,
    #[serde(skip)]
    pub needs_rebind: bool,
    /// Track ids that **could not obtain a persistable identity**: data kept, not applied, not in
    /// `bindings`. Not archived; [`EditState::restore`] recomputes it.
    #[serde(skip)]
    pub unbound: BTreeSet<String>,
    /// G5: we were inside an ARA edit session when this payload arrived (undo restores must
    /// overwrite the online state, screen switches must not). Not archived.
    #[serde(skip)]
    pub arrived_in_edit_session: bool,
    /// G5: the host is replaying its own undo stack (Ctrl+Z goes through VST3 `setState`). Not
    /// archived.
    #[serde(skip)]
    pub arrived_in_host_replay: bool,
    /// G5: the payload came through the ARA document archive channel. Only project reopen and
    /// undo are authoritative; other arrivals carry older values.
    #[serde(skip)]
    pub from_archive: bool,
}

/// Stable key of the take syllable cache: clip id plus take id, never array ordinals.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct TakeSyllableKey {
    pub clip_id: String,
    pub take_id: String,
}

/// Encodes the struct-keyed syllable cache as an ordered `(key, value)` array.
pub(crate) mod take_syllable_map {
    use super::BTreeMap;
    use super::TakeSyllableKey;
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    type TakeSyllables =
        BTreeMap<TakeSyllableKey, hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis>;

    pub(crate) fn serialize<S>(map: &TakeSyllables, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        map.iter().collect::<Vec<_>>().serialize(serializer)
    }

    pub(crate) fn deserialize<'de, D>(deserializer: D) -> Result<TakeSyllables, D::Error>
    where
        D: Deserializer<'de>,
    {
        let entries = Vec::<(
            TakeSyllableKey,
            hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis,
        )>::deserialize(deserializer)?;
        let mut map = BTreeMap::new();
        for (key, analysis) in entries {
            if map.insert(key, analysis).is_some() {
                return Err(D::Error::custom("duplicate take syllable key"));
            }
        }
        Ok(map)
    }
}

/// The three outcomes of one cold-restore identity match (see [`pick_binding`]).
#[derive(Clone, Debug, PartialEq, Eq)]
enum BindingPick {
    Unique(String),
    /// Tied candidates: **reject** (picking one would attach parameters to another track).
    Ambiguous,
    Unobserved,
}

/// Finds the host track for a saved identity during cold restore: the **unique largest
/// overlap** (not equality, since regions come and go). A tie is rejected rather than guessed.
fn pick_binding(
    current: &TrackBindings,
    saved: &[(String, String)],
    allow_source_only: bool,
) -> BindingPick {
    // 1. Item-by-item equality first: the strongest evidence.
    let exact: Vec<&String> = current
        .iter()
        .filter(|(_, known)| *known == saved)
        .map(|(id, _)| id)
        .collect();
    match exact.len() {
        1 => return BindingPick::Unique(exact[0].clone()),
        0 => {}
        _ => return BindingPick::Ambiguous,
    }
    // 2. Overlap: one region more or fewer is the normal shape of the same track.
    let pair_overlap =
        |known: &Vec<(String, String)>| known.iter().filter(|pair| saved.contains(pair)).count();
    if let Some(pick) = unique_best(current, pair_overlap) {
        return pick;
    }
    // 3. Source-only fallback (host rebuilt an item with a new modification id): accepted
    // only for a unique largest source overlap; shared files tie and are rejected. Cold
    // restore only: online, "same source, different modification" is another take.
    if !allow_source_only {
        return BindingPick::Unobserved;
    }
    let saved_sources: BTreeSet<&str> = saved.iter().map(|pair| pair.1.as_str()).collect();
    let source_overlap = |known: &Vec<(String, String)>| {
        known
            .iter()
            .filter(|pair| saved_sources.contains(pair.1.as_str()))
            .count()
    };
    unique_best(current, source_overlap).unwrap_or(BindingPick::Unobserved)
}

fn unique_best(
    current: &TrackBindings,
    score: impl Fn(&Vec<(String, String)>) -> usize,
) -> Option<BindingPick> {
    let mut best = 0usize;
    let mut winners: Vec<&String> = Vec::new();
    for (id, known) in current {
        let value = score(known);
        if value > best {
            best = value;
            winners.clear();
            winners.push(id);
        } else if value == best && value > 0 {
            winners.push(id);
        }
    }
    match winners.len() {
        0 => None,
        1 => Some(BindingPick::Unique(winners[0].clone())),
        _ => Some(BindingPick::Ambiguous),
    }
}

impl EditState {
    /// Whether this state never held anything (project reopen, plug-in just inserted); the
    /// archive then is the only data source.
    pub fn is_pristine(&self) -> bool {
        self.params.is_empty()
            && self.tracks.is_empty()
            && self.authority.is_pristine()
            && self.fades.is_empty()
            && self.clip_local.is_empty()
            && self.take_syllables.is_empty()
            && self.param_block_edits.is_empty()
    }

    /// Fade keys must be fixed GUIDs (never session clip ordinals); the table is bounded.
    fn validate_fades(&self) -> Result<(), String> {
        if self.fades.len() > 10000 {
            return Err("fade state budget exceeded".into());
        }
        for (key, style) in &self.fades {
            if key.len() != 38 || !key.starts_with('{') || !key.ends_with('}') {
                return Err("invalid fade item identity".into());
            }
            style.validate()?;
        }
        Ok(())
    }
    /// Bounded (count, colour length) so untrusted state cannot exhaust memory.
    fn validate_clip_local(&self) -> Result<(), String> {
        if self.clip_local.len() > 10000 {
            return Err("clip local state budget exceeded".into());
        }
        for local in self.clip_local.values() {
            if local
                .color
                .as_deref()
                .is_some_and(|color| color.len() > 64 || color.contains('\0'))
            {
                return Err("invalid clip color".into());
            }
        }
        Ok(())
    }
    /// Bounded; each span must be finite, positive-width, time-ordered source seconds.
    pub(crate) fn validate_take_syllables(&self) -> Result<(), String> {
        if self.param_block_edits.len() > 10000 {
            return Err("root parameter block budget exceeded".into());
        }
        for edits in self.param_block_edits.values() {
            edits.validate()?;
        }
        if self.take_syllables.len() > 20000 {
            return Err("take syllable cache budget exceeded".into());
        }
        for analysis in self.take_syllables.values() {
            if analysis.algorithm.is_empty()
                || analysis.algorithm_version == 0
                || analysis.source_digest.is_empty()
                || analysis.source_spans_sec.len() > 20000
            {
                return Err("invalid take syllable analysis".into());
            }
            let mut previous_end = f64::NEG_INFINITY;
            for span in &analysis.source_spans_sec {
                if !span.start_sec.is_finite()
                    || !span.end_sec.is_finite()
                    || span.end_sec <= span.start_sec
                    || span.start_sec < previous_end - 1e-9
                {
                    return Err("invalid take syllable span".into());
                }
                previous_end = span.end_sec;
            }
        }
        Ok(())
    }
    /// Refreshes members against the live graph; on failure the original state is kept. An entry
    /// without identity goes to `unbound`; one that has an identity but matches no unique track
    /// is an `Err` (never guess by session ordinal).
    pub fn reconcile(&mut self, current: &TrackBindings) -> Result<(), String> {
        // An empty binding graph is "nothing seen this round", not "all tracks deleted" (this runs
        // on every `end_editing`). Only the live branch is guarded; cold restore stays strict.
        if current.is_empty() && !self.needs_rebind {
            return Ok(());
        }
        let mut candidate = self.clone();
        let mut mapping = BTreeMap::new();
        let mut unbound: BTreeSet<String> = BTreeSet::new();
        let mut renamed: BTreeMap<String, String> = BTreeMap::new();
        let ids: BTreeSet<_> = self
            .tracks
            .iter()
            .map(|t| t.id.clone())
            .chain(self.params.keys().cloned())
            .chain(self.param_block_edits.keys().cloned())
            .collect();
        for old in &ids {
            // Saved identity of this entry (absent and empty are the same: nothing to match).
            let saved = self.bindings.get(old).cloned().unwrap_or_default();
            let (new, identity) = if self.needs_rebind {
                if saved.is_empty() {
                    // No identity to match: "never bound", not "mismatch".
                    unbound.insert(old.clone());
                    continue;
                }
                // Identity is the unique largest overlap, not set equality (regions come and
                // go on every host edit); ties and zero overlap are never guessed.
                match pick_binding(current, &saved, true) {
                    BindingPick::Unique(id) => (id, saved),
                    BindingPick::Ambiguous => {
                        return Err(
                            "ARA saved edit identity is ambiguous; multiple host tracks \
                             overlap it equally"
                                .into(),
                        )
                    }
                    BindingPick::Unobserved => {
                        return Err(
                            "ARA edit identity missing or ambiguous in rebuilt host graph".into(),
                        )
                    }
                }
            } else {
                // A track missing from the binding table may only be invisible for now: keep its
                // data (deletion is irreversible). Tell a renamed root (rebuilt sequence) from a
                // deleted one with the same unique-largest-overlap criterion as cold restore.
                let (new, identity) = match current.get(old) {
                    Some(identity) if !identity.is_empty() => (old.clone(), identity.clone()),
                    // A mute/empty track is not an identity loss: keep the previously persisted
                    // members for un-mute and save. Cold restore still rejects empty identities.
                    Some(_) => {
                        if saved.is_empty() {
                            // No identity on either side: cannot be persisted.
                            unbound.insert(old.clone());
                            continue;
                        }
                        (old.clone(), saved)
                    }
                    None => match pick_binding(current, &saved, false) {
                        BindingPick::Unique(id) => {
                            renamed.insert(old.clone(), id.clone());
                            (id, saved)
                        }
                        _ => {
                            unbound.insert(old.clone());
                            continue;
                        }
                    },
                };
                (new, identity)
            };
            // Duplicated tracks may share modification/source; restore still needs one match.
            if identity.is_empty()
                || identity
                    .iter()
                    .any(|pair| pair.0.is_empty() || pair.1.is_empty())
            {
                return Err("ARA edit identity is empty; cannot persist uniquely".into());
            }
            if mapping.values().any(|(known, _)| known == &new) {
                return Err("ARA saved edit identities are ambiguous; multiple records target one host track".into());
            }
            mapping.insert(old.clone(), (new, identity));
        }
        // `unbound` entries are kept untouched: their data is the user's asset. `apply` skips
        // them, `encode` writes them back unchanged.
        candidate.params = self
            .params
            .iter()
            .filter_map(|(id, p)| match mapping.get(id) {
                Some((new, _)) => Some((new.clone(), p.clone())),
                None if unbound.contains(id) => Some((id.clone(), p.clone())),
                None => None,
            })
            .collect();
        candidate.tracks = self
            .tracks
            .iter()
            .filter_map(|track| match mapping.get(&track.id) {
                Some((new, _)) => {
                    let mut track = track.clone();
                    track.id = new.clone();
                    Some(track)
                }
                None if unbound.contains(&track.id) => Some(track.clone()),
                None => None,
            })
            .collect();
        candidate.param_block_edits = self
            .param_block_edits
            .iter()
            .filter_map(|(id, edits)| match mapping.get(id) {
                Some((new, _)) => Some((new.clone(), edits.clone())),
                None if unbound.contains(id) => Some((id.clone(), edits.clone())),
                None => None,
            })
            .collect();
        candidate.bindings = mapping.values().cloned().collect();
        candidate.unbound = unbound;
        if !mapping.is_empty() {
            let root_map = mapping
                .iter()
                .map(|(old, (new, _))| (old.clone(), new.clone()))
                .collect::<BTreeMap<_, _>>();
            candidate.authority.remap_roots(&root_map);
        }
        // The authority is root-scoped and the root id changes when the host rebuilds the
        // sequence, so curves must change root too (`remap_roots`); there is no second copy.
        candidate.needs_rebind = false;
        if !renamed.is_empty() {
            // Advance the revision so the next `ensure_loaded` re-reads a view with new keys.
            candidate.revision = candidate.revision.saturating_add(1);
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.param.root-renamed",
                format_args!(
                    "[ara] {} track record(s) followed the host's rebuilt sequence: {:?}",
                    renamed.len(),
                    renamed.iter().take(4).collect::<Vec<_>>()
                ),
            );
        }
        *self = candidate;
        Ok(())
    }

    pub fn merge(
        &self,
        host: &TimelineState,
        client: &TimelineState,
        base_revision: u64,
    ) -> Result<Self, String> {
        self.merge_params(
            host,
            &client.params_by_root_track,
            &client.tracks,
            base_revision,
        )
    }

    /// Merges what the **user owns** (parameter curves, track mix); clip geometry is the host's.
    pub fn merge_params(
        &self,
        host: &TimelineState,
        params: &BTreeMap<String, TrackParamsState>,
        tracks: &[Track],
        base_revision: u64,
    ) -> Result<Self, String> {
        if base_revision != self.revision {
            return Err("Conflict: edit revision changed".into());
        }
        let host_ids: BTreeSet<_> = host.tracks.iter().map(|track| track.id.as_str()).collect();
        let client_ids: BTreeSet<_> = tracks.iter().map(|track| track.id.as_str()).collect();
        if host_ids.len() != host.tracks.len()
            || client_ids.len() != tracks.len()
            || client_ids != host_ids
            || tracks.iter().any(|track| {
                !host.tracks.iter().any(|known| known.id == track.id)
                    || !track.volume.is_finite()
                    || !(0.0..=hifishifter_kernel::gain::GAIN_MAX).contains(&track.volume)
            })
        {
            return Err("invalid or unknown track".into());
        }
        for (id, params) in params {
            if !host.tracks.iter().any(|track| track.id == *id)
                || !params.frame_period_ms.is_finite()
                || !(0.1..=100.0).contains(&params.frame_period_ms)
            {
                return Err("invalid curve track or frame period".into());
            }
            for curve in [
                &params.pitch_orig,
                &params.pitch_edit,
                &params.tension_orig,
                &params.tension_edit,
            ]
            .into_iter()
            .chain(params.extra_curves.values())
            {
                if curve.len() > 1_000_000
                    || curve
                        .iter()
                        .any(|value| !value.is_finite() || value.abs() > 10000.0)
                {
                    return Err("invalid parameter curve".into());
                }
            }
            if params.extra_params.values().any(|value| !value.is_finite()) {
                return Err("invalid static parameter".into());
            }
        }
        let mut merged = self.clone();
        merged.revision = self.revision.checked_add(1).ok_or("revision exhausted")?;
        let mut previous = std::mem::take(&mut merged.params);
        for (id, incoming) in params {
            // Only static parameters are inherited from the old entry; derived arrays
            // (`pitch_orig` / `dyn_orig`) come only from the baseline layer.
            let carried = previous
                .remove(id)
                .map(|old| old.extra_params)
                .unwrap_or_default();
            let mut entry = TrackParamsState {
                extra_params: carried,
                ..Default::default()
            };
            entry.frame_period_ms = incoming.frame_period_ms;
            if incoming.pitch_edit_user_modified || !incoming.pitch_edit.is_empty() {
                entry.pitch_edit = incoming.pitch_edit.clone();
                entry.pitch_edit_user_modified = incoming.pitch_edit_user_modified;
            }
            entry.tension_edit = incoming.tension_edit.clone();
            entry.extra_curves = incoming.extra_curves.clone();
            // Static parameters merge three-state: sent keys overwrite, keys marked removed
            // are removed, unmentioned keys stay. The delete intent is not stored online.
            for key in &incoming.extra_params_removed {
                entry.extra_params.remove(key);
            }
            for (key, value) in &incoming.extra_params {
                entry.extra_params.insert(key.clone(), *value);
            }
            entry.extra_params_removed.clear();
            // Derived arrays (pitch_orig / dyn_orig / tension_orig) never come from the client;
            // only the baseline layer provides them (`DocumentSession::publish_baseline`).
            merged.params.insert(id.clone(), entry);
        }
        // Component scope: roots in this component's host view are redefined by this payload;
        // others are kept (the caller may submit only part of the workspace).
        previous.retain(|id, _| !host_ids.contains(id.as_str()));
        merged.params.extend(previous);
        merged
            .tracks
            .retain(|track| !host_ids.contains(track.id.as_str()));
        merged.tracks.extend(tracks.iter().cloned());
        Ok(merged)
    }
    /// Overlays the persisted parameters on the host geometry; old records create no tracks.
    pub fn apply(&self, timeline: &mut TimelineState) {
        // Never apply by old session ordinal before identity association finishes.
        if self.needs_rebind {
            return;
        }
        // Filter per entry by [`Self::unbound`], not `needs_rebind`. Merge per root; derived
        // arrays are never overwritten from editable state.
        let existing = std::mem::take(&mut timeline.params_by_root_track);
        let mut merged = existing
            .into_iter()
            .filter(|(id, _)| timeline.tracks.iter().any(|t| t.id == *id))
            .collect::<BTreeMap<_, _>>();
        for (id, params) in &self.params {
            if self.unbound.contains(id) || !timeline.tracks.iter().any(|t| t.id == *id) {
                continue;
            }
            let entry = merged.entry(id.clone()).or_default();
            entry.frame_period_ms = params.frame_period_ms;
            if params.pitch_edit_user_modified || !params.pitch_edit.is_empty() {
                entry.pitch_edit = params.pitch_edit.clone();
                entry.pitch_edit_user_modified = params.pitch_edit_user_modified;
            }
            entry.tension_edit = params.tension_edit.clone();
            entry.extra_curves = params.extra_curves.clone();
            // The archive is a full snapshot: replace wholesale (not three-state merge); the
            // delete intent travels along for the following `merge_params`.
            entry.extra_params = params.extra_params.clone();
            entry.extra_params_removed = params.extra_params_removed.clone();
            // Derived arrays belong to the baseline layer (`publish_baseline` /
            // `install_baseline_locked`).
        }
        for (root, edits) in &self.param_block_edits {
            if !self.unbound.contains(root) && timeline.tracks.iter().any(|track| &track.id == root)
            {
                let entry = merged.entry(root.clone()).or_default();
                entry.param_block_edits = edits.clone();
                entry.param_block_view = None;
            }
        }
        // The archive carries only authority; lay out display arrays here (entry's own baseline,
        // absolute pitch) and never overwrite a non-empty array (it is newer than the authority).
        for (root, authority) in &self.authority.roots {
            if authority.is_empty()
                || self.unbound.contains(root)
                || !timeline.tracks.iter().any(|track| track.id == *root)
            {
                continue;
            }
            let Some(entry) = merged.get_mut(root) else {
                continue;
            };
            if !entry.pitch_edit.is_empty() {
                continue;
            }
            let baseline = RootBaseline::from_params(entry);
            let view = compose_root_view(root, &self.authority, &baseline, 0);
            entry.pitch_edit = view.params.pitch_edit;
            entry.tension_edit = view.params.tension_edit;
            entry.extra_curves = view.params.extra_curves;
            entry.pitch_edit_user_modified = view.params.pitch_edit_user_modified;
        }
        timeline.params_by_root_track = merged;
        for track in &mut timeline.tracks {
            if self.unbound.contains(&track.id) {
                continue;
            }
            if let Some(edited) = self.tracks.iter().find(|t| t.id == track.id) {
                track.compose_enabled = edited.compose_enabled;
                track.pitch_analysis_algo = edited.pitch_analysis_algo.clone();
                track.volume = edited.volume;
                track.muted = edited.muted;
                track.solo = edited.solo;
            }
        }
        // Plug-in per-clip properties: re-seed at the common projection entry, or the next
        // `ensure_loaded` rebuild wipes them.
        for clip in &mut timeline.clips {
            let Some(local) = self.clip_local.get(&clip.id) else {
                // `clip_local` does not gate the syllable cache; the two are seeded independently.
                self.apply_take_syllables(clip);
                self.apply_midi_take_settings(clip);
                continue;
            };
            if let Some(color) = &local.color {
                clip.color = color.clone();
            }
            if local.formant_morph.is_some() {
                clip.formant_morph = local.formant_morph.clone();
            }
            self.apply_take_syllables(clip);
            self.apply_midi_take_settings(clip);
        }
    }

    /// Seeds persisted MIDI role / audition settings into the whole timeline.
    pub(crate) fn apply_midi_settings(&self, timeline: &mut TimelineState) {
        for clip in &mut timeline.clips {
            self.apply_midi_take_settings(clip);
        }
    }

    fn apply_midi_take_settings(&self, clip: &mut hifishifter_kernel::state::Clip) {
        let clip_default = midi_clip_pitch_source_key(&clip.id);
        let active = clip.active_take_index();
        for (index, take) in clip.takes.iter_mut().enumerate() {
            let key = midi_take_key(&clip.id, &take.id);
            // The clip-level default applies only to the **active take**; sibling takes use
            // take-level keys.
            let fallback = (index == active)
                .then(|| self.midi_pitch_sources.get(&clip_default))
                .flatten();
            let decided = self.midi_pitch_sources.get(&key).or(fallback);
            if let Some(source) = decided {
                if let Some(data) = take.midi_take.as_mut() {
                    // Patch semantics: only "is a source" and the rule; other take fields stay.
                    data.pitch_source = *source;
                }
            }
            if let Some(preview) = self.midi_previews.get(&key) {
                if let Some(data) = take.midi_take.as_mut() {
                    data.preview = *preview;
                }
            }
            take.sync_legacy_midi_mirror();
        }
        clip.normalize_takes();
    }

    fn apply_take_syllables(&self, clip: &mut hifishifter_kernel::state::Clip) {
        for take in &mut clip.takes {
            let key = TakeSyllableKey {
                clip_id: clip.id.clone(),
                take_id: take.id.clone(),
            };
            if let Some(analysis) = self.take_syllables.get(&key) {
                // An empty span list is not a cache (old archives may hold one); applying it
                // would wipe a fresh non-empty result.
                if analysis.source_spans_sec.is_empty() {
                    continue;
                }
                // The archived cache is the authoritative copy across rebuilds; prefer it over
                // what an ARA rebuild inherited from the old take.
                take.syllable_analysis = Some(analysis.clone());
            }
        }
    }

    /// Collects the timeline's syllable analyses into the archive table before saving.
    pub fn capture_take_syllables(&mut self, timeline: &hifishifter_kernel::state::TimelineState) {
        for clip in &timeline.clips {
            for take in &clip.takes {
                let Some(analysis) = take.syllable_analysis.clone() else {
                    continue;
                };
                // Mirrors `validate_take_syllables` entry by entry; the two rules must not
                // drift. A bad span in the archive would make restore reject the whole state.
                if analysis.algorithm.is_empty()
                    || analysis.algorithm_version == 0
                    || analysis.source_digest.is_empty()
                    || analysis.source_spans_sec.is_empty()
                    || analysis.source_spans_sec.len() > 20000
                {
                    continue;
                }
                let mut previous_end = f64::NEG_INFINITY;
                let mut spans_valid = true;
                for span in &analysis.source_spans_sec {
                    if !span.start_sec.is_finite()
                        || !span.end_sec.is_finite()
                        || span.end_sec <= span.start_sec
                        || span.start_sec < previous_end - 1e-9
                    {
                        spans_valid = false;
                        break;
                    }
                    previous_end = span.end_sec;
                }
                if !spans_valid {
                    continue;
                }
                self.take_syllables.insert(
                    TakeSyllableKey {
                        clip_id: clip.id.clone(),
                        take_id: take.id.clone(),
                    },
                    analysis,
                );
            }
        }
    }

    pub fn prune_take_syllables(&mut self, timeline: &hifishifter_kernel::state::TimelineState) {
        let live: std::collections::BTreeSet<(String, String)> = timeline
            .clips
            .iter()
            .flat_map(|clip| {
                clip.takes
                    .iter()
                    .map(move |take| (clip.id.clone(), take.id.clone()))
            })
            .collect();
        self.take_syllables
            .retain(|key, _| live.contains(&(key.clip_id.clone(), key.take_id.clone())));
    }

    pub fn prune_take_syllable_clips(&mut self, clips: &std::collections::BTreeSet<String>) {
        self.take_syllables
            .retain(|key, _| clips.contains(&key.clip_id));
    }

    /// The **only** plug-in state version this build recognizes; v4 bare JSON is also read
    /// (one-way migration into v5). The standalone app's `ProjectFile` is a different format.
    pub(crate) const STATE_VERSION: u64 = 5;

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let json = self.archive_payload()?;
        let bytes = crate::state_codec::encode(&json)?;
        if bytes.len() > hifishifter_host_link::MAX_COMPONENT_STATE {
            return Err("state exceeds transport budget".into());
        }
        Ok(bytes)
    }

    /// **User data digest**: same stripping as [`Self::encode`] (display caches removed) but with
    /// `revision` zeroed, answering "do these two states hold the same user data?". Including
    /// `revision` would make every repeated `setState` look like a new authoritative replay.
    pub(crate) fn user_data_digest(&self) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        let mut json = self.archive_payload().ok()?;
        if let Some(edits) = json
            .get_mut("edits")
            .and_then(|value| value.as_object_mut())
        {
            edits.insert("revision".to_owned(), serde_json::Value::from(0));
        }
        // `serde_json` key order is deterministic (`BTreeMap`), so the digest is stable.
        let bytes = serde_json::to_vec(&json).ok()?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        Some(hasher.finish())
    }

    /// The **canonical archive payload**: the single stripping logic shared by [`Self::encode`]
    /// and [`Self::user_data_digest`], so the digest describes exactly what is stored.
    fn archive_payload(&self) -> Result<serde_json::Value, String> {
        self.groups.validate()?;
        self.authority.validate()?;
        self.validate_fades()?;
        self.validate_clip_local()?;
        self.validate_take_syllables()?;
        // Entries without identity are not rejected: the contract is round-trip symmetric
        // (`restore(encode(s))` succeeds for any `s`); `unbound` carries them.
        let version = Self::STATE_VERSION;
        // The archive carries only the authority; `params` display arrays are a derived cache
        // and must not be written (they would be read back as user edits). Legacy migration
        // happens on the read side (`adopt_legacy_curves`).
        let mut trimmed = self.clone();
        // Move user curves that exist only in display arrays into the authority before
        // storing, or a line the user drew vanishes after one save.
        trimmed.absorb_display_only_curves()?;
        let roots_with_runs: BTreeSet<String> = trimmed
            .authority
            .roots
            .iter()
            .filter(|(_, authority)| !authority.is_empty())
            .map(|(root, _)| root.clone())
            .collect();
        trimmed.params = trimmed
            .params
            .into_iter()
            .map(|(root, params)| {
                // Keep the root's presence (an empty track must be recognizable); clear all curves.
                let mut params = crate::editor::capture_edits::persisted_params(
                    &params,
                    roots_with_runs.contains(&root),
                );
                if trimmed.param_block_edits.contains_key(&root) {
                    params.param_block_edits = Default::default();
                    params.param_block_view = None;
                }
                (root, params)
            })
            .collect();
        Ok(serde_json::json!({"version":version,"edits":trimmed}))
    }
    /// Normalizes the keys of the pitch source / preview tables to the bare host identity;
    /// old archives may still hold prefixed keys.
    fn normalize_midi_keys(&mut self) {
        self.migrate_legacy_pitch_source_tables();
        let sources = std::mem::take(&mut self.midi_pitch_sources);
        self.midi_pitch_sources = sources
            .into_iter()
            .map(|(key, source)| (normalize_midi_key(&key), source))
            .collect();
        let previews = std::mem::take(&mut self.midi_previews);
        self.midi_previews = previews
            .into_iter()
            .map(|(key, preview)| {
                let normalized = match key.split_once('\u{001f}') {
                    Some((clip, take)) => midi_take_key(clip, take),
                    None => key,
                };
                (normalized, preview)
            })
            .collect();
    }
    /// Folds the old `midi_roles` + `midi_pitch_references` into the source table. Happens
    /// once: the old fields are `skip_serializing`.
    fn migrate_legacy_pitch_source_tables(&mut self) {
        let roles = std::mem::take(&mut self.legacy_midi_roles);
        let references = std::mem::take(&mut self.legacy_midi_pitch_references);
        if roles.is_empty() {
            return;
        }
        for (key, role) in roles {
            let options = references.get(&key).copied();
            let source = match role {
                hifishifter_kernel::midi_take::MidiTakeRole::PitchReference => {
                    Some(legacy_pitch_source_options(options))
                }
                hifishifter_kernel::midi_take::MidiTakeRole::MidiTake => None,
            };
            self.midi_pitch_sources
                .entry(normalize_midi_key(&key))
                .or_insert_with(|| {
                    source.map_or_else(
                        Default::default,
                        hifishifter_kernel::midi_take::PitchSourceState::enabled_with,
                    )
                });
        }
    }

    /// Moves user curves that exist only as display arrays in an old payload into the
    /// authority. Skipped when the authority is non-empty or when the frame rate does not
    /// match (positions cannot be guessed).
    fn adopt_legacy_curves(&mut self) {
        // The read side must not reject the whole project over one curve: log and continue.
        if let Err(reason) = self.absorb_display_only_curves() {
            crate::log_line(&format!("[state] legacy curves not adopted: {reason}"));
        }
    }

    /// Moves user curves that exist only in display arrays in `params` into the authority
    /// (idempotent). Only when the authority is empty; `params` stays unchanged afterwards.
    fn absorb_display_only_curves(&mut self) -> Result<(), String> {
        for (root, params) in self.params.clone() {
            // The criterion is per root, not per payload: "authority is empty" is a per-root fact.
            if self
                .authority
                .root(&root)
                .is_some_and(|authority| !authority.is_empty())
            {
                continue;
            }
            // Report failure: the curve exists only in the display array, so dropping it
            // silently would be worse than an error.
            self.authority.adopt_legacy_display(&root, &params)?;
        }
        self.authority.sanitize();
        Ok(())
    }

    /// Restore advances the optimistic-concurrency revision (an old GUI cannot overwrite it).
    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > hifishifter_host_link::MAX_COMPONENT_STATE {
            return Err("state too large".into());
        }
        let value: serde_json::Value = crate::state_codec::decode(bytes)?;
        let version = value["version"].as_u64().unwrap_or(0);
        // Single version, no migration: reject other generations with an actionable message.
        // v4 is the exception (read side only): `adopt_legacy_curves` moves its curves into
        // the authority; what is written is always v5.
        let legacy_json = version == 4;
        if version != Self::STATE_VERSION && !legacy_json {
            return Err(format!(
                "plugin state v{version} cannot be read by this build (it reads v4 legacy JSON \
                 and v{}); the VST plug-in has not shipped yet, so no migration is provided",
                Self::STATE_VERSION
            ));
        }
        let mut restored: Self =
            serde_json::from_value(value["edits"].clone()).map_err(|e| e.to_string())?;
        restored.groups.validate()?;
        restored.validate_fades()?;
        restored.authority.sanitize();
        // v4 curves have a single copy: after this they only live in the authority.
        restored.adopt_legacy_curves();
        // Repair on load: drop invalid runs and normalize overlaps from historic archives.
        restored.authority.sanitize();
        // Degrade per entry instead of rejecting the whole payload: entries without identity
        // go to `unbound` (data kept, not applied); never guess ownership by session ordinal.
        restored.unbound = restored
            .tracks
            .iter()
            .map(|t| &t.id)
            .chain(restored.params.keys())
            .chain(restored.param_block_edits.keys())
            .filter(|id| restored.bindings.get(*id).is_none_or(Vec::is_empty))
            .cloned()
            .collect();
        restored.needs_rebind = !restored.tracks.is_empty()
            || !restored.params.is_empty()
            || !restored.param_block_edits.is_empty();
        restored.validate_clip_local()?;
        restored.validate_take_syllables()?;
        restored.normalize_midi_keys();
        restored.revision = self
            .revision
            .max(restored.revision)
            .checked_add(1)
            .ok_or("revision exhausted")?;
        *self = restored;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// Archive size budgets (scales with editing, not project length).
#[cfg(test)]
mod budget_tests;
