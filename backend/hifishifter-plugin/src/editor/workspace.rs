//! Workspace projection: edit authority is the union of the live ARA document's renderer
//! regions; audio output stays isolated per renderer's original assignment.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/workspace.md
use crate::render::document::{DocumentSession, ImportClaims};
use crate::render::ownership::region_owners;
use hifishifter_kernel::state::TimelineState;
use hifishifter_plugin_core::sync::{self, MutexExt, DOCUMENT_TRANSACTION};
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

/// How long an item may lack ARA audio before "pending" turns into "will not arrive".
/// `pub(crate)` so the app state (`EditorSession::state`) judges "still pending" the same way.
pub(crate) const PENDING_MEDIA_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Projects the host's two gain layers, each onto its own layer: item gain -> `clip.clip_gain`,
/// take gain -> `clip.gain` and the matching `takes[].gain`. Never copy the item layer into the
/// take layer; the take is matched by id **suffix** and skipped when it cannot be matched.
fn decorate_item_gain(clip: &mut serde_json::Value, g: &crate::host::geometry::HostClipGeometry) {
    clip["clip_gain"] = serde_json::json!(g.item_gain);
    clip["gain"] = serde_json::json!(g.take_gain);
    if let Some(takes) = clip["takes"].as_array_mut() {
        if let Some(take) = takes.iter_mut().find(|take| {
            !g.take_id.is_empty()
                && take["id"]
                    .as_str()
                    .is_some_and(|id| id.ends_with(g.take_id.as_str()))
        }) {
            take["gain"] = serde_json::json!(g.take_gain);
        }
    }
    clip["host_gain"] = serde_json::json!({"item":g.item_gain,"take":g.take_gain});
}

/// Copies the authorized media identity (source path, durations, fingerprint, waveform, pitch
/// range) onto `take`. Host geometry fields (window, rate, name, channel mode) are not touched.
fn apply_take_media(
    take: &mut hifishifter_kernel::state::ClipTake,
    media: &hifishifter_kernel::state::ClipTake,
) {
    take.source_path = media.source_path.clone();
    take.source_path_relative = media.source_path_relative.clone();
    take.duration_sec = media.duration_sec;
    take.duration_frames = media.duration_frames;
    take.source_sample_rate = media.source_sample_rate;
    take.source_file_fingerprint = media.source_file_fingerprint;
    take.source_file_mtime = media.source_file_mtime;
    take.source_file_size = media.source_file_size;
    take.waveform_preview = media.waveform_preview.clone();
    take.pitch_range = media.pitch_range.clone();
}

/// Split derivation: lends the parent's authorized media identity to the right half. Only the
/// media identity is lent, never geometry; both the inventory and render paths must call it.
pub(crate) fn derive_split_media(
    timeline: &mut TimelineState,
    lineage: &std::collections::HashMap<String, String>,
    prefix: &impl Fn(&str) -> String,
) {
    for (right, left) in lineage {
        let right_id = prefix(&format!("ara-item-{right}"));
        let left_id = prefix(&format!("ara-item-{left}"));
        let Some(media) = timeline
            .clips
            .iter()
            .find(|clip| clip.id == left_id)
            .filter(|parent| parent.source_path().is_some())
            .map(|parent| parent.active_take().clone())
        else {
            continue;
        };
        let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == right_id) else {
            continue;
        };
        // ARA already claimed this one => it has its own authorized media; do not overwrite.
        if clip.source_path().is_some() {
            continue;
        }
        if clip.takes.is_empty() {
            let mut take = hifishifter_kernel::state::ClipTake::from_clip(clip);
            apply_take_media(&mut take, &media);
            // A split does not change the analysed source; keep the parent's syllable cache.
            take.syllable_analysis = media.syllable_analysis.clone();
            clip.takes.push(take);
            clip.active_take_id = clip.takes.first().map(|take| take.id.clone());
        } else {
            let index = clip
                .takes
                .iter()
                .position(|take| Some(take.id.as_str()) == clip.active_take_id.as_deref())
                .unwrap_or(0);
            apply_take_media(&mut clip.takes[index], &media);
        }
        clip.normalize_takes();
    }
}

/// **Authorized media** facts used by one inventory rebuild (grouped so call sites avoid a
/// run of positional `Option<&_>` arguments).
struct HostTakeMedia<'a> {
    /// GUID of the active take at the moment ARA granted access.
    authorized_take: Option<&'a str>,
    /// **Source file path** of the active take at grant time (`authorized_sources`); fallback
    /// identity only when the GUID does not match (see `granted`).
    authorized_source: Option<&'a str>,
    /// Split right half: the parent's authorized media identity (see `present_host_inventory`).
    /// Display-only borrowing, not a new authorization.
    inherited_media: Option<&'a hifishifter_kernel::state::ClipTake>,
    /// Identity of the media this instance **holds PCM for** (a live region points at it and it
    /// is in `edit_sources`). Re-evaluated every round, so stronger than "keep last round".
    pcm_media: Option<&'a crate::editor::media_identity::PcmFacts>,
}

/// Rebuilds a clip's take list **every time** (no incremental diff), merging plugin-owned fields
/// the host never reports (MIDI notes, channel profile, envelope, stretch markers) from the
/// old takes.
fn sync_host_takes(
    clip: &mut hifishifter_kernel::state::Clip,
    item: &crate::host::UiItem,
    prefix: &impl Fn(&str) -> String,
    media: HostTakeMedia<'_>,
    track_has_instrument: bool,
) {
    let expected: Vec<String> = item
        .takes
        .iter()
        .map(|take| prefix(&take.geometry.take_id))
        .collect();
    if expected.is_empty() {
        return;
    }
    let active = item
        .takes
        .iter()
        .find(|take| take.active)
        .map(|take| prefix(&take.geometry.take_id));
    // Authorized media must be moved onto the rebuilt takes (host metadata carries no
    // `source_path`, and `normalize_takes()` would clear the flat projection). It is attached
    // only to the take whose GUID matches the recorded one; no match => attach nothing.
    let granted = media
        .authorized_take
        .and_then(|guid| {
            item.takes
                .iter()
                .position(|take| take.geometry.take_id == guid)
        })
        // Fallback: a take in the same item with the same source file as at grant time means the
        // same authorized PCM. An empty path (unreadable) does not fall back.
        .or_else(|| {
            let wanted = media.authorized_source.filter(|name| !name.is_empty())?;
            item.takes
                .iter()
                .position(|take| take.geometry.source_file_name.as_deref() == Some(wanted))
        });
    // Merge by id, not replace: host metadata only describes geometry and media, so a wholesale
    // replace would wipe plugin-owned take content on every refresh.
    let existing: std::collections::HashMap<String, &hifishifter_kernel::state::ClipTake> = clip
        .takes
        .iter()
        .map(|take| (take.id.clone(), take))
        .collect();
    let takes: Vec<serde_json::Value> = item
        .takes
        .iter()
        .map(|take| {
            let g = &take.geometry;
            let id = prefix(&g.take_id);
            let old = existing.get(&id);
            serde_json::json!({
                "id": id,
                "name": take.name,
                "source_start_sec": g.source_start_sec,
                "source_end_sec": g.source_start_sec + g.duration_sec * g.playback_rate,
                // Rate is written only by the `host::facts` projection; a second writer here
                // would duplicate the host fact.
                "channel_mode": g.channel_mode,
                // Host-reported direction; unreadable => `take_reversed` is already false.
                "reversed": take.reversed,
                // Loop source (item level): wraps modulo the **whole media**, like REAPER.
                "loop_enabled": g.loop_source,
                // Plugin-owned content the host never reports; inherited from the old take.
                "source_channels": old.and_then(|take| take.source_channels),
                "channel_decision": old.and_then(|take| take.channel_decision),
                "midi_note_data": old.and_then(|take| take.midi_note_data.clone()),
                "midi_fill_gaps": old.is_some_and(|take| take.midi_fill_gaps),
                // Host MIDI snapshot first. `or_else` covers only "no host snapshot this
                // round" (non-MIDI take, or a failed read, which also keeps last round and flips
                // `degraded`). An empty take is `Ok(Some(empty))`, a value, so it never falls
                // through here.
                "midi_take": take
                    .midi
                    .as_ref()
                    .map(|snapshot| {
                        let mut data = snapshot.data.clone();
                        // Host instrument detected: HFS preview off by default to avoid
                        // doubling. Explicit user settings (`EditState.midi_previews`) apply later.
                        data.preview.enabled = !track_has_instrument;
                        data
                    })
                    .or_else(|| old.and_then(|take| take.midi_take.clone())),
                "syllable_analysis": old.and_then(|take| take.syllable_analysis.clone()),
                "stretch_markers": old.map(|take| take.stretch_markers.clone()).unwrap_or_default(),
                "envelopes": old.and_then(|take| take.envelopes.clone()),
            })
        })
        .collect();
    let Ok(mut rebuilt) = serde_json::from_value::<Vec<hifishifter_kernel::state::ClipTake>>(
        serde_json::Value::Array(takes),
    ) else {
        return;
    };
    // The JSON round trip above clears the `skip_serializing` `content_hash`; it must be
    // recomputed here or the frontend never sees equal-note-count edits (same rule as
    // `Take::set_midi_take`).
    for take in &mut rebuilt {
        if let Some(data) = take.midi_take.as_mut() {
            data.refresh_hash();
        }
    }
    // Move the media identity (only identity fields) onto the right take. Rules live in
    // `media_identity::choose_link`: granted -> GUID-equal take; split right half -> own active
    // take; PCM held -> active take; all absent -> keep last round; host switched take -> none.
    let host_switched_take =
        granted.is_none() && (media.authorized_take.is_some() || media.authorized_source.is_some());
    // Source from the existing active take (consistent with the flat projection); a flat clip
    // without takes falls back to the projection itself.
    let owned_media = || {
        if clip.takes.is_empty() {
            hifishifter_kernel::state::ClipTake::from_clip(clip)
        } else {
            clip.active_take().clone()
        }
    };
    let active_index = || item.takes.iter().position(|take| take.active);
    let inherited = media
        .inherited_media
        .and_then(|media| active_index().map(|index| (index, media.clone())));
    // T-C1: "which source is it" (always true) is separate from "has samples this round".
    let pcm = media.pcm_media.and_then(|facts| {
        active_index().map(|index| {
            let mut media = owned_media();
            facts.apply(&mut media);
            (index, media)
        })
    });
    let has_pcm = media.pcm_media.is_some_and(|facts| facts.has_pcm);
    // T22: **no record** is not **no authorization**. The authorized tables can be empty after a
    // project reopen; treating that as "unauthorized" strips every clip's source in one round.
    let last_known = || {
        // Keep only when a source already exists (never-sourced clips still show the
        // placeholder). Check both places: the take list is the real storage, the flat
        // projection may lag.
        let owned = clip
            .takes
            .iter()
            .find(|take| take.source_path.is_some())
            .cloned()
            .or_else(|| {
                clip.source_path()
                    .as_ref()
                    .map(|_| hifishifter_kernel::state::ClipTake::from_clip(clip))
            })?;
        Some((active_index()?, owned))
    };
    // Host switched take => attach none, not even the remembered identity (see `choose_link`).
    let remembered = if host_switched_take {
        None
    } else {
        last_known()
    };
    let media = match crate::editor::media_identity::choose_link(
        host_switched_take,
        granted.is_some(),
        inherited.is_some(),
        has_pcm,
        remembered.is_some() || pcm.is_some(),
    ) {
        crate::editor::media_identity::Link::Authorized => {
            granted.map(|index| (index, owned_media()))
        }
        crate::editor::media_identity::Link::Inherited => inherited,
        // LastKnown still falls back to pcm: identity without samples this round; samples come
        // back later, a lost identity does not.
        crate::editor::media_identity::Link::Pcm => pcm,
        crate::editor::media_identity::Link::LastKnown => remembered.or(pcm),
        crate::editor::media_identity::Link::None => None,
    };
    if let Some((index, media)) = media {
        apply_take_media(&mut rebuilt[index], &media);
    }
    clip.takes = rebuilt;
    clip.active_take_id = active;
    clip.normalize_takes();
    // Seed take gain from each take's own D_VOL, into the take layer and sign-preserving;
    // never copy from the item layer (`normalize_takes` no longer moves layers since v8).
    for (take, host_take) in clip.takes.iter_mut().zip(item.takes.iter()) {
        take.gain = hifishifter_kernel::gain::clamp_take_gain(host_take.geometry.take_gain as f32);
    }
    // Per-take seeds are authoritative; re-materialise the active take projection or
    // `clip.gain` keeps the pre-normalize value.
    clip.normalize_takes();
}

/// Document-level clip id (no namespace) -> this round's **presented** id (namespaced).
/// The single conversion point, so document and presented ids cannot be mixed.
#[derive(Debug, Default)]
pub(crate) struct PresentedIds(std::collections::HashMap<u64, String>);

impl PresentedIds {
    fn build(
        prefix: &impl Fn(&str) -> String,
        ids: &std::collections::HashMap<u64, String>,
    ) -> Self {
        Self(
            ids.iter()
                .map(|(key, id)| (*key, prefix(id)))
                .collect::<std::collections::HashMap<_, _>>(),
        )
    }
    /// region key -> this round's presented id.
    fn get(&self, key: u64) -> Option<&str> {
        self.0.get(&key).map(String::as_str)
    }
}

/// Converts a **document-domain** clip to the presented domain (id, every take id, active
/// take). Assembly clones and placeholder construction must both go through here.
pub(crate) fn present_document_clip(
    mut clip: hifishifter_kernel::state::Clip,
    id: &str,
    prefix: &impl Fn(&str) -> String,
) -> hifishifter_kernel::state::Clip {
    clip.id = id.to_string();
    for take in &mut clip.takes {
        take.id = prefix(&take.id);
    }
    clip.active_take_id = clip.active_take_id.as_deref().map(prefix);
    // Materialise again after deserialising: take ids were just namespaced, so the flat
    // projection must follow or `active_take()` points at the old id.
    clip.normalize_takes();
    clip
}

/// Assembly result -> editor placeholder: fills **only** the media identity, no geometry.
/// A mismatched active take lends nothing (a wrong sample is inaudible, a placeholder visible).
fn adopt_assembled_media(
    clip: &mut hifishifter_kernel::state::Clip,
    assembled: Option<&hifishifter_kernel::state::Clip>,
    prefix: &impl Fn(&str) -> String,
) -> bool {
    let Some(assembled) = assembled else {
        return false;
    };
    // Already sourced => do not overwrite (assembly is another source, not more authoritative).
    if clip.source_path().is_some() || assembled.takes.is_empty() {
        return false;
    }
    let media = assembled.active_take();
    if media.source_path.is_none() {
        return false;
    }
    // Presented and document take ids differ only by the namespace prefix.
    if let Some(active) = clip.active_take_id.as_deref() {
        let expected = assembled.active_take_id.as_deref().map(prefix);
        if expected.as_deref() != Some(active) {
            return false;
        }
    }
    if clip.takes.is_empty() {
        let mut take = hifishifter_kernel::state::ClipTake::from_clip(clip);
        apply_take_media(&mut take, media);
        // Same source content as the assembly result: inherit the syllable cache (same reason
        // as `derive_split_media`).
        take.syllable_analysis = media.syllable_analysis.clone();
        clip.takes.push(take);
        clip.active_take_id = clip.takes.first().map(|take| take.id.clone());
    } else {
        let index = clip.active_take_index().min(clip.takes.len() - 1);
        apply_take_media(&mut clip.takes[index], media);
    }
    clip.normalize_takes();
    true
}

pub(crate) fn materialise_presented_clip(
    item: &crate::host::UiItem,
    id: &str,
    track_id: &str,
    prefix: &impl Fn(&str) -> String,
) -> Option<hifishifter_kernel::state::Clip> {
    let row = crate::host::geometry::item_row_from_host(item, track_id);
    let mut clip =
        hifishifter_kernel::editor::assembly::clip_for_item(&row, track_id, None).ok()?;
    clip.track_id = track_id.to_string();
    Some(present_document_clip(clip, id, prefix))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceScope {
    pub regions: BTreeSet<u64>,
}
/// Whether the clip carries plugin-private MIDI content (MIDI take / pitch reference).
/// Judged by role: a MIDI item never has an authorizable audio source, so a missing
/// `source_path` is its normal shape, not "pending".
fn clip_has_midi_content(clip: &serde_json::Value) -> bool {
    fn role(value: &serde_json::Value) -> bool {
        value
            .get("midi_role")
            .and_then(|role| role.as_str())
            .is_some_and(|role| !role.is_empty())
    }
    role(clip)
        || clip
            .get("takes")
            .and_then(|takes| takes.as_array())
            .is_some_and(|takes| takes.iter().any(role))
}

/// Presentation fields the host geometry **could actually answer** this round: a sparse patch.
/// "Not in the table" means "no answer this round", never "the answer is 0".
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ClipFadeFields {
    /// Item-layer gain (`Clip::clip_gain`) from the host item's `D_VOL`. Read together with
    /// the fades so the GUI and render paths see the same value.
    pub item_gain: f32,
    pub snap_offset_sec: f64,
    pub fade_in_sec: f64,
    pub fade_out_sec: f64,
    pub auto_fade_in_sec: f64,
    pub auto_fade_out_sec: f64,
    pub fade_in_shape: f64,
    pub fade_out_shape: f64,
    pub fade_in_dir: f64,
    pub fade_out_dir: f64,
    pub fade_in_s: f64,
    pub fade_out_s: f64,
}

/// Result of one fade projection: **only clips covered by the host geometry are in it**.
/// `expected` makes "how many were covered this round" a readable number.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FadeProjection {
    /// Host geometry generation at read time (diagnostics).
    pub revision: u64,
    /// Clips in this document's region identity table (= how many the host **could** answer).
    pub expected: usize,
    /// Clip id (**without** the GUI namespace prefix) -> this round's fields.
    pub clips: std::collections::BTreeMap<String, ClipFadeFields>,
}

impl FadeProjection {
    /// How many clips were covered this round.
    pub(crate) fn covered(&self) -> usize {
        self.clips.len()
    }
}

/// Applies a sparse fade patch to the timeline: only clips in `projection.clips` are rewritten;
/// the rest keep their current value. Namespace prefixes are stripped (no `format!` per clip,
/// this path runs every 20 ms).
pub(crate) fn apply_fade_projection(
    timeline: &mut TimelineState,
    projection: &FadeProjection,
    namespace: &str,
) {
    if projection.clips.is_empty() {
        return;
    }
    for clip in &mut timeline.clips {
        let Some(id) = clip.id.strip_prefix(namespace) else {
            continue;
        };
        let Some(fields) = projection.clips.get(id) else {
            continue;
        };
        clip.clip_gain = hifishifter_kernel::gain::clamp_gain(fields.item_gain);
        clip.snap_offset_sec = fields.snap_offset_sec;
        clip.fade_in_sec = fields.fade_in_sec;
        clip.fade_out_sec = fields.fade_out_sec;
        clip.auto_fade_in_sec = fields.auto_fade_in_sec;
        clip.auto_fade_out_sec = fields.auto_fade_out_sec;
        clip.fade_in_shape = fields.fade_in_shape;
        clip.fade_out_shape = fields.fade_out_shape;
        clip.fade_in_dir = fields.fade_in_dir;
        clip.fade_out_dir = fields.fade_out_dir;
        clip.fade_in_s = fields.fade_in_s;
        clip.fade_out_s = fields.fade_out_s;
    }
}

impl DocumentSession {
    /// Parameter groups follow only host-validated track GUIDs; the namespace is just the
    /// current WebView display identity.
    pub(crate) fn group_aliases(
        &self,
        namespace: &str,
    ) -> std::collections::BTreeMap<String, String> {
        self.ui_tracks_snapshot()
            .values()
            .map(|track| (track.guid.clone(), format!("{namespace}{}", track.id)))
            .collect()
    }
    /// GUI inventory refresh never overwrites plugin-private parents and order; a new track
    /// absent from the private table stays at root level.
    pub(crate) fn present_private_groups(&self, timeline: &mut TimelineState, namespace: &str) {
        // Lock order is fixed: edits -> host_owned. Other paths read host_owned while holding
        // edits; the reverse order deadlocks.
        let edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        let host_owned = self.host_folder_children.lock_or_recover().clone();
        edits
            .groups
            .apply(timeline, &self.group_aliases(namespace), &host_owned);
    }
    /// A display parameter root may be an empty parent track with no playback region; creates
    /// no clip or unauthorized source.
    fn add_group_view_tracks(&self, timeline: &mut TimelineState) {
        for host in self.ui_tracks_snapshot().values() {
            if !timeline.tracks.iter().any(|track| track.id == host.id) {
                // No unwrap: this runs on the host UI thread, where a panic takes down the DAW
                // session. A deserialisation failure skips this track only.
                match serde_json::from_value::<hifishifter_kernel::state::Track>(
                    serde_json::json!({"id":host.id,"name":host.name,"order":host.order,
                    "compose_enabled":true,"pitch_analysis_algo":"nsf_hifigan_onnx"}),
                ) {
                    Ok(track) => timeline.tracks.push(track),
                    Err(error) => {
                        log::warn!("[ara] skipping empty host track {}: {error}", host.id);
                    }
                }
            }
        }
    }
    /// Audio state stays per physical track/region; grouping only changes the GUI parameter
    /// root projection.
    pub(crate) fn project_private_group_view(
        &self,
        timeline: &mut TimelineState,
        edits: &crate::state_channel::EditState,
    ) -> Result<(), String> {
        self.add_group_view_tracks(timeline);
        // Lock order: edits (held by the caller) -> host_owned, as in `present_private_groups`.
        let host_owned = self.host_folder_children.lock_or_recover().clone();
        edits
            .groups
            .apply(timeline, &self.group_aliases(""), &host_owned);
        // Display trusts only the authority: the atlas is a second edit representation and
        // `compose_root_views` would overwrite the composed array. The single composition entry
        // is `compose_param_view_with`.
        self.materialize_into(timeline, edits);
        let roots = timeline
            .tracks
            .iter()
            .filter(|track| track.parent_id.is_none())
            .map(|track| track.id.clone())
            .collect::<BTreeSet<_>>();
        timeline
            .params_by_root_track
            .retain(|root, _| roots.contains(root));
        Ok(())
    }
    /// Freezes the old physical parameters and old group projection for one group edit; copies
    /// the delta, not the whole parent array, to protect independent child curves.
    pub(crate) fn private_parameter_views(
        &self,
        selected: Option<String>,
        groups: Option<&super::private_groups::TrackGroups>,
    ) -> Result<(TimelineState, TimelineState), String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let mut flat = self.workspace_timeline_locked()?;
        flat.selected_clip_id = selected;
        let edits = self.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        // Lock order: edits -> host_owned (see `present_private_groups`).
        let host_owned = self.host_folder_children.lock_or_recover().clone();
        edits.apply(&mut flat);
        self.add_group_view_tracks(&mut flat);
        self.materialize_into(&mut flat, &edits);
        let mut grouped = flat.clone();
        groups
            .unwrap_or(&edits.groups)
            .apply(&mut grouped, &self.group_aliases(""), &host_owned);
        self.materialize_into(&mut grouped, &edits);
        let roots = grouped
            .tracks
            .iter()
            .filter(|track| track.parent_id.is_none())
            .map(|track| track.id.clone())
            .collect::<BTreeSet<_>>();
        grouped
            .params_by_root_track
            .retain(|root, _| roots.contains(root));
        Ok((flat, grouped))
    }
    /// item GUID -> the ARA audio source it plays (**display-only** media identity edge).
    /// Assembly spans take priority over `region_items`; PCM authorization is unchanged
    /// (sample reads still go through `edit_sources` / `source_states`).
    pub(crate) fn item_source_pairs(&self) -> Vec<(String, String)> {
        // Lock order: clone the two assembly tables once and release; never hold them together
        // with `regions` / `region_items` (no new edge in the lock graph).
        let (spans, rows) = {
            let spans = self.assembly_spans.lock_or_recover().clone();
            let rows = self.region_rows.lock_or_recover().clone();
            (spans, rows)
        };
        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut by_item: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for (clip_id, indices) in &spans {
            let Some(item) = host_item_guid(clip_id) else {
                continue;
            };
            let Some(source) = indices
                .iter()
                .filter_map(|index| rows.get(*index))
                .map(|row| row.source_id.clone())
                .find(|id| !id.is_empty())
            else {
                continue;
            };
            by_item.insert(item.to_owned(), source);
        }
        pairs.extend(
            by_item
                .iter()
                .map(|(item, source)| (item.clone(), source.clone())),
        );
        // Mapping side as fallback/supplement; it also covers ARA-only hosts (no inventory/spans).
        {
            let regions = self.regions.lock_or_recover();
            let items = self.region_items_snapshot();
            for (key, item) in items.iter() {
                let Some(region) = regions.get(key) else {
                    continue;
                };
                let source = &region.audio_source_persistent_id;
                if source.is_empty() {
                    continue;
                }
                match by_item.get(item) {
                    // On conflict assembly wins: it derives from two same-instant inputs, the
                    // mapping side may lag a geometry generation.
                    Some(known) if known != source => {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "ara.media.identity.conflict",
                            format_args!(
                                "[ara] media identity conflict for item {item}: assembly says {known}, region mapping says {source}; keeping the assembly edge"
                            ),
                        );
                    }
                    Some(_) => {}
                    None => pairs.push((item.clone(), source.clone())),
                }
            }
        }
        pairs
    }

    pub(crate) fn present_host_inventory(&self, timeline: &mut TimelineState, namespace: &str) {
        let prefix = |id: &str| format!("{namespace}{id}");
        // A fallback placeholder must not be worse than the assembly result: use the assembled
        // (sourced) clip when it exists. `try_lock_or_recover`, never a blocking lock: this
        // may be called with the document timeline already held.
        let assembled: std::collections::HashMap<String, hifishifter_kernel::state::Clip> =
            sync::try_lock_or_recover_ranked(&self.timeline, sync::LockRank::Timeline)
                .and_then(|slot| {
                    slot.as_ref().map(|timeline| {
                        timeline
                            .clips
                            .iter()
                            .filter(|clip| clip.id.starts_with("ara-item-"))
                            .map(|clip| (clip.id.clone(), clip.clone()))
                            .collect::<std::collections::HashMap<_, _>>()
                    })
                })
                .unwrap_or_default();
        // Warning: this function may be called with the document timeline already held; new
        // code taking `timeline` here must use `try_lock` or not take it at all.
        // Delegated-fade styles (shape/dir come from plugin state); read once to avoid
        // re-locking in the track/item loops.
        let delegated_fades = self
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .fades
            .clone();
        // Items whose boundary envelope is delegated to HFS (same rule as
        // `project_ui_fades_locked`).
        let delegated_items: std::collections::BTreeSet<String> = {
            let regions = self.regions.lock_or_recover();
            let items = self.region_items_snapshot();
            items
                .iter()
                .filter(|(key, _)| {
                    regions.get(key).is_some_and(|region| {
                        region.has_content_based_fade_at_head
                            || region.has_content_based_fade_at_tail
                    })
                })
                .map(|(_, item)| item.clone())
                .collect()
        };
        // item GUID -> active take GUID at ARA grant time (one per item).
        let authorized_takes: std::collections::HashMap<String, String> = {
            let items = self.region_items_snapshot();
            let takes = self.authorized_takes.lock_or_recover();
            items
                .iter()
                .filter_map(|(key, item)| takes.get(key).map(|take| (item.clone(), take.clone())))
                .collect()
        };
        // item GUID -> source path of the active take at grant time (fallback identity, used
        // only when the take GUID does not match).
        let authorized_sources: std::collections::HashMap<String, String> = {
            let items = self.region_items_snapshot();
            let sources = self.authorized_sources.lock_or_recover();
            items
                .iter()
                .filter_map(|(key, item)| {
                    sources
                        .get(key)
                        .map(|source| (item.clone(), source.clone()))
                })
                .collect()
        };
        // item GUID -> identity of the PCM **this instance holds** (the `Pcm` link). The two
        // tables above come from a single host observation and can be empty after a project
        // reopen; the audio is still in `edit_sources`.
        //
        // Snapshot regions before item mappings; release both before reading PCM.
        let pcm_by_item: std::collections::HashMap<
            String,
            crate::editor::media_identity::PcmFacts,
        > = {
            let pairs = self.item_source_pairs();
            let sources = self.edit_sources.lock_or_recover();
            pairs
                .into_iter()
                .filter_map(|(item, source)| {
                    let pcm = sources.get(&source)?;
                    Some((
                        item,
                        crate::editor::media_identity::PcmFacts {
                            source_id: source,
                            sample_rate: pcm.sample_rate,
                            channels: pcm.planes.len().max(1) as u16,
                            frames: pcm.planes.first().map(Vec::len).unwrap_or(0),
                            has_pcm: true,
                        },
                    ))
                })
                .collect()
        };
        // item GUID -> this round's media facts: PCM first, then history (grow-only), since the
        // known ARA source is a document-level fact that must outlive the samples.
        let media_by_item: std::collections::HashMap<
            String,
            crate::editor::media_identity::PcmFacts,
        > = {
            let mut facts: std::collections::HashMap<
                String,
                crate::editor::media_identity::PcmFacts,
            > = self
                .media_facts
                .lock_or_recover()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (item, pcm) in &pcm_by_item {
                facts.insert(item.clone(), pcm.clone());
            }
            facts
        };
        // T-S2-1: the single document id -> presented id conversion point. Snapshot once and
        // release the lock; mixing the two id domains drew one item as two clips.
        let (presented, clip_ids) = {
            let ids = self.clip_ids.lock_or_recover();
            (PresentedIds::build(&prefix, &ids), ids.clone())
        };
        let tracks = self.ui_tracks_snapshot();
        if tracks.is_empty() {
            // Early return for an empty inventory: `present`/`owned` derive from it, so the
            // `retain`s below would delete nothing. Visibility on ARA-only hosts is decided by
            // `workspace_timeline_locked`'s `retain`; look here before changing visibility.
            return;
        }
        // Single projection: this function only decides "which item is this clip" and the
        // delegated-fade style; geometry/rate/direction/loop/channel/mute/gain come from HostFacts.
        let host_facts = crate::host::facts::HostFacts::from_tracks(tracks.values());
        // Split right half: no region yet, so not in `authorized_takes`. A split keeps the audio
        // source, so lend the parent's authorized media identity (identity only, never geometry).
        let inherited_media: std::collections::HashMap<
            String,
            hifishifter_kernel::state::ClipTake,
        > = {
            let lineage = self.split_media_from.lock_or_recover();
            lineage
                .iter()
                .filter_map(|(right, left)| {
                    let parent_id = prefix(&format!("ara-item-{left}"));
                    let parent = timeline.clips.iter().find(|clip| clip.id == parent_id)?;
                    // Parent without audio itself: lend nothing, the right half stays "pending".
                    parent.source_path().as_ref()?;
                    Some((right.clone(), parent.active_take().clone()))
                })
                .collect()
        };
        timeline.tracks.retain(|track| track.id != "track_main");
        // One host identity maps to exactly one presented clip: the assembler is the only clip
        // producer, so an item yields one `ara-item-{guid}` clip and nothing needs merging.
        // The `[ara] clip identity` check below is therefore a real invariant check.
        let collapsed = 0_usize;
        // I-1 runtime assertion: one host entity, one clip; unique clip ids are a prerequisite
        // (duplicate ids swap the key of six id-indexed tables at once). O(n log n) per round.
        {
            let mut ids = timeline
                .clips
                .iter()
                .map(|clip| clip.id.as_str())
                .collect::<Vec<_>>();
            let total = ids.len();
            ids.sort_unstable();
            ids.dedup();
            if ids.len() != total {
                let mut duplicated = 0_usize;
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.clip-identity",
                    format_args!(
                        "[ara] clip identity: clips={total} unique-ids={} duplicated={} \
                         (I-1 violated; ids must be unique for the whole lifetime)",
                        ids.len(),
                        total - ids.len()
                    ),
                );
                let _ = &mut duplicated;
            }
        }
        self.presentation_dupes.store(collapsed, Ordering::Release);
        if collapsed > 0 {
            // Warn: one host entity was drawn as several clips; the duplicate itself signals a
            // defect. Rate limiting only suppresses repeats.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.item-map.merged",
                format_args!(
                    "[ara] merged {collapsed} duplicate clip(s) into their host item: one item must \
                     present exactly one clip; the one carrying media was kept"
                ),
            );
        }

        // Media facts learned this round (written back once after the loop to avoid re-locking).
        let mut learned: Vec<(String, crate::editor::media_identity::PcmFacts)> = Vec::new();
        let mut present = std::collections::BTreeSet::new();
        let mut owned = std::collections::BTreeSet::new();
        // Tracks parented by a host folder: private grouping must yield to these (see
        // `host_folder_children`).
        let mut folder_children = std::collections::BTreeSet::new();
        // T12: a host track's id is only a **hint**, not authority; resolve first, use second.
        // A nested `fn` instead of a closure: a closure would borrow `timeline` immutably while
        // the loop below borrows it mutably.
        fn resolve_model_track(
            timeline: &hifishifter_kernel::state::TimelineState,
            items: &std::collections::HashMap<u64, String>,
            presented: &PresentedIds,
            host: &crate::host::UiTrack,
        ) -> Option<String> {
            for item in &host.items {
                // First hint: the region -> item edge (an audio item always has a live region).
                let clip_id = items
                    .iter()
                    .find(|(_, guid)| **guid == item.geometry.item_id)
                    .and_then(|(key, _)| presented.get(*key).map(str::to_owned))
                    // Second hint: the item GUID itself. A MIDI item has **no ARA region**, so the
                    // edge above never exists; clip ids are always `ara-item-{guid}`, so the suffix
                    // identifies it.
                    .or_else(|| {
                        let wanted = item.geometry.item_id.as_str();
                        timeline
                            .clips
                            .iter()
                            .find(|clip| host_item_guid(&clip.id) == Some(wanted))
                            .map(|clip| clip.id.clone())
                    });
                let Some(clip_id) = clip_id else {
                    continue;
                };
                if let Some(clip) = timeline.clips.iter().find(|clip| clip.id == clip_id) {
                    return Some(clip.track_id.clone());
                }
            }
            None
        }
        // Resolve once per round: both scans below need the same result (two live resolutions
        // could read two different `region_items` snapshots).
        let resolved_by_host: std::collections::HashMap<String, Option<String>> = {
            let items = self.region_items_snapshot();
            tracks
                .values()
                .map(|host| {
                    (
                        host.guid.clone(),
                        resolve_model_track(timeline, &items, &presented, host),
                    )
                })
                .collect()
        };
        // One model track belongs to at most one host track per round; a track whose own id is
        // the hit model track claims it unconditionally, ahead of iteration order (`ui_tracks`
        // is a GUID-sorted `BTreeMap` and the parameter root hangs on this id).
        let mut claims: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for host in tracks.values() {
            let own = prefix(&host.id);
            if resolved_by_host
                .get(&host.guid)
                .and_then(|id| id.as_deref())
                == Some(own.as_str())
            {
                claims.entry(own).or_insert_with(|| host.guid.clone());
            }
        }
        for host in tracks.values() {
            let own = prefix(&host.id);
            let own_is_live = timeline.tracks.iter().any(|track| track.id == own);
            let resolved = resolved_by_host.get(&host.guid).cloned().flatten();
            let mut track_id = match resolved {
                // Own identity and the clip point at the same track: unambiguous.
                Some(id) if id == own => id,
                // Own id is a **stale string** (not in `timeline`): follow the clip (T12).
                Some(id) if !own_is_live => id,
                // Own track alive while the clip points at **another** live track => the host just
                // dragged the item over and ARA has not caught up: the host inventory wins.
                Some(_) => own,
                None => own,
            };
            if let Some(owner) = claims.get(&track_id) {
                // Sibling tracks in one folder legitimately share a parameter root; only two
                // root-level tracks contending for one model track is transient.
                let sibling = host.parent_guid.is_some()
                    && tracks
                        .get(owner)
                        .is_some_and(|other| other.parent_guid == host.parent_guid);
                if owner != &host.guid && !sibling {
                    // Model track taken => fall back to own host identity (an extra empty row beats
                    // merging two host tracks).
                    let claimed = track_id.clone();
                    track_id = prefix(&format!("host-track-{}", host.guid));
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "ara.inventory.track-claim-conflict",
                        format_args!(
                            "[ara] host track {guid} wanted model track {claimed}; it already \
                             belongs to another host track this round — keeping them separate as \
                             {track_id}",
                            guid = host.guid
                        ),
                    );
                }
            }
            claims.insert(track_id.clone(), host.guid.clone());
            owned.insert(track_id.clone());
            // Host folder parent/child -> timeline parameter root. Only `parent_id` is set; no
            // routing is inferred or changed. The parent must exist in this inventory, else the
            // track stays at root level.
            let parent_id = host.parent_guid.as_deref().and_then(|guid| {
                tracks
                    .get(guid)
                    .map(|parent| prefix(&parent.id))
                    .filter(|id| *id != track_id)
            });
            if parent_id.is_some() {
                folder_children.insert(track_id.clone());
            }
            if let Some(track) = timeline.tracks.iter_mut().find(|t| t.id == track_id) {
                track.name = host.name.clone();
                track.order = host.order;
                track.parent_id = parent_id;
            } else {
                // No unwrap: this runs on the host UI thread and a panic would take down the DAW
                // session; a deserialisation failure skips this track only.
                match serde_json::from_value::<hifishifter_kernel::state::Track>(
                    serde_json::json!({"id":track_id,"name":host.name,"order":host.order,"compose_enabled":true}),
                ) {
                    Ok(mut track) => {
                        track.parent_id = parent_id;
                        timeline.tracks.push(track);
                    }
                    Err(error) => {
                        // Per-track failures must be rate limited.
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "ara.host-track-skipped",
                            format_args!("[ara] skipping host track {track_id}: {error}"),
                        );
                        continue;
                    }
                }
            }
            for item in &host.items {
                let g = &item.geometry;
                // Identity has a single formula: clips come from the assembler and the id is always
                // `ara-item-{guid}` (namespaced when presented); there is no runtime id upgrade.
                let id = prefix(&format!("ara-item-{}", g.item_id));
                present.insert(id.clone());
                if !timeline.clips.iter().any(|clip| clip.id == id) {
                    // Fallback for hand-built test timelines and one-off clipboard validation (the
                    // assembler normally runs after every refresh). Same constructor
                    // (`assembly::clip_for_item`); ask the assembler first and reuse its clip.
                    let from_assembly = assembled
                        .get(&format!("ara-item-{}", g.item_id))
                        .map(|clip| present_document_clip(clip.clone(), &id, &prefix));
                    match from_assembly
                        .or_else(|| materialise_presented_clip(item, &id, &track_id, &prefix))
                    {
                        Some(clip) => timeline.clips.push(clip),
                        None => {
                            // Per-item failures must be rate limited, as above.
                            hifishifter_kernel::log_limiter::emit_limited_key(
                                log::Level::Warn,
                                "ara.host-item-skipped",
                                format_args!("[ara] skipping host item {id}: cannot build a clip"),
                            );
                            present.remove(&id);
                            continue;
                        }
                    }
                }
                let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == id) else {
                    // The `continue` above already removed from `present`; defensive only.
                    present.remove(&id);
                    continue;
                };
                // Placeholder -> sourced: fill only the media identity. The assembler may produce
                // the clip one step after the inventory; geometry stays with the inventory
                // projection below.
                if adopt_assembled_media(
                    clip,
                    assembled.get(&format!("ara-item-{}", g.item_id)),
                    &prefix,
                ) {
                    // Per-item detail stays at trace (once per item every inventory refresh).
                    log::trace!(
                        "[ara] adopted assembled media for item {} source={}",
                        g.item_id,
                        clip.source_path().as_deref().unwrap_or("-")
                    );
                }
                sync_host_takes(
                    clip,
                    item,
                    &prefix,
                    HostTakeMedia {
                        authorized_take: authorized_takes.get(&g.item_id).map(String::as_str),
                        authorized_source: authorized_sources.get(&g.item_id).map(String::as_str),
                        inherited_media: inherited_media.get(&g.item_id),
                        pcm_media: media_by_item.get(&g.item_id),
                    },
                    host.has_instrument,
                );
                // Grow-only: record the identity learned this round (`has_pcm=false` without PCM).
                if let Some(id) = clip.source_path().clone() {
                    learned.push((
                        g.item_id.clone(),
                        crate::editor::media_identity::PcmFacts {
                            source_id: id,
                            sample_rate: 0,
                            channels: 0,
                            frames: 0,
                            has_pcm: pcm_by_item.contains_key(&g.item_id),
                        },
                    ));
                }
                clip.track_id = track_id.clone();
                // An empty name does not overwrite: `GetTakeName` can return an empty string and
                // the name is the user's main clue to a clip.
                if !item.name.trim().is_empty() {
                    clip.name = item.name.clone();
                }
                clip.fade_in_sec = g.fade_in_sec;
                clip.fade_out_sec = g.fade_out_sec;
                clip.auto_fade_in_sec = g.auto_fade_in_sec;
                clip.auto_fade_out_sec = g.auto_fade_out_sec;
                clip.fade_in_shape = g.fade_in_shape;
                clip.fade_out_shape = g.fade_out_shape;
                // Split by axis: the host field holding the curvature depends on the host version
                // (<=7.80 `D_FADE*DIR`, >=7.81 `D_FADE*DIR_NEW`). Must use the same rule as
                // `project_ui_fades_locked`, which runs **before** this function (snapshot, then
                // inventory); using the old axis unconditionally would overwrite the new axis.
                let (in_dir, out_dir) = match g.fade_axes_v2 {
                    Some(true) => (g.fade_in_dir_new, g.fade_out_dir_new),
                    _ => (g.fade_in_dir, g.fade_out_dir),
                };
                clip.fade_in_dir = in_dir;
                clip.fade_out_dir = out_dir;
                // Delegated-fade item: shape/dir come from plugin state (same branch and rule as
                // `project_ui_fades_locked`).
                if delegated_items.contains(&g.item_id) {
                    let style = delegated_fades.get(&g.item_id).cloned().unwrap_or_default();
                    clip.fade_in_shape = style.in_shape;
                    clip.fade_out_shape = style.out_shape;
                    clip.fade_in_dir = style.in_dir;
                    clip.fade_out_dir = style.out_dir;
                }
                // Single projection (`playback_rate` is part of the line layout key, so it must be
                // written here).
                host_facts.project(clip, &g.item_id, crate::host::facts::ProjectScope::Editor);
                timeline.project_sec = timeline.project_sec.max(g.start_sec + g.duration_sec);
            }
        }
        // The `[ara] item map` reading lives in `DocumentSession::rebuild_timeline_locked`; it
        // must have a single emitter (both would share the limiter key `ara.item-map`).
        if !learned.is_empty() {
            let mut facts = self.media_facts.lock_or_recover();
            for (item, fact) in learned {
                // Grow-only: never overwrite an existing real-PCM fact with "no PCM this round".
                match facts.get(&item) {
                    Some(known) if known.has_pcm && !fact.has_pcm => {}
                    _ => {
                        facts.insert(item, fact);
                    }
                }
            }
        }
        // T8/R4: a clip stays or goes by **entity**, not by id string prefix, and survival needs
        // "current evidence": a clip carrying a host identity is judged by `present` alone, with
        // a two-round grace period absorbing "inventory lags deletion" (undo brings it back).
        {
            let complete = self.inventory_is_complete();
            // Single survival criterion: the clip's only source is a host item, and `present` is
            // exactly "which items are in this round's inventory". Reached only for a **non-empty**
            // inventory (early return above); ARA-only visibility is decided by
            // `workspace_timeline_locked`.
            timeline.clips.retain(|clip| {
                if present.contains(&clip.id) {
                    self.orphan_within_grace(&clip.id, true, complete);
                    return true;
                }
                // Only clips **with a host item identity** get the grace period (the inventory may
                // not have enumerated them yet). Other shapes are leftovers of old naming and must
                // not exist: keeping them means two clips for one item.
                // Must also carry **this presentation's** namespace: an unprefixed id belongs to
                // another session and would never disappear.
                let ours = namespace.is_empty() || clip.id.starts_with(namespace);
                ours && host_item_guid(&clip.id).is_some()
                    && self.orphan_within_grace(&clip.id, false, complete)
            });
        }
        // Split lineage reclaim: drop the edge when neither half is in the inventory (as in
        // `ParameterAtlas::split_parents`).
        {
            let mut lineage = self.split_media_from.lock_or_recover();
            lineage.retain(|right, left| {
                present.contains(&prefix(&format!("ara-item-{right}")))
                    && present.contains(&prefix(&format!("ara-item-{left}")))
            });
        }
        // Shares `derive_split_media` with the render path; sourced clips are skipped, so it is
        // idempotent with the `inherited_media` grafting in `sync_host_takes`.
        {
            let lineage = self.split_media_from.lock_or_recover().clone();
            derive_split_media(&mut *timeline, &lineage, &prefix);
        }
        // One host track maps to exactly one HFS track. `ara-sequence-*` (region-side track
        // identity) is an alias of `host-track-{guid}` for the same host entity. Keep tracks that
        // are in the host inventory (even empty folder parents); keep others only if they hold
        // clips; an `ara-sequence-*` without clips is an alias and is removed. Private group
        // roots do not use that name.
        let tracks_with_clips: std::collections::BTreeSet<String> = timeline
            .clips
            .iter()
            .map(|clip| clip.track_id.clone())
            .collect();
        // Identity set of this round's inventory (including empty tracks); `owned` lacks empty
        // folder parents, so "still reported" must be judged with this one.
        let current: std::collections::BTreeSet<String> =
            tracks.values().map(|host| prefix(&host.id)).collect();
        {
            let known = self.ui_known_tracks.lock_or_recover();
            let mut dropped_aliases: Vec<String> = Vec::new();
            timeline.tracks.retain(|track| {
                // Reported last round => judged only by "still reported this round" (`known`
                // still holds last round's inventory). Tracks with clips are kept: dropping one
                // would orphan its clips.
                if known.iter().any(|id| prefix(id) == track.id) {
                    return current.contains(&track.id) || tracks_with_clips.contains(&track.id);
                }
                if owned.contains(&track.id) || tracks_with_clips.contains(&track.id) {
                    return true;
                }
                if track.id.contains("-ara-sequence-") || track.id.starts_with("ara-sequence-") {
                    dropped_aliases.push(track.id.clone());
                    return false;
                }
                true
            });
            if !dropped_aliases.is_empty() {
                // Not rate limited on purpose: the limiter passes only Warn/Error, and this line is
                // the only explanation for a missing track. `!is_empty()` is a natural gate.
                log::info!(
                    "[ara] dropped {} empty region-sequence alias track(s) (one host track \
                     must yield exactly one workspace track): {:?}",
                    dropped_aliases.len(),
                    dropped_aliases
                );
            }
        }
        // Advance `known` to this round's inventory instead of only unioning: otherwise a track
        // that once left a folder would be pruned every round. Pruning then happens only once,
        // when a track is "present last time, absent now".
        *self.ui_known_tracks.lock_or_recover() =
            tracks.values().map(|host| host.id.clone()).collect();
        // Record tracks whose parent is decided by a host folder (private groups yield to them,
        // see `host_folder_children`).
        *self.host_folder_children.lock_or_recover() = folder_children;
        // T9: make "an extra track" an attributable fact: log when there is more than one track
        // and at least one has no clip this round (normal projects never match).
        if timeline.tracks.len() > 1 {
            let orphans: Vec<&str> = timeline
                .tracks
                .iter()
                .filter(|track| !timeline.clips.iter().any(|clip| clip.track_id == track.id))
                .map(|track| track.id.as_str())
                .collect();
            if !orphans.is_empty() {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.inventory.orphan-track",
                    format_args!(
                        "[ara] presenting {} track(s), {} of them without any clip: {:?} \
                         (a split is likely publishing two identities for one host sequence)",
                        timeline.tracks.len(),
                        orphans.len(),
                        orphans
                    ),
                );
            }
        }
        timeline.tracks.sort_by_key(|track| track.order);
        // The selected track must have clips (the frontend loads params/waveform by
        // `selected_track_id`): keep the user's choice if it has clips, else the first track with
        // clips, else the first track.
        let selected_has_clips = timeline
            .selected_track_id
            .as_ref()
            .is_some_and(|id| tracks_with_clips.contains(id));
        if !selected_has_clips {
            timeline.selected_track_id = timeline
                .tracks
                .iter()
                .find(|track| tracks_with_clips.contains(&track.id))
                .or_else(|| timeline.tracks.first())
                .map(|track| track.id.clone());
        }
        // Import promotion runs after this step: the inventory just made the item a visible
        // placeholder clip, the first observation point. `tracks` is an Arc snapshot and
        // `region_items` a snapshot too, so reconciling cannot re-enter a lock.
        let claims = ImportClaims {
            present_items: tracks
                .values()
                .flat_map(|track| track.items.iter().map(|item| item.geometry.item_id.clone()))
                .collect(),
            clip_ids,
            region_items: (*self.region_items_snapshot()).clone(),
        };
        self.publish_pending_imports(&claims);
    }
    /// Component save/restore touches only item GUIDs of its actually assigned clips.
    pub(crate) fn fade_items_locked(
        &self,
        clips: &std::collections::BTreeSet<String>,
    ) -> std::collections::BTreeSet<String> {
        // Snapshot, then release: `host_geometries_locked` may solve geometry, which takes
        // `transaction`; holding `clip_ids` while doing so is ABBA against
        // `transaction` -> `clip_ids`.
        let identities = self.clip_ids.lock_or_recover().clone();
        self.renderer_owners()
            .iter()
            .flat_map(|owner| owner.host_geometries_locked(self))
            .filter_map(|bound| {
                identities
                    .get(&bound.region_key)
                    .filter(|id| clips.contains(*id))
                    .map(|_| bound.geometry.item_id)
            })
            .collect()
    }
    /// A created item's GUID only waits for its own real ARA region; never match by name/position.
    pub(crate) fn clip_for_host_item(&self, item: &str) -> Option<String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        if !self.is_alive() {
            return None;
        }
        // As above: snapshot then release, avoiding the reverse `clip_ids` -> `transaction` edge.
        let identities = self.clip_ids.lock_or_recover().clone();
        for owner in self.renderer_owners() {
            for bound in owner.host_geometries_locked(self) {
                if bound.geometry.item_id == item {
                    return identities.get(&bound.region_key).cloned();
                }
            }
        }
        None
    }
    /// Muted splits also wait for the item in the real GUI inventory; no playback region does not
    /// mean the clip is absent.
    pub(crate) fn gui_clip_for_host_item(&self, item: &str) -> Option<String> {
        if let Some(id) = self.clip_for_host_item(item) {
            return Some(id);
        }
        self.ui_tracks_snapshot()
            .values()
            .any(|track| {
                track
                    .items
                    .iter()
                    .any(|entry| entry.geometry.item_id == item)
            })
            .then(|| format!("ara-item-{item}"))
    }
    /// UI-only raw curvature, not written to kernel state or the parameter authority; ordinary
    /// fade audio stays with the host.
    pub(crate) fn decorate_host_fades_locked(
        &self,
        payload: &mut serde_json::Value,
        namespace: &str,
        fades: &std::collections::BTreeMap<String, crate::fade::FadeStyle>,
    ) {
        let identities = self.clip_ids.lock_or_recover().clone();
        let Some(clips) = payload["clips"].as_array_mut() else {
            return;
        };
        for track in self.ui_tracks_snapshot().values() {
            for item in &track.items {
                if let Some(clip) = clips.iter_mut().find(|clip| {
                    clip["id"] == format!("{namespace}ara-item-{}", item.geometry.item_id)
                }) {
                    decorate_item_gain(clip, &item.geometry);
                    let g = &item.geometry;
                    clip["host_fades"] = serde_json::json!({"curve_mode":match g.fade_axes_v2 {Some(true)=>"continuous",Some(false)=>"legacy",None=>"unknown"},
                    "in_curvature":g.fade_in_dir_new,"out_curvature":g.fade_out_dir_new,"in_s":g.fade_in_dir2_new,"out_s":g.fade_out_dir2_new});
                }
            }
        }
        for owner in self.renderer_owners() {
            for bound in owner.host_geometries_locked(self) {
                let Some(id) = identities.get(&bound.region_key) else {
                    continue;
                };
                let ui_id = format!("{namespace}{id}");
                let Some(clip) = clips.iter_mut().find(|clip| clip["id"] == ui_id) else {
                    continue;
                };
                let g = bound.geometry;
                decorate_item_gain(clip, &g);
                clip["snap_offset_sec"] = serde_json::json!(g.snap_offset_sec);
                let delegated = self
                    .regions
                    .lock_or_recover()
                    .get(&bound.region_key)
                    .is_some_and(|region| {
                        region.has_content_based_fade_at_head
                            || region.has_content_based_fade_at_tail
                    });
                if delegated {
                    let style = fades.get(&g.item_id).cloned().unwrap_or_default();
                    clip["fade_in_shape"] = serde_json::json!(style.in_shape);
                    clip["fade_out_shape"] = serde_json::json!(style.out_shape);
                    clip["fade_in_dir"] = serde_json::json!(style.in_dir);
                    clip["fade_out_dir"] = serde_json::json!(style.out_dir);
                    // Delegated fades render with HFS's own curve; zero the host S axis so
                    // "unchanged S" is a stable value in write-back dedup.
                    clip["fade_in_s"] = serde_json::json!(0.0);
                    clip["fade_out_s"] = serde_json::json!(0.0);
                    clip["host_fades"] = serde_json::json!({"curve_mode":"hifishifter","in_curvature":style.in_dir,"out_curvature":style.out_dir,"in_s":0.,"out_s":0.});
                    continue;
                }
                // S also flows back as a top-level field: the completion gate compares top-level
                // fields, the nested S in `host_fades` alone is not enough.
                clip["fade_in_s"] = serde_json::json!(g.fade_in_dir2_new);
                clip["fade_out_s"] = serde_json::json!(g.fade_out_dir2_new);
                clip["host_fades"] = serde_json::json!({"curve_mode":match g.fade_axes_v2 {Some(true)=>"continuous",Some(false)=>"legacy",None=>"unknown"},
                    "in_curvature":g.fade_in_dir_new,"out_curvature":g.fade_out_dir_new,
                    "in_s":g.fade_in_dir2_new,"out_s":g.fade_out_dir2_new});
            }
        }
    }
    /// Short-transaction decoration without host getters; the caller must not hold the edit
    /// timeline lock.
    pub(crate) fn decorate_host_fades(&self, payload: &mut serde_json::Value, namespace: &str) {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        if self.is_alive() {
            self.decorate_host_fades_locked(
                payload,
                namespace,
                &self
                    .edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .fades,
            );
            self.decorate_host_media_locked(payload, namespace);
        }
    }
    /// Per-clip host media state (language-neutral category; the frontend catalog localizes the
    /// text). Replaces a single "no `source_path`" boolean that conflated four situations.
    pub(crate) fn decorate_host_media_locked(
        &self,
        payload: &mut serde_json::Value,
        namespace: &str,
    ) {
        // Items claimed by a region; the rest have no ARA audio yet.
        let claimed: std::collections::BTreeSet<String> =
            self.region_items_snapshot().values().cloned().collect();
        // item GUID -> active take GUID at grant time; separates `take_switched` from "never
        // claimed" (they need different handling).
        let authorized_by_item: std::collections::HashMap<String, String> = {
            let items = self.region_items_snapshot();
            let takes = self.authorized_takes.lock_or_recover();
            items
                .iter()
                .filter_map(|(key, item)| takes.get(key).map(|take| (item.clone(), take.clone())))
                .collect()
        };
        // item GUID -> ARA source identity of its region; separates `source_read_failed` (a real
        // host/sample fault) from "not its turn yet".
        let source_by_item: std::collections::HashMap<String, String> =
            self.item_source_pairs().into_iter().collect();
        let failed_sources: std::collections::HashSet<String> = self
            .source_failures
            .lock_or_recover()
            .keys()
            .cloned()
            .collect();
        // T8: sources the host temporarily revoked; they recover, but it is not "region pending".
        let revoked_sources: std::collections::HashSet<String> = self
            .source_states
            .lock_or_recover()
            .iter()
            .filter(|(_, state)| **state == crate::render::document::SourceState::Revoked)
            .map(|(id, _)| id.clone())
            .collect();
        // Folder parent: this instance never gets the child tracks' audio (see `HostAudioState`).
        let folder_parent = self.renderer_owners().into_iter().any(|owner| {
            owner.host_audio_status().state
                == crate::render::extension::HostAudioState::FolderParentWithoutRegions
        });
        let now = std::time::Instant::now();
        let mut pending_since = self.pending_since.lock_or_recover();
        // Ids `seen` this pass are settled (timer cleared).
        let mut seen = std::collections::HashSet::new();
        // Ids present in this payload (item GUID or clip id); see the `retain` below.
        let mut present = std::collections::HashSet::new();
        let Some(clips) = payload["clips"].as_array_mut() else {
            return;
        };
        for track in self.ui_tracks_snapshot().values() {
            for item in &track.items {
                let item_id = item.geometry.item_id.clone();
                let Some(clip) = clips
                    .iter_mut()
                    .find(|clip| clip["id"] == format!("{namespace}ara-item-{}", item_id))
                else {
                    continue;
                };
                let has_source = clip["source_path"]
                    .as_str()
                    .is_some_and(|path| !path.is_empty());
                // `waiting` = still waiting for ARA audio: only it keeps its timer, others must
                // clear the start. No "reversed" state: reverse is rendered by the plugin and goes
                // through `ready` like forward.
                let (state, reason, waiting) = if clip_has_midi_content(clip) {
                    // MIDI item: no audio to wait for. Not `ready` (that means audio PCM is
                    // available); `midi_ready` = content ready, audio path not applicable.
                    ("midi_ready", None, false)
                } else if has_source {
                    ("ready", None, false)
                } else if claimed.contains(&item_id)
                    && source_by_item
                        .get(&item_id)
                        .is_some_and(|source| failed_sources.contains(source))
                {
                    // Source authorized but read failed: report the real cause, no timer. Requires
                    // `claimed`: an unclaimed item has no source, and the tables hold facts of
                    // other items on the same source.
                    ("unavailable", Some("source_read_failed"), false)
                } else if claimed.contains(&item_id)
                    && source_by_item
                        .get(&item_id)
                        .is_some_and(|source| revoked_sources.contains(source))
                {
                    // T8: "temporarily revoked" must stay apart from "region still allocating":
                    // the remedies are opposite (wait a tick vs. edit in the host).
                    ("unavailable", Some("source_revoked"), false)
                } else if folder_parent && !claimed.contains(&item_id) {
                    ("unavailable", Some("folder_parent"), false)
                } else if !claimed.contains(&item_id) {
                    // "No region claims it" ranks after folder parent and before take switch
                    // (a take switch only exists for claimed items). State stays `pending`, the
                    // reason code is precise; source-state branches above require `claimed`.
                    let since = *pending_since.entry(item_id.clone()).or_insert(now);
                    clip["wait_seconds"] = serde_json::json!(now.duration_since(since).as_secs());
                    ("pending", Some("unclaimed"), true)
                } else if authorized_by_item.get(&item_id).is_some_and(|authorized| {
                    // Terminal state kept: provable fact (authorized take GUID differs from the
                    // host's current one), not a timer product; remedy is undo or re-edit.
                    item.takes
                        .iter()
                        .find(|take| take.active)
                        .is_none_or(|take| &take.geometry.take_id != authorized)
                }) {
                    ("unavailable", Some("take_switched"), false)
                } else {
                    // B4: never escalate "we did not observe it" into a terminal "host will not
                    // come": keep reporting `pending` and emit `wait_seconds` as a reading.
                    let since = *pending_since.entry(item_id.clone()).or_insert(now);
                    clip["wait_seconds"] = serde_json::json!(now.duration_since(since).as_secs());
                    ("pending", None, true)
                };
                clip["host_media"] = serde_json::json!(state);
                if let Some(reason) = reason {
                    clip["host_media_reason"] = serde_json::json!(reason);
                }
                if !waiting {
                    seen.insert(item_id.clone());
                }
                // `present` is separate from `seen`: the TTL may only reclaim entries that left
                // the payload, otherwise state would flip between pending/unavailable.
                present.insert(item_id);
            }
        }
        // H2: facts every ARA host has. The pass above relies on `ui_tracks`, filled only on
        // hosts with a native extension (not Cubase/Nuendo/Studio One). Here: `source_path` =>
        // `ready`; source in `source_failures` => `unavailable:source_read_failed`; else
        // `pending`, timed per clip id (`pending_since`). The timer is needed because waiting
        // has no upper bound.
        {
            let clips = payload["clips"].as_array_mut();
            if let Some(clips) = clips {
                // Lock order: `regions` before `source_failures` (see `document.rs`; taking
                // them in reverse is ABBA), so copy the region->source map out first. Do not
                // lock `pending_since` again: the outer guard is held and `Mutex` is not
                // reentrant.
                let region_source: std::collections::HashMap<u64, String> = self
                    .regions
                    .lock_or_recover()
                    .iter()
                    .map(|(key, region)| (*key, region.audio_source_persistent_id.clone()))
                    .collect();
                let failures = self.source_failures.lock_or_recover();
                let now = std::time::Instant::now();
                for clip in clips.iter_mut() {
                    if clip.get("host_media").is_some() {
                        continue;
                    }
                    let Some(id) = clip["id"].as_str().map(str::to_owned) else {
                        continue;
                    };
                    let has_source = clip["source_path"]
                        .as_str()
                        .is_some_and(|path| !path.is_empty());
                    if clip_has_midi_content(clip) {
                        // Same contract as the first pass: MIDI content never waits for audio.
                        clip["host_media"] = serde_json::json!("midi_ready");
                        pending_since.remove(&id);
                        continue;
                    }
                    if has_source {
                        clip["host_media"] = serde_json::json!("ready");
                        // Has audio => settled: clear the timer.
                        pending_since.remove(&id);
                        continue;
                    }
                    // Source identity: the clip id derives from the region key.
                    let failed = crate::render::document::parse_region_key_from_clip_id(&id)
                        .and_then(|key| region_source.get(&key).cloned())
                        .is_some_and(|source| failures.contains_key(&source));
                    if failed {
                        clip["host_media"] = serde_json::json!("unavailable");
                        clip["host_media_reason"] = serde_json::json!("source_read_failed");
                        pending_since.remove(&id);
                        continue;
                    }
                    // B4: same contract as the first pass; waiting never escalates to a terminal
                    // state.
                    let since = *pending_since.entry(id.clone()).or_insert(now);
                    clip["host_media"] = serde_json::json!("pending");
                    clip["wait_seconds"] = serde_json::json!(now.duration_since(since).as_secs());
                    // Still waiting => keep the start: add to `present`, not `seen`.
                    present.insert(id.clone());
                }
            }
        }
        // TTL: GUIDs that vanish from the inventory never enter `seen` and would leak for the
        // document lifetime; 20 s (10x `PENDING_MEDIA_TIMEOUT`) means they will not return.
        let stale_after = PENDING_MEDIA_TIMEOUT * 10;
        pending_since.retain(|id, since| {
            // Settled (source / terminal reason) => clear the timer.
            if seen.contains(id) {
                return false;
            }
            // Entries still in the payload keep their start, or state would flip every 20 s.
            present.contains(id) || now.duration_since(*since) < stale_after
        });
        // T-B0-4: one per-clip media reading line, printed when the counts change (counts, not
        // one line per clip, to tell "all waiting" from "two waiting").
        {
            let (mut ready, mut midi_ready, mut pending, mut unavailable, mut unknown) =
                (0usize, 0usize, 0usize, 0usize, 0usize);
            let mut total = 0usize;
            // T-S2-7: also list which clips (presented id with state and reason), only the
            // non-ready ones.
            let mut notable: Vec<String> = Vec::new();
            if let Some(clips) = payload["clips"].as_array() {
                total = clips.len();
                for clip in clips {
                    let state = clip["host_media"].as_str().unwrap_or("unknown");
                    match state {
                        "ready" => {
                            ready += 1;
                            continue;
                        }
                        // MIDI-ready is its own column: it must not be mixed into `ready`
                        // (which implies a waveform).
                        "midi_ready" => {
                            midi_ready += 1;
                            continue;
                        }
                        "pending" => pending += 1,
                        "unavailable" => unavailable += 1,
                        _ => unknown += 1,
                    }
                    if notable.len() >= 8 {
                        continue;
                    }
                    let id = clip["id"].as_str().unwrap_or("");
                    let id = id.strip_prefix(namespace).unwrap_or(id);
                    let reason = clip["host_media_reason"].as_str().unwrap_or("-");
                    let source = if clip["source_path"].is_null() {
                        "-"
                    } else {
                        "src"
                    };
                    notable.push(format!("{id}={state}/{reason}/{source}"));
                }
                let settled = ready + midi_ready;
                if notable.len() < total.saturating_sub(settled) {
                    notable.push(format!(
                        "+{}",
                        total.saturating_sub(settled) - notable.len()
                    ));
                }
            }
            let line = format!(
                "[hfs] media ready={ready} midi={midi_ready} pending={pending} \
unavailable={unavailable} unknown={unknown} clips={total} facts={} dupes={} notready=[{}]",
                self.media_facts.lock_or_recover().len(),
                self.presentation_dupes.load(Ordering::Acquire),
                notable.join(", ")
            );
            let mut last = self.last_media_diag.lock_or_recover();
            if last.as_deref() != Some(line.as_str()) {
                *last = Some(line.clone());
                // Warn level: this line is the first scene of "pasted clips keep waiting for host
                // audio". Emitted only on change, and rate limited (same key, one line per 10 s).
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.media",
                    format_args!("{line}"),
                );
            }
        }
        // Skipped playback regions (MIDI / zero-length items...): report count and reason codes
        // language-neutrally; the frontend catalog localizes the text.
        let skipped = self.skipped_regions.lock_or_recover();
        if !skipped.is_empty() {
            payload["skipped_regions"] = serde_json::json!({
                "count": skipped.len(),
                "items": skipped
                    .iter()
                    .map(|(index, reason)| serde_json::json!({"index": index, "reason": reason}))
                    .collect::<Vec<_>>(),
            });
        }
    }
    /// Number of clips still "waiting for host audio" (`0` = nothing in flight). Counts only
    /// clips that started waiting and have not timed out, plus ARA clips without host identity;
    /// terminal `unavailable` causes are excluded. Same rule as
    /// [`Self::decorate_host_media_locked`].
    pub(crate) fn media_in_flight_items(&self, timeline: &TimelineState) -> usize {
        let missing: Vec<&str> = timeline
            .clips
            .iter()
            // MIDI content is never in flight (no audio source to wait for).
            .filter(|clip| {
                !clip.muted && clip.source_path().is_none() && clip.midi_content_kind().is_none()
            })
            .map(|clip| clip.id.as_str())
            .collect();
        if missing.is_empty() {
            return 0;
        }
        // Folder parent: the group never gets audio => not in flight.
        if self.renderer_owners().into_iter().any(|owner| {
            owner.host_audio_status().state
                == crate::render::extension::HostAudioState::FolderParentWithoutRegions
        }) {
            return 0;
        }
        // Authorized but read failed: terminal, not counted.
        let failed_items: std::collections::HashSet<String> = {
            // Lock order: `regions` before `region_items` (see `document.rs`).
            let regions = self.regions.lock_or_recover();
            let items = self.region_items_snapshot();
            let failures = self.source_failures.lock_or_recover();
            items
                .iter()
                .filter_map(|(key, item)| {
                    let source = regions.get(key)?.audio_source_persistent_id.clone();
                    failures.contains_key(&source).then(|| item.clone())
                })
                .collect()
        };
        let since = self.pending_since.lock_or_recover();
        let now = std::time::Instant::now();
        missing
            .iter()
            .filter(|id| {
                let Some(guid) = id.strip_prefix("ara-item-") else {
                    // ARA clip without host identity: still waiting to be claimed.
                    return true;
                };
                if failed_items.contains(guid) {
                    return false;
                }
                since
                    .get(guid)
                    .is_none_or(|at| now.duration_since(*at) < PENDING_MEDIA_TIMEOUT)
            })
            .count()
    }
    /// Writes the host audio reading into the GUI payload (language-neutral category; the
    /// frontend catalog localizes the text). Uses the editor instance's reading, selected by
    /// "non-playback instance" (not `is_editor_only()`), and writes nothing when none is found.
    pub(crate) fn decorate_host_audio(&self, payload: &mut serde_json::Value) {
        let owners = self.renderer_owners();
        // Must compare document identity: after a project reopen old and new documents may each
        // have a renderer, and picking any non-playback instance would read **another document's**
        // state (usually `Ready`).
        let owner = owners
            .iter()
            .find(|owner| {
                owner.is_non_playback()
                    && owner
                        .editor_document()
                        .is_ok_and(|bound| bound.id == self.id)
            })
            .cloned();
        // Single reading source: the document-level, per-beat host audio reading (see
        // `DocumentSession::publish_host_audio`), not tied to any instance.
        let reading = self.host_audio_reading();
        let waiting = payload["clips"].as_array().map_or(0, |clips| {
            clips
                .iter()
                .filter(|clip| {
                    // MIDI content is not "waiting for audio" (see `clip_has_midi_content`).
                    !clip_has_midi_content(clip)
                        && clip
                            .get("source_path")
                            .and_then(|value| value.as_str())
                            .is_none_or(str::is_empty)
                })
                .count()
        });
        // T10: renderers exist but none serves this document: report a terminal, actionable
        // reading instead of another document's `Ready`. `is_non_playback()` is not required: the
        // fact is independent of role, and silence here left clips waiting with no error.
        let bound_elsewhere = owners.iter().any(|owner| {
            owner
                .editor_document()
                .is_ok_and(|bound| bound.id != self.id)
        });
        if bound_elsewhere {
            payload["host_audio"] = serde_json::json!({
                "state": "not_bound",
                "waiting_clips": waiting,
                "skipped_clips": self.skipped_regions.lock_or_recover().len(),
                "reason": "bound-to-other-document",
            });
            payload["ara_binding"] = serde_json::json!({
                "bound": false,
                "bound_once": self.ever_had_renderer(),
                "renderers": owners.len(),
                "reason": "bound-to-other-document",
                "documents": owners
                    .iter()
                    .filter_map(|owner| owner.bound_document_id())
                    .collect::<Vec<_>>(),
            });
            return;
        }
        // The only silent case: no renderer, never bound, no clip waiting (an empty project).
        // Every other "no owner" case must speak or the frontend keeps the previous value.
        if owner.is_none() && owners.is_empty() && !self.ever_had_renderer() && waiting == 0 {
            return;
        }
        payload["ara_binding"] = match owner.as_ref() {
            Some(owner) => serde_json::json!({
                "bound": owner.is_ara_bound(),
                "bound_once": owner.was_bound_before(),
                "document_alive": owner.editor_document().is_ok(),
                "native_host": owner.native_host().is_some(),
                "bound_document_id": owner.bound_document_id(),
                "closed": owner.is_closed(),
                "renderers": owners.len(),
            }),
            // Renderers exist but none serves this document: report it, with this document's own
            // reading (so it cannot pass as another document's).
            None => serde_json::json!({
                "bound": false,
                "bound_once": self.ever_had_renderer(),
                "renderers": owners.len(),
                "reason": "no-editor-instance",
                "documents": owners
                    .iter()
                    .filter_map(|owner| owner.bound_document_id())
                    .collect::<Vec<_>>(),
            }),
        };
        if owner.is_none() {
            payload["host_audio"] = serde_json::json!({
                "state": "not_bound",
                "waiting_clips": waiting,
                "skipped_clips": self.skipped_regions.lock_or_recover().len(),
                "reason": if owners.is_empty() { "no-renderer" } else { "no-editor-instance" },
            });
            return;
        }
        let status = reading.status;
        // Restore reading is written here: which instance restored depends on where the host sent
        // the payload, so look at all renderers of the document. Pending is not failure
        // (`pending_reason` says what is awaited).
        let restore_failed = owners.iter().any(|owner| owner.restore_failed());
        let restore_pending = owners
            .iter()
            .any(|owner| owner.restore_status_name() == "pending");
        let restore_status = if restore_failed {
            "failed"
        } else if restore_pending {
            "pending"
        } else if owners
            .iter()
            .any(|owner| owner.restore_status_name() == "applied")
        {
            "applied"
        } else {
            "never"
        };
        payload["ara_restore"] = serde_json::json!({
            "status": restore_status,
            "applied_generation": owners
                .iter()
                .map(|owner| owner.restore_report().2)
                .max()
                .unwrap_or(0),
            "pending_reason": owners
                .iter()
                .find_map(|owner| owner.restore_pending_reason()),
            "error": owners
                .iter()
                .find_map(|owner| owner.restore_report().1),
        });
        // On ARA-only hosts `status` alone is wrong: `refresh_ui_inventory` resets `host_audio` to
        // `Ready`. Raise the reading with the ARA in-flight count (`media_in_flight_items`, same
        // source as `state()`), but only when the host reports `Ready`, so real host categories
        // such as `FolderParentWithoutRegions` are not overwritten.
        let mut state = status.state;
        let mut waiting = status.waiting_items;
        if state == crate::render::extension::HostAudioState::Ready {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let in_flight = timeline
                .as_ref()
                .map_or(0, |timeline| self.media_in_flight_items(timeline));
            if in_flight > 0 {
                state = crate::render::extension::HostAudioState::AwaitingRegions;
                waiting = in_flight;
            }
        }
        let failures = self.source_failures.lock_or_recover().len();
        // Three tiers: "host has not delivered regions", "regions exist but sample access is not
        // open", and "plugin rejected the region" (looks like waiting but never arrives).
        // Read failure is terminal. Clone the rejection cause first (it is bound by value below).
        let rejection = self.last_region_rejection();
        let rejection_reason = rejection.clone();
        if failures > 0 {
            state = crate::render::extension::HostAudioState::SourceReadFailed;
            waiting = failures;
        } else if rejection.is_some() {
            // Report only when no region was received (`regions_assigned == 0`); a historic
            // rejection must not mask normal operation.
            if state == crate::render::extension::HostAudioState::AwaitingRegions
                || state == crate::render::extension::HostAudioState::AwaitingSamplesAccess
            {
                state = crate::render::extension::HostAudioState::RegionRejected;
                waiting = waiting.max(1);
            }
        } else if state == crate::render::extension::HostAudioState::AwaitingRegions
            && !self.samples_access_granted.load(Ordering::Acquire)
        {
            state = crate::render::extension::HostAudioState::AwaitingSamplesAccess;
        }
        // Restore failure is reported separately (audio works, parameters/curves are lost) and
        // ranks below read failure and rejected regions. T-D6: `restore_failed` is a historic
        // reading; it only counts as unresolved while an unmerged payload is still held.
        let restore_failed = self
            .renderer_owners()
            .iter()
            .any(|owner| owner.restore_failed() && owner.has_pending_restore());
        if restore_failed
            && state != crate::render::extension::HostAudioState::SourceReadFailed
            && state != crate::render::extension::HostAudioState::RegionRejected
        {
            state = crate::render::extension::HostAudioState::RestoreUnresolved;
            waiting = waiting.max(1);
        }
        let restore_reason = if restore_failed {
            self.renderer_owners()
                .iter()
                .find_map(|owner| owner.restore_report().1)
        } else {
            None
        };
        // Skipped playback regions are reported with the host reading (see
        // `DocumentSession::skipped_regions`). "Skipped" is not "not shown": with a host
        // inventory the assembler yields a clip for every item, so skips count as "not shown"
        // only on ARA-only backends.
        let skipped = if self.ui_tracks_snapshot().is_empty() {
            self.skipped_regions.lock_or_recover().len()
        } else {
            0
        };
        let reason = match state {
            crate::render::extension::HostAudioState::RegionRejected => rejection_reason,
            crate::render::extension::HostAudioState::RestoreUnresolved => restore_reason,
            _ => None,
        };
        // T-C6: expose counts showing which link broke, so a screenshot is enough.
        let debug = serde_json::json!({
            // How long the model has been dirty (ms).
            "model_dirty_ms": self.model_dirty_elapsed().map(|elapsed| elapsed.as_millis()),
            "regions": self.regions.lock_or_recover().len(),
            "items": self.region_items_snapshot().len(),
            "authorized": self.authorized_takes.lock_or_recover().len(),
            "pcm": self.edit_sources.lock_or_recover().len(),
            "facts": self.media_facts.lock_or_recover().len(),
            "renderers": self.renderer_owners().len(),
        });
        // Degraded clips (present but silent): out-of-range regions yield a clip with an empty
        // source window; report the count language-neutrally.
        let degenerate = self
            .region_rows
            .lock_or_recover()
            .iter()
            .filter(|row| row.degenerate)
            .count();
        payload["host_audio"] = serde_json::json!({
            "state": state.as_str(),
            "waiting_clips": waiting,
            "skipped_clips": skipped,
            "degenerate_clips": degenerate,
            "debug": debug,
            // Attach the cause only for real faults; `awaiting_regions` is a normal intermediate.
            "reason": reason,
            // Milliseconds since the last write; the frontend switches the banner after 2 s (the
            // plugin itself stalled, not "host has not given it").
            "age_ms": reading.age_ms(),
            // `progress` says how far `connecting` has got.
            "progress": {
                "created": reading.facts.instances,
                "assigned": reading.facts.assigned,
                "bound": reading.facts.bound,
            },
        });
    }
    /// Projects ordinary manual/auto fades and snap offset to the GUI while the kernel keeps
    /// consuming the unbaked-fade ARA timeline. Follows only verified region keys. Returns a
    /// patch, not a rewritten timeline (see [`FadeProjection`]): no clone, and "no answer" is
    /// never written as 0.
    pub(crate) fn project_ui_fades_locked(
        &self,
        fades: &std::collections::BTreeMap<String, crate::fade::FadeStyle>,
    ) -> FadeProjection {
        let identities = self.clip_ids.lock_or_recover().clone();
        let mut projection = FadeProjection {
            revision: self.ui_geometry_revision.load(Ordering::Acquire),
            expected: identities
                .values()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            clips: std::collections::BTreeMap::new(),
        };
        for owner in self.renderer_owners() {
            for bound in owner.host_geometries_locked(self) {
                let Some(id) = identities.get(&bound.region_key) else {
                    continue;
                };
                let geometry = bound.geometry;
                let mut fields = ClipFadeFields {
                    item_gain: geometry.item_gain as f32,
                    snap_offset_sec: geometry.snap_offset_sec,
                    fade_in_sec: geometry.fade_in_sec,
                    fade_out_sec: geometry.fade_out_sec,
                    auto_fade_in_sec: geometry.auto_fade_in_sec,
                    auto_fade_out_sec: geometry.auto_fade_out_sec,
                    fade_in_shape: geometry.fade_in_shape,
                    fade_out_shape: geometry.fade_out_shape,
                    ..ClipFadeFields::default()
                };
                // Split by axis: the curvature field depends on host version (<=7.80
                // `D_FADE*DIR`, >=7.81 `D_FADE*DIR_NEW`); the wrong one is not authoritative.
                let (in_dir, out_dir) = match geometry.fade_axes_v2 {
                    Some(true) => (geometry.fade_in_dir_new, geometry.fade_out_dir_new),
                    _ => (geometry.fade_in_dir, geometry.fade_out_dir),
                };
                fields.fade_in_dir = in_dir;
                fields.fade_out_dir = out_dir;
                // S is the second axis of the new field set (`D_FADE*DIR2_NEW`); write it to the
                // clip so payload and write-back dedup share one value. Old-axis hosts: always 0.
                let (in_s, out_s) = match geometry.fade_axes_v2 {
                    Some(true) => (geometry.fade_in_dir2_new, geometry.fade_out_dir2_new),
                    _ => (0.0, 0.0),
                };
                fields.fade_in_s = in_s;
                fields.fade_out_s = out_s;
                if self
                    .regions
                    .lock_or_recover()
                    .get(&bound.region_key)
                    .is_some_and(|region| {
                        region.has_content_based_fade_at_head
                            || region.has_content_based_fade_at_tail
                    })
                {
                    // Delegated: HFS's own `FadeStyle` renders the curve; S has no place there,
                    // so it is explicitly zero.
                    let style = fades.get(&geometry.item_id).cloned().unwrap_or_default();
                    fields.fade_in_shape = style.in_shape;
                    fields.fade_out_shape = style.out_shape;
                    fields.fade_in_dir = style.in_dir;
                    fields.fade_out_dir = style.out_dir;
                    fields.fade_in_s = 0.0;
                    fields.fade_out_s = 0.0;
                }
                projection.clips.insert(id.clone(), fields);
            }
        }
        projection
    }
    /// Writes only the end the host explicitly delegated; the other end stays with the host.
    pub(crate) fn project_audio_fades_locked(
        &self,
        timeline: &mut TimelineState,
        edits: &crate::state_channel::EditState,
    ) -> Result<(), String> {
        let identities = self.clip_ids.lock_or_recover().clone();
        let regions = self.regions.lock_or_recover().clone();
        // Flatten all owners' region bindings into one table (a delegated clip can belong to a
        // multi-region owner, e.g. FX on a folder track).
        let geometries = self
            .renderer_owners()
            .iter()
            .flat_map(|owner| owner.host_geometries_locked(self))
            .map(|bound| (bound.region_key, bound.geometry))
            .collect::<std::collections::HashMap<_, _>>();
        for clip in &mut timeline.clips {
            // A missing identity/region only skips this clip (same rule as the missing host
            // geometry `continue` below); failing the whole function would mute the track.
            let Some(key) = identities
                .iter()
                .find(|(_, id)| id.as_str() == clip.id)
                .map(|(key, _)| *key)
            else {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.fade-region-identity",
                    format_args!(
                        "[ara] clip {} has no fade region identity this round; its delegated \
                         fades are not projected (other clips are unaffected)",
                        clip.id
                    ),
                );
                continue;
            };
            let Some(region) = regions.get(&key) else {
                continue;
            };
            if !region.has_content_based_fade_at_head && !region.has_content_based_fade_at_tail {
                continue;
            }
            let Some(geometry) = geometries.get(&key).cloned() else {
                // Degrade instead of failing: host geometry is always absent on ARA-only hosts, and
                // propagating `?` would stop the renderer from ever publishing. Keep ARA's own fade
                // info (same rule as `ara::mapping` skipping bad regions).
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.delegated-fade-geometry",
                    format_args!(
                        "[ara] delegated content fade for clip {} has no host geometry; \
                         keeping the ARA-declared fades",
                        clip.id
                    ),
                );
                continue;
            };
            let style = edits
                .fades
                .get(&geometry.item_id)
                .cloned()
                .unwrap_or_default();
            if region.has_content_based_fade_at_head {
                clip.fade_in_sec = geometry.fade_in_sec;
                clip.auto_fade_in_sec = geometry.auto_fade_in_sec;
                clip.fade_in_shape = style.in_shape;
                clip.fade_in_dir = style.in_dir;
                // The delegated end is rendered by HFS's `FadeStyle` => S is 0.
                clip.fade_in_s = 0.0;
            }
            if region.has_content_based_fade_at_tail {
                clip.fade_out_sec = geometry.fade_out_sec;
                clip.auto_fade_out_sec = geometry.auto_fade_out_sec;
                clip.fade_out_shape = style.out_shape;
                clip.fade_out_dir = style.out_dir;
                clip.fade_out_s = 0.0;
            }
        }
        Ok(())
    }
    /// Host take fact projection: seeds render inputs ARA cannot express (direction, loop
    /// source, channel mode; see `ara::mapping::LOST_FIELDS`) onto the timeline after every
    /// rebuild, keyed by item GUID (works for items without region). Same rule as
    /// [`Self::project_host_mutes_locked`] and
    /// [`Self::project_plugin_musical_context_locked`].
    pub(crate) fn project_host_take_facts_locked(&self, timeline: &mut TimelineState) {
        // Total media duration from ARA `AudioSource.durationSeconds` (independent of PCM
        // authorization): the reversed mirror-coordinate restoration needs it, and the clip's own
        // duration fields are empty before authorization.
        let (media_by_item, media_by_source) = {
            let mapped = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            mapped
                .as_ref()
                .map(media_duration_indexes)
                .unwrap_or_default()
        };
        // Snapshot of region key -> item GUID, released at once. Lock order is `timeline` before
        // `region_items` (see `document.rs`); holding `region_items` while taking `timeline`
        // is a real deadlock window.
        let region_items: std::collections::HashMap<u64, String> =
            (*self.region_items_snapshot()).clone();
        // The clip's host item GUID: both id shapes resolve (see `present_identity`).
        let guid_of = |clip_id: &str| -> Option<String> {
            match present_identity(clip_id, &region_items) {
                Some(HostIdentity::Item(guid)) => Some(guid),
                _ => None,
            }
        };
        // item GUID -> (direction, loop source, channel mode, host source window) of the
        // **active take**; the window `(start, span)` only serves the mirror-coordinate restore.
        let facts: std::collections::HashMap<String, HostItemFacts> = self
            .ui_tracks_snapshot()
            .values()
            .flat_map(|track| &track.items)
            .map(|item| {
                let active = item.takes.iter().find(|take| take.active);
                // Unreadable direction => forward (`take_reversed` is already a `bool`).
                let reversed = active.is_some_and(|take| take.reversed);
                // Loop source / channel mode are item or active-take level; fall back to the item's
                // authoritative geometry without an active take.
                let geometry = active.map(|take| &take.geometry).unwrap_or(&item.geometry);
                // All host readings for window solving, frozen per item (total media length is
                // looked up per clip, see `media_by_item` / `media_by_source`).
                let host = active.map(|take| HostTakeFacts {
                    start_offset_sec: take.geometry.source_start_sec,
                    item_length_sec: take.geometry.duration_sec,
                    play_rate_signed: take.geometry.play_rate_signed,
                    section: take.geometry.section,
                });
                (
                    item.geometry.item_id.clone(),
                    HostItemFacts {
                        reversed,
                        loop_source: geometry.loop_source,
                        host,
                    },
                )
            })
            .collect();
        // Single projection: direction/loop/channel mode are written by `host::facts`; this only
        // adds the reversed mirror-coordinate restore (needs the total media duration).
        let host_facts =
            crate::host::facts::HostFacts::from_tracks(self.ui_tracks_snapshot().values());
        for clip in &mut timeline.clips {
            // Key by suffix: editor timeline ids carry the GUI namespace (see `host_item_guid`).
            let Some(guid) = guid_of(&clip.id) else {
                continue;
            };
            let Some(item_facts) = facts.get(&guid) else {
                continue;
            };
            host_facts.project(clip, &guid, crate::host::facts::ProjectScope::Render);
            // Reversed mirror-coordinate restore: ARA reports region times in already-mirrored
            // coordinates (`D_STARTOFFS` = source length - forward start - span), while the
            // kernel wants the forward window end; using ARA's range directly would mirror twice.
            // The shared solve lives in `hifishifter_kernel::take_geometry` (bit-identical with the
            // standalone `.rpp` import, idempotent, host readings are the only source).
            let by_source = clip
                .active_take()
                .source_path
                .as_deref()
                .and_then(|source| media_by_source.get(source).copied());
            let media =
                reversed_media_duration(media_by_item.get(&guid).copied().or(by_source), clip);
            let host_window = item_facts.host.as_ref().and_then(|host| {
                host.to_geometry(media, item_facts.reversed, item_facts.loop_source)
                    .forward_source_window()
            });
            // Read -> write -> read: the host soffs folded back through the solve must return to the
            // original; a non-zero residual means the mirror axis is reversed (read side only).
            if let (Some(host), Some(window)) = (item_facts.host.as_ref(), host_window) {
                if item_facts.reversed {
                    let axis =
                        hifishifter_kernel::take_geometry::take_axis_sec(host.section, media, None);
                    let residual = hifishifter_kernel::take_geometry::roundtrip_residual(
                        window,
                        axis,
                        host.start_offset_sec,
                    );
                    if residual.is_some_and(|residual| residual.abs() > 1e-6) {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "ara.reversed-roundtrip",
                            format_args!(
                                "[ara] reversed round-trip residual {:.9}s for item {guid}: \
                                 host soffs={:.6} axis={:?} forward=[{:.6},{:.6}]; the host and \
                                 the plugin disagree about the mirror convention",
                                residual.unwrap_or(0.),
                                host.start_offset_sec,
                                axis,
                                window.start(),
                                window.end(),
                            ),
                        );
                    }
                }
            }
            let window = host_window;
            if let Some(window) = window {
                clip.set_source_start_sec(window.start());
                clip.set_source_end_sec(window.end());
                // Write the window to the **active take** only (all takes if the active identity is
                // unresolvable); other takes may have different source windows.
                for take in active_takes_of(clip) {
                    take.source_start_sec = window.start();
                    take.source_end_sec = window.end();
                }
            } else if clip.reversed() {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.reversed-window",
                    format_args!(
                        "[ara] reversed item {guid} has no active take geometry; the clip \
                         keeps the host's mirrored coordinates and will render shifted"
                    ),
                );
            }
        }
    }

    /// Projects the host inventory's **item geometry** (position/length) onto a timeline's clips.
    /// Needed because moving an item does not guarantee a `remap_and_log` rebuild of
    /// `document.timeline`, so render input would not follow the GUI; it must read the **same**
    /// inventory as the GUI (see `HostFacts::project`).
    /// Returns the number of clips changed.
    pub(crate) fn project_host_item_geometry_locked(&self, timeline: &mut TimelineState) -> usize {
        // Single projection (see `host::facts`): position/length/rate/direction/loop/channel/mute/
        // gain are written by one function; the rate is part of the line layout key.
        let facts = crate::host::facts::HostFacts::from_tracks(self.ui_tracks_snapshot().values());
        if facts.is_empty() {
            return 0;
        }
        let mut changed = 0_usize;
        for clip in &mut timeline.clips {
            // Take an owned GUID: `host_item_guid` borrows `clip.id`, and the next line borrows
            // the whole clip mutably.
            let Some(guid) = host_item_guid(&clip.id).map(str::to_owned) else {
                continue;
            };
            let report = facts.project(clip, &guid, crate::host::facts::ProjectScope::Render);
            if report.changed {
                changed += 1;
            }
        }
        changed
    }
    /// Effective item mute is projected by the document's unique region identity; not stored as
    /// HFS's own writable track state.
    pub(crate) fn project_host_mutes_locked(&self, timeline: &mut TimelineState) {
        let identities = self.clip_ids.lock_or_recover();
        for owner in self.renderer_owners() {
            for bound in owner.host_geometries_locked(self) {
                let Some(id) = identities.get(&bound.region_key) else {
                    continue;
                };
                if let Some(clip) = timeline.clips.iter_mut().find(|clip| &clip.id == id) {
                    crate::host::facts::write_mute(clip, bound.geometry.muted);
                }
            }
        }
    }
    /// Plugin-owned musical-scale projection: seeds `PluginMusicalContext` onto the timeline after
    /// every rebuild (`ara_document_to_timeline` does not carry `project_scale_notes` or
    /// `tempo_map`, and the render cache key depends on them; same rule as
    /// [`Self::project_host_mutes_locked`]). Cached, since it runs on every
    /// `workspace_timeline_locked` and `settings()` clones the whole `UiSettings`.
    pub(crate) fn project_plugin_musical_context_locked(&self, timeline: &mut TimelineState) {
        let host_tempo_map = self.host_tempo_map.lock_or_recover().clone();
        let key = crate::render::document::MusicalProjectionKey::new(
            crate::settings_store::revision(),
            *self.host_meter.lock_or_recover(),
            host_tempo_map.clone(),
        );
        let mut cache = self.musical_projection.lock_or_recover();
        if cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let musical = crate::settings_store::settings().plugin_musical_context;
            let meter = *self.host_meter.lock_or_recover();
            let (project_scale_notes, tempo_map) =
                hifishifter_kernel::state::plugin_musical_projection(
                    &musical,
                    meter.bpm,
                    meter.numerator,
                    meter.denominator,
                );
            // Overridden here: the kernel fills each scale point with a single host bpm; with a
            // multi-point tempo map each point needs the tempo at its own position, done on the
            // plugin side so the kernel projection signature stays unchanged.
            let tempo_map = match (tempo_map, host_tempo_map.as_ref()) {
                (Some(mut points), Some(host_map)) => {
                    for point in &mut points {
                        if let Some(bpm) = host_map.bpm_at(point.position_sec) {
                            if bpm.is_finite() && bpm > 0.0 {
                                point.bpm = bpm;
                            }
                        }
                        // Likewise the time signature at the point's position.
                        if let Some((numerator, denominator)) =
                            host_map.meter_at(point.position_sec)
                        {
                            point.numerator = Some(numerator);
                            point.denominator = Some(denominator);
                        }
                    }
                    Some(points)
                }
                (points, _) => points,
            };
            *cache = Some((
                key,
                crate::render::document::PluginMusicalProjection {
                    project_scale_notes,
                    tempo_map,
                },
            ));
        }
        if let Some((_, projection)) = cache.as_ref() {
            timeline.project_scale_notes = projection.project_scale_notes.clone();
            timeline.tempo_map = projection.tempo_map.clone();
        }
    }
    /// No PCM copy or host getter; pending curves can update visible host fades independently.
    /// Does not clone the whole workspace timeline (see [`FadeProjection`]).
    pub(crate) fn ui_fade_projection(&self) -> Result<FadeProjection, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        if !self.is_alive() {
            return Err(crate::editor::errors::DOCUMENT_CLOSED.error());
        }
        let fades = self
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .fades
            .clone();
        Ok(self.project_ui_fades_locked(&fades))
    }
    /// Non-realtime short transaction reading the full authorized scope; zero allocation may only
    /// yield zero regions, not "whole document".
    // Non-realtime diagnostic entry, kept for authorized-scope checks.
    #[cfg(test)]
    pub(crate) fn workspace_scope(&self) -> Result<WorkspaceScope, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        self.workspace_scope_locked()
    }
    /// Caller holds the transaction; re-validates real model-ref ownership, rejecting
    /// cross-document or destroyed regions.
    pub(crate) fn workspace_scope_locked(&self) -> Result<WorkspaceScope, String> {
        if !self.is_alive() {
            return Err(crate::editor::errors::DOCUMENT_CLOSED.error());
        }
        let mut regions = BTreeSet::new();
        let mut derived = false;
        for owner in self.renderer_owners() {
            // T1: same criterion, document-level derivation allowed. The result is the union of
            // **all owners** of this document, so `sequence_regions` may fill in "not yet told".
            // Not `assigned_regions()` (per-instance, and whole-batch `resolve` failing on one
            // stale key empties the workspace).
            let scope = owner
                .assigned_scope(self, None, true)
                .map_err(|e| e.to_string())?;
            derived |= scope.source == crate::render::extension::ScopeSource::DocumentDerived;
            regions.extend(scope.keys);
        }
        if derived {
            // A normal fallback (REAPER `[editor, view]` often has no renderer assignment). Rate
            // limited because it sits on the workspace refresh path (~1000/s with 52 instances);
            // the text is built only after output is confirmed (`emit_limited_lazy`).
            let region_count = regions.len();
            hifishifter_kernel::log_limiter::emit_limited_lazy(
                log::Level::Debug,
                "ara.workspace.document-derived",
                || {
                    format!(
                        "[ara] no renderer assignment this round; the workspace scope was derived \
                         from the document's region sequences ({region_count} region(s))"
                    )
                },
            );
        }
        if !regions.is_empty() {
            // Filter per entry instead of whole-batch `resolve`: one unregistered key would fail the
            // whole timeline. The write path already uses per-entry `owner_of`.
            let owners = region_owners().lock_or_recover();
            let mut dropped = 0_usize;
            regions.retain(|key| match owners.owner_of(*key) {
                Some(document) if document == self.id => true,
                Some(_) => {
                    dropped += 1;
                    false
                }
                None => {
                    dropped += 1;
                    false
                }
            });
            drop(owners);
            if dropped > 0 {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.workspace.scope-dropped",
                    format_args!(
                        "[ara] {dropped} assigned region key(s) are not owned by this document \
                         (destroyed, or re-sent by the host after a split); the rest of the \
                         workspace scope is unaffected"
                    ),
                );
            }
        }
        Ok(WorkspaceScope { regions })
    }
    /// Multi-track snapshot of the original GUI: only widens the view/edit scope, never changes
    /// any playback renderer's mix ownership.
    pub fn workspace_timeline(&self) -> Result<TimelineState, String> {
        let _transaction = self
            .transaction
            .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        self.workspace_timeline_locked()
    }
    pub(crate) fn workspace_timeline_locked(&self) -> Result<TimelineState, String> {
        let scope = self.workspace_scope_locked()?;
        let mut invalid_keys = 0_usize;
        let clips = scope
            .regions
            .iter()
            // A missing identity derives from the region key (see `clip_id_for`): not fatal in the
            // window between region assignment and `clip_ids` recompute. key==0 is invalid and is
            // only skipped, so one bad key cannot fail the whole timeline.
            .filter_map(|key| match self.clip_id_for(*key) {
                Some(id) => Some(id),
                None => {
                    invalid_keys += 1;
                    None
                }
            })
            .collect::<BTreeSet<_>>();
        if invalid_keys > 0 {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.workspace.invalid-region-key",
                format_args!(
                    "[ara] {invalid_keys} assigned region(s) have no usable key this round; \
                     they are omitted from the workspace timeline"
                ),
            );
        }
        let mut timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone()
            .ok_or("host timeline unavailable")?;
        // MIDI items have no ARA region but must still appear; they are legitimate members of the
        // host item graph, not a second clip set.
        timeline.clips.retain(|clip| {
            clips.contains(&clip.id) || clip.takes.iter().any(|take| take.midi_take.is_some())
        });
        // One id, one clip: two regions claiming one item map both keys to the same id, so the
        // `retain` above keeps **two** clips and the same material would render twice (+6 dB).
        // Keep the sourced one (an unsourced one renders silent and would mask it).
        {
            // Compute which clip to keep per id first, then filter once; `timeline.clips` cannot be
            // read inside `retain` (mutably borrowed), so freeze an (id -> index) table.
            let mut best: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for (index, clip) in timeline.clips.iter().enumerate() {
                let better = match best.get(&clip.id) {
                    None => true,
                    // The existing one has no source but this one has => replace.
                    Some(previous) => {
                        timeline.clips[*previous].source_path().is_none()
                            && clip.source_path().is_some()
                    }
                };
                if better {
                    best.insert(clip.id.clone(), index);
                }
            }
            let dropped = timeline.clips.len() - best.len();
            if dropped > 0 {
                let mut index = 0_usize;
                timeline.clips.retain(|clip| {
                    let keep = best.get(&clip.id) == Some(&index);
                    index += 1;
                    keep
                });
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.render.duplicate-clip",
                    format_args!(
                        "[ara] render timeline dropped {dropped} duplicate clip(s): one host item \
                         must render exactly once"
                    ),
                );
            }
        }
        // Split derivation: the right half borrows the parent's authorized media (the render path
        // needs it too, see `derive_split_media`).
        {
            let lineage = self.split_media_from.lock_or_recover().clone();
            derive_split_media(&mut timeline, &lineage, &|id: &str| id.to_owned());
        }
        self.project_host_mutes_locked(&mut timeline);
        self.project_host_take_facts_locked(&mut timeline);
        self.project_plugin_musical_context_locked(&mut timeline);
        let mut tracks = timeline
            .clips
            .iter()
            .map(|clip| clip.track_id.clone())
            .collect::<BTreeSet<_>>();
        for track in self.ui_tracks_snapshot().values() {
            if timeline.tracks.iter().any(|t| t.id == track.id) {
                tracks.insert(track.id.clone());
            }
        }
        // Keep original GUI group roots; parent chains follow the real host graph only, unknown or
        // cyclic parents must not create phantom tracks.
        for id in tracks.clone() {
            let mut current = id;
            let mut visited = BTreeSet::new();
            while visited.insert(current.clone()) {
                // No `?` propagation: a missing track identity is not fatal (MIDI items have no ARA
                // region; the assembler fills their track rows). Defend per clip and filter clips
                // pointing at a missing track below.
                let Some(track) = timeline.tracks.iter().find(|track| track.id == current) else {
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "ara.workspace.track-identity-missing",
                        format_args!(
                            "[ara] workspace clip references a track that does not exist: {current}"
                        ),
                    );
                    break;
                };
                let Some(parent) = &track.parent_id else {
                    break;
                };
                tracks.insert(parent.clone());
                current = parent.clone();
            }
            if timeline
                .tracks
                .iter()
                .find(|track| track.id == current)
                .is_some_and(|track| track.parent_id.is_some())
            {
                return Err("workspace track parent cycle".into());
            }
        }
        // Keep a log line: dropping a clip-less ARA track that is not in the host inventory is
        // right, but without a trace nobody can tell when and why it vanished.
        let dropped: Vec<String> = timeline
            .tracks
            .iter()
            .filter(|track| !tracks.contains(&track.id))
            .map(|track| track.id.clone())
            .collect();
        if !dropped.is_empty() {
            // Warn: dropping a track from the workspace is user-visible data loss. Rate limiting
            // only suppresses repeats.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.workspace.track-dropped",
                format_args!(
                    "[ara] dropping {} track(s) with no clip and no host entry: {}",
                    dropped.len(),
                    dropped.join(",")
                ),
            );
        }
        // Clips and tracks must hold together: a clip pointing at a missing track is an orphan
        // leftover and would be unselectable and undraggable.
        let before_clips = timeline.clips.len();
        timeline
            .clips
            .retain(|clip| tracks.contains(&clip.track_id));
        if timeline.clips.len() != before_clips {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.workspace.orphan-clip",
                format_args!(
                    "[ara] dropped {} workspace clip(s) whose track does not exist",
                    before_clips - timeline.clips.len()
                ),
            );
        }
        timeline.tracks.retain(|track| tracks.contains(&track.id));
        timeline
            .params_by_root_track
            .retain(|id, _| tracks.contains(id));
        if !timeline
            .selected_track_id
            .as_ref()
            .is_some_and(|id| tracks.contains(id))
        {
            timeline.selected_track_id = timeline.tracks.first().map(|track| track.id.clone());
        }
        if !timeline
            .selected_clip_id
            .as_ref()
            .is_some_and(|id| clips.contains(id))
        {
            timeline.selected_clip_id = timeline.clips.first().map(|clip| clip.id.clone());
        }
        if let Some(tempo) = self.clock.tempo() {
            timeline.bpm = tempo;
        }
        Ok(timeline)
    }
}

/// Recovers the host item GUID from a clip id (the `{guid}` of `ara-item-{guid}`). Keyed by
/// **suffix**: render-timeline ids are `ara-item-{guid}`, editor-timeline ids carry the GUI
/// namespace prefix (`hfs-ui-{pid}-{n}-ara-item-{guid}`, see `EditorSession::rewrite_ids`);
/// a prefix-only match silently skips the clip on the editor path.
pub(crate) fn host_item_guid(clip_id: &str) -> Option<&str> {
    const ITEM_TAG: &str = "ara-item-";
    clip_id
        .rfind(ITEM_TAG)
        .map(|index| &clip_id[index + ITEM_TAG.len()..])
}

/// Recovers the ARA region key from a clip id (the `{key}` of `ara-region-{key}`); keyed by
/// suffix like [`host_item_guid`].
pub(crate) fn region_key_of(clip_id: &str) -> Option<u64> {
    const REGION_TAG: &str = "ara-region-";
    clip_id
        .rfind(REGION_TAG)
        .and_then(|index| clip_id[index + REGION_TAG.len()..].parse().ok())
}

/// The **host entity** a presented clip stands for. An enum, not a string: `Item` is a
/// host-stable identity, `Region` is only valid within this session, and two clips with unequal
/// ids can point at one item (linked by `region_items`), so identity must be **resolved**.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(crate) enum HostIdentity {
    /// Host item (GUID): the **most specific** form.
    Item(String),
    /// Only an ARA region key (not yet claimed by an item).
    Region(u64),
}

/// Presented id -> host entity, `None` when unrecognised. Takes `region_items` as a parameter
/// instead of locking: callers may already hold that lock (re-locking self-deadlocks).
fn present_identity(
    clip_id: &str,
    region_items: &std::collections::HashMap<u64, String>,
) -> Option<HostIdentity> {
    if let Some(guid) = host_item_guid(clip_id) {
        return Some(HostIdentity::Item(guid.to_owned()));
    }
    let key = region_key_of(clip_id)?;
    // A known region -> item edge is another name for the same thing and must be merged.
    match region_items.get(&key) {
        Some(guid) => Some(HostIdentity::Item(guid.clone())),
        None => Some(HostIdentity::Region(key)),
    }
}

/// The clip's **active take**; falls back to **all** takes when the active identity cannot be
/// resolved (`normalize_takes()` materialises the flat fields from the active take, so it must
/// receive the facts, and other takes' geometry must not be polluted).
fn active_takes_of(
    clip: &mut hifishifter_kernel::state::Clip,
) -> impl Iterator<Item = &mut hifishifter_kernel::state::ClipTake> {
    let wanted = clip
        .active_take_id
        .clone()
        .filter(|id| clip.takes.iter().any(|take| &take.id == id));
    let all = wanted.is_none();
    clip.takes
        .iter_mut()
        .filter(move |take| all || wanted.as_ref().is_some_and(|id| &take.id == id))
}

/// **Total media duration** (seconds) for the reversed mirror restore. Prefers the ARA source
/// duration (`AudioSource.durationSeconds`, present at mapping time) over the clip's own
/// fields, which are only written once PCM is authorized.
fn reversed_media_duration(
    ara_source_duration: Option<f64>,
    clip: &hifishifter_kernel::state::Clip,
) -> Option<f64> {
    ara_source_duration
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .or_else(|| hifishifter_kernel::state::clip_source_media_duration_sec(clip))
}

/// Two indexes of total media duration from the ARA mapping product: `(by item GUID, by audio
/// source persistent id)`. Both are needed: the item GUID only appears on clip ids after the
/// region is claimed, while the source id exists from mapping time (right after a host split
/// neither new region has an item GUID).
fn media_duration_indexes(
    mapped: &TimelineState,
) -> (
    std::collections::HashMap<String, f64>,
    std::collections::HashMap<String, f64>,
) {
    let mut by_item = std::collections::HashMap::new();
    let mut by_source = std::collections::HashMap::new();
    for clip in &mapped.clips {
        let Some(duration) = clip.active_take().duration_sec else {
            continue;
        };
        if !(duration.is_finite() && duration > 0.0) {
            continue;
        }
        if let Some(guid) = host_item_guid(&clip.id) {
            by_item.insert(guid.to_owned(), duration);
        }
        if let Some(source) = clip.active_take().source_path.as_deref() {
            if !source.is_empty() {
                by_source.entry(source.to_owned()).or_insert(duration);
            }
        }
    }
    (by_item, by_source)
}

/// Host fact snapshot of one item (input of source-window solving and direction projection),
/// frozen per item to avoid N cross-FFI queries per projection.
struct HostItemFacts {
    reversed: bool,
    loop_source: bool,
    /// Active take readings; `None` without an active take (the window cannot be solved).
    host: Option<HostTakeFacts>,
}

/// Host readings needed to solve the source window on the active take.
#[derive(Clone, Copy)]
struct HostTakeFacts {
    /// `D_STARTOFFS` (a **mirrored** quantity when reversed, see the `take_geometry` module docs).
    start_offset_sec: f64,
    /// `D_LENGTH` (item length, seconds).
    item_length_sec: f64,
    /// `D_PLAYRATE`, **sign preserved** (a negative sign is one source of reversal).
    play_rate_signed: f64,
    /// SECTION bounds from `PCM_Source_GetSectionInfo`.
    section: Option<hifishifter_kernel::take_geometry::SourceSection>,
}

impl HostTakeFacts {
    fn to_geometry(
        self,
        media_duration_sec: Option<f64>,
        reversed: bool,
        loop_enabled: bool,
    ) -> hifishifter_kernel::take_geometry::TakeGeometry {
        hifishifter_kernel::take_geometry::TakeGeometry {
            start_offset_sec: self.start_offset_sec,
            item_length_sec: self.item_length_sec,
            play_rate_signed: self.play_rate_signed,
            media_duration_sec,
            section: self.section,
            // Direction comes from the host inventory (`UiTake.reversed`, already `false` when
            // unreadable); pass `Some` so the kernel branch matches the host.
            reversed: Some(reversed),
            loop_enabled,
        }
    }
}

#[cfg(test)]
mod tests;
/// Projects MIDI items of a non-ARA workspace onto the editor timeline. Kept apart from
/// `present_host_inventory` (region-based identity) so audio visibility rules do not change.
pub(crate) fn present_host_midi(
    timeline: &mut hifishifter_kernel::state::TimelineState,
    workspace: &crate::host::midi_workspace::HostMidiWorkspace,
    namespace: &str,
) {
    let prefix = |id: &str| format!("{namespace}{id}");
    for host_track in workspace.tracks() {
        let targets: Vec<_> = workspace
            .targets()
            .filter(|target| target.track_guid == host_track.guid)
            .collect();
        if targets.is_empty() {
            continue;
        }
        let track_id = prefix(&format!("host-track-{}", host_track.guid));
        if !timeline.tracks.iter().any(|track| track.id == track_id) {
            if let Ok(mut track) =
                serde_json::from_value::<hifishifter_kernel::state::Track>(serde_json::json!({
                    "id": track_id,
                    "name": host_track.name,
                    "order": host_track.order,
                    "compose_enabled": false,
                }))
            {
                track.parent_id = host_track
                    .parent_guid
                    .as_ref()
                    .map(|guid| prefix(&format!("host-track-{guid}")));
                timeline.tracks.push(track);
            }
        }
        for target in targets {
            let clip_id = prefix(&target.clip_id);
            if !timeline.clips.iter().any(|clip| clip.id == clip_id) {
                let Some(mut clip) =
                    materialise_presented_clip(&target.item, &clip_id, &track_id, &prefix)
                else {
                    continue;
                };
                clip.track_id = track_id.clone();
                clip.name = if !target.item_name.trim().is_empty() {
                    target.item_name.clone()
                } else {
                    target.take_name.clone()
                };
                if let Some(data) = target.data() {
                    clip.set_midi_take(data.clone());
                }
                timeline.clips.push(clip);
            }
            let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) else {
                continue;
            };
            clip.track_id = track_id.clone();
            clip.start_sec = target.start_sec;
            clip.length_sec = target.length_sec;
            clip.set_playback_rate(target.playback_rate as f32);
            clip.set_reversed(target.reversed);
            clip.set_loop_enabled(target.item.geometry.loop_source);
            clip.muted = target.item.geometry.muted;
            clip.set_source_path(None);
            if !target.item_name.trim().is_empty() {
                clip.name = target.item_name.clone();
            } else if !target.take_name.trim().is_empty() {
                clip.name = target.take_name.clone();
            }
            if let Some(data) = target.data() {
                clip.set_midi_take(data.clone());
            }
            timeline.project_sec = timeline
                .project_sec
                .max(target.start_sec + target.length_sec);
        }
    }
}
