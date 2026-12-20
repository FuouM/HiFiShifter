//! Host execution layer of the original GUI media clipboard: stores real item state and
//! **project-time** curve slices, never host pointers.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/clipboard.md
use super::{HostClipTarget, HostTrackTarget, NativeHost, RewrittenItem};
use crate::editor::session::EditorSession;
use crate::host::geometry::{host_value_compatible, HostClipGeometry};
use crate::render::document::DocumentSession;
use crate::render::extension::{ExtensionOwner, RenderDirtyReason};
use hifishifter_kernel::editor::param_authority::PlacedRun;
use hifishifter_kernel::state::{Clip, TimelineState};
use hifishifter_plugin_core::sync::{self, MutexExt, DOCUMENT_TRANSACTION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

const FORMAT: &str = "hifishifter-host-items-2";
const MAX_CLIPS: usize = 512;
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct ClipboardTrack {
    name: String,
}
/// Curve slices in **project time** copied along with the clips (curves exist only as
/// `(root, param, project seconds)`; paste is one linear remap, the same formula as
/// `GeometryOp::Copy`).
#[derive(Serialize, Deserialize, Default)]
struct ClipCurveSeed {
    /// The clip's project window at copy time.
    start_sec: f64,
    length_sec: f64,
    /// Authority key (`pitch_edit` / `extra:dyn` ...) -> the run slice inside that window.
    runs: std::collections::BTreeMap<String, Vec<PlacedRun>>,
}

impl ClipCurveSeed {
    fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }
    /// Shape self-check: a deserialised clipboard comes from another process, no field is trusted.
    fn is_well_formed(&self) -> bool {
        self.start_sec.is_finite()
            && self.length_sec.is_finite()
            && self.length_sec > 0.0
            && self.runs.len() <= 64
            && self.runs.values().flatten().all(|run| {
                !run.values.is_empty()
                    && run.values.len() <= 1 << 20
                    && run.placement.start_sec.is_finite()
                    && run.placement.seconds_per_frame.is_finite()
                    && run.placement.seconds_per_frame > 0.0
            })
    }
}

#[derive(Serialize, Deserialize)]
struct ClipboardItem {
    track: usize,
    chunk: String,
    before: Clip,
    seed: Option<ClipCurveSeed>,
}
#[derive(Serialize, Deserialize)]
struct ClipboardItems {
    format: String,
    version: u32,
    kind: String,
    origin_sec: f64,
    tracks: Vec<ClipboardTrack>,
    items: Vec<ClipboardItem>,
}

struct PasteItem {
    slot: usize,
    state: RewrittenItem,
    before: Clip,
    start_sec: f64,
    seed: Option<ClipCurveSeed>,
}
pub(crate) struct PastePlan {
    host: Arc<NativeHost>,
    tracks: Vec<(String, Option<HostTrackTarget>)>,
    items: Vec<PasteItem>,
}
pub(crate) struct DeletePlan {
    targets: Vec<(HostClipTarget, String)>,
}
pub(crate) struct MediaReceipt {
    created: Vec<(String, HostClipGeometry)>,
    deleted: Vec<(String, String)>,
}

/// The normal GUI already has loaded state; never materialise media or wait for DSP on the native
/// main thread.
fn selected_clips(
    editor: &EditorSession,
    input: &Value,
    single: bool,
) -> Result<Vec<Clip>, String> {
    let ids = if single {
        vec![input["clipId"].as_str().ok_or("clipId missing")?.to_owned()]
    } else {
        input["clipIds"]
            .as_array()
            .ok_or("clipIds missing")?
            .iter()
            .map(|id| id.as_str().map(str::to_owned).ok_or("invalid clipId"))
            .collect::<Result<Vec<_>, _>>()?
    };
    if ids.is_empty() || ids.len() > MAX_CLIPS {
        return Err("clip operation batch must contain 1..512 items".into());
    }
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let mut seen = BTreeSet::new();
    ids.into_iter()
        .map(|id| {
            if !seen.insert(id.clone()) {
                return Err("duplicate selected clip".into());
            }
            if !id.starts_with(&editor.namespace) {
                return Err("clip belongs to another editor".into());
            }
            timeline
                .clips
                .iter()
                .find(|clip| clip.id == id)
                .cloned()
                .ok_or("unknown GUI clip".into())
        })
        .collect()
}

/// The source window and effective rate are prechecked too, so a host-replaced clip whose GUI has
/// not flowed back does not copy wrong curves.
fn target_for(
    owner: &Arc<ExtensionOwner>,
    editor: &EditorSession,
    clip: &Clip,
    allowed: &impl Fn() -> bool,
) -> Result<HostClipTarget, String> {
    let native = clip
        .id
        .strip_prefix(&editor.namespace)
        .ok_or("foreign editor clip")?;
    let target = owner.host_edit_target(native)?.current(allowed)?;
    let g = &target.geometry;
    if clip.reversed() || !g.markers.is_empty() {
        return Err("reverse/nonlinear clip clipboard editing is unsupported".into());
    }
    for (actual, expected) in [
        (g.start_sec, clip.start_sec),
        (g.duration_sec, clip.length_sec),
        (g.source_start_sec, clip.source_start_sec()),
        (g.playback_rate, clip.playback_rate() as f64),
    ] {
        if !host_value_compatible(actual, expected) {
            return Err("host clip changed before media operation; refresh required".into());
        }
    }
    Ok(target)
}

/// Must be called after the actor write barrier; cut writes the system clipboard first and a
/// failure never deletes the original item.
fn capture(
    owner: &Arc<ExtensionOwner>,
    editor: &EditorSession,
    input: &Value,
    allowed: &impl Fn() -> bool,
) -> Result<ClipboardItems, String> {
    let document = owner.editor_document()?;
    let mut clips = selected_clips(editor, input, false)?;
    let mut tracks = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks
        .clone();
    tracks.sort_by_key(|track| track.order);
    tracks.retain(|track| clips.iter().any(|clip| clip.track_id == track.id));
    let origin_sec = clips
        .iter()
        .map(|clip| clip.start_sec)
        .fold(f64::INFINITY, f64::min);
    clips.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec).then(a.id.cmp(&b.id)));
    let mut items = Vec::new();
    let mut bytes = 0_usize;
    let mut first: Option<HostClipTarget> = None;
    for clip in clips {
        let target = target_for(owner, editor, &clip, allowed)?;
        if first
            .as_ref()
            .is_some_and(|first| !first.same_project(&target))
        {
            return Err("clipboard selection spans multiple projects".into());
        }
        if first.is_none() {
            first = Some(target.clone());
        }
        let chunk = target.capture_item_state(allowed)?;
        bytes = bytes
            .checked_add(chunk.len())
            .ok_or("clipboard byte overflow")?;
        if bytes > MAX_BYTES {
            return Err("clip clipboard item state budget exceeded".into());
        }
        let track = tracks
            .iter()
            .position(|track| track.id == clip.track_id)
            .ok_or("clipboard source track missing")?;
        let seed = capture_curve_seed(&document, &clip);
        items.push(ClipboardItem {
            track,
            chunk,
            before: clip,
            seed,
        });
    }
    if !allowed() {
        return Err("clipboard editor lease changed".into());
    }
    let object = ClipboardItems {
        format: FORMAT.into(),
        version: 1,
        kind: "clips".into(),
        origin_sec,
        tracks: tracks
            .into_iter()
            .map(|track| ClipboardTrack { name: track.name })
            .collect(),
        items,
    };
    Ok(object)
}
/// Takes all curve slices inside a project window (copy side), by **root track** (the authority is
/// root-scoped; a child track's curves live on its root).
fn capture_curve_seed(document: &DocumentSession, clip: &Clip) -> Option<ClipCurveSeed> {
    let _transaction = document
        .transaction
        .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
    // Lock order: `transaction -> edits -> timeline`. Clone `timeline` first (guard released at
    // once), then take `edits`: no nesting.
    let timeline = document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone()?;
    let edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
    let root = root_track_of(&timeline, &clip.track_id);
    let authority = edits.authority.root(&root)?;
    let start = clip.start_sec;
    let length = clip.length_sec;
    if !(start.is_finite() && length.is_finite() && length > 0.0) {
        return None;
    }
    let mut runs = std::collections::BTreeMap::new();
    for param in authority.runs.keys() {
        let slices = edits
            .authority
            .runs_in_window(&root, param, start, start + length);
        if !slices.is_empty() {
            runs.insert(param.clone(), slices);
        }
    }
    if runs.is_empty() {
        return None;
    }
    Some(ClipCurveSeed {
        start_sec: start,
        length_sec: length,
        runs,
    })
}

/// Walks the parent chain to the root track (the authority's scope).
fn root_track_of(timeline: &TimelineState, track: &str) -> String {
    let mut current = track.to_owned();
    // Bounded: a corrupt parent chain (a cycle) must not hang the copy.
    for _ in 0..64 {
        let Some(node) = timeline.tracks.iter().find(|node| node.id == current) else {
            break;
        };
        match node.parent_id.clone() {
            Some(parent) => current = parent,
            None => break,
        }
    }
    current
}

/// System copy and Ctrl-drag share the host capture, but Ctrl-drag must not overwrite the user's
/// existing parameter/clip clipboard.
pub(crate) fn copy(
    owner: &Arc<ExtensionOwner>,
    editor: &EditorSession,
    input: &Value,
    allowed: &impl Fn() -> bool,
) -> Result<Value, String> {
    let object = capture(owner, editor, input, allowed)?;
    let bytes = serde_json::to_vec(&object).map_err(|error| error.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("clip clipboard state and curve budget exceeded".into());
    }
    hifishifter_clipboard::write_bytes(
        &bytes,
        &format!("HiFiShifter: {} clips copied.", object.items.len()),
    )?;
    Ok(json!({"ok":true,"kind":"clips"}))
}

/// Accepts only this native clipboard format; other standalone-app/REAPER formats are not passed
/// off as an implemented host paste.
fn decode(bytes: &[u8]) -> Result<ClipboardItems, String> {
    if bytes.len() > MAX_BYTES {
        return Err("clip clipboard budget exceeded".into());
    }
    let mut data: ClipboardItems = serde_json::from_slice(bytes)
        .map_err(|_| "clipboard does not contain native HiFiShifter clips")?;
    if data.format != FORMAT
        || data.version != 1
        || data.kind != "clips"
        || data.items.is_empty()
        || data.items.len() > MAX_CLIPS
        || data.tracks.is_empty()
        || data.tracks.len() > MAX_CLIPS
        || !data.origin_sec.is_finite()
        || data.origin_sec < 0.0
    {
        return Err("invalid native clip clipboard".into());
    }
    for track in &data.tracks {
        if track.name.len() > 4096 || track.name.contains('\0') {
            return Err("invalid clipboard track name".into());
        }
    }
    for item in &mut data.items {
        // Clip media projection fields are omitted in storage; the authority of source window/rate
        // is the takes, so never check the host against the default 0/1.
        item.before.normalize_takes();
        if item.track >= data.tracks.len()
            || !item.before.start_sec.is_finite()
            || item.before.start_sec < data.origin_sec
            || !item.before.length_sec.is_finite()
            || item.before.length_sec <= 0.0
            || !item.before.source_start_sec().is_finite()
            || item.before.source_start_sec() < 0.0
            || !item.before.playback_rate().is_finite()
            || item.before.playback_rate() <= 0.0
            || item.before.reversed()
        {
            return Err("invalid clipboard clip geometry".into());
        }
        // Only a shape self-check: the clipboard may come from another process or machine; content
        // needs no "claiming", but the shape must be trustworthy or a paste could pour a NaN window
        // or an astronomically large sample count into the authority.
        if item
            .seed
            .as_ref()
            .is_some_and(|seed| !seed.is_well_formed())
        {
            return Err("invalid clipboard curve seed".into());
        }
    }
    if data
        .items
        .iter()
        .map(|item| item.track)
        .collect::<BTreeSet<_>>()
        .len()
        != data.tracks.len()
    {
        return Err("clipboard contains unused track slots".into());
    }
    Ok(data)
}

/// One structured clipboard protocol serves both parameter and clip routing; clip types must not be
/// filtered to null.
pub(crate) fn clipboard_kind(payload: &Value) -> Option<&'static str> {
    match payload["kind"].as_str() {
        Some("param") => Some("param"),
        Some("clips") if payload["format"] == FORMAT && payload["version"] == 1 => Some("clips"),
        _ => None,
    }
}

/// Ctrl-drag copy captures the current host item directly, the target comes from an explicit GUI
/// mapping, with no system clipboard or global paste action.
pub(crate) fn plan_duplicate(
    owner: &Arc<ExtensionOwner>,
    editor: &EditorSession,
    input: &Value,
    allowed: &impl Fn() -> bool,
) -> Result<PastePlan, String> {
    let input = input.get("payload").unwrap_or(input);
    let delta = input["deltaSec"]
        .as_f64()
        .filter(|delta| delta.is_finite())
        .ok_or("finite duplicate delta required")?;
    let mut data = capture(
        owner,
        editor,
        &json!({"clipIds":input["sourceClipIds"]}),
        allowed,
    )?;
    let host = owner
        .project_history_host()
        .filter(|host| host.can_clipboard_items())
        .ok_or("host duplicate capability unavailable")?;
    let mode = input["trackMode"]["kind"].as_str().unwrap_or("same_track");
    if !["same_track", "explicit_mapping", "new_tracks"].contains(&mode) {
        return Err("unsupported host duplicate track mode".into());
    }
    let mut slots = Vec::<String>::new();
    let mut tracks = Vec::new();
    let mut items = Vec::new();
    let mut generated = BTreeSet::new();
    if mode == "new_tracks" {
        let span = input["trackMode"]["span"]
            .as_u64()
            .filter(|span| (1..=512).contains(span))
            .ok_or("invalid duplicate new-track span")? as usize;
        if !host.can_create_audio_track() {
            return Err("host new-track duplicate unavailable".into());
        }
        tracks = (0..span)
            .map(|index| (format!("Copied audio {}", index + 1), None))
            .collect();
    }
    for item in &mut data.items {
        let destination = if mode == "same_track" || mode == "new_tracks" {
            item.before.track_id.as_str()
        } else {
            input["trackMode"]["mapping"][&item.before.track_id]
                .as_str()
                .ok_or("duplicate destination mapping missing")?
        };
        let slot = if mode == "new_tracks" {
            input["trackMode"]["mapping"][&item.before.track_id]
                .as_u64()
                .filter(|slot| (*slot as usize) < tracks.len())
                .ok_or("new-track duplicate mapping missing")? as usize
        } else if let Some(slot) = slots.iter().position(|id| id == destination) {
            slot
        } else {
            let native = editor.host_track_id(destination)?;
            let target = owner.audio_import_target(Some(&native), allowed)?;
            let slot = slots.len();
            slots.push(destination.to_owned());
            tracks.push((data.tracks[item.track].name.clone(), Some(target)));
            slot
        };
        let start_sec = (item.before.start_sec + delta).max(0.);
        let state = host.prepare_copied_item(&item.chunk, start_sec, allowed)?;
        if state
            .generated_guids
            .iter()
            .any(|guid| !generated.insert(guid.clone()))
        {
            return Err("duplicate identity across drag copy batch".into());
        }
        let seed = if input["copyLinkedParams"] == false {
            None
        } else {
            item.seed.take()
        };
        items.push(PasteItem {
            slot,
            state,
            before: item.before.clone(),
            start_sec,
            seed,
        });
    }
    Ok(PastePlan {
        host,
        tracks,
        items,
    })
}

/// Availability query: creates/deletes no item, failure is explicitly empty, never mistakes the
/// parameter clipboard for a clip clipboard. Unreadable is not an error (it answers "should the
/// paste button light up"): it uses the read-only, retry-free, lock-free
/// [`hifishifter_clipboard::peek_bytes`] and any failure falls back to `available:false`. The old
/// `read_bytes()?` (exclusive open, 12 retries, ~800 ms worst case, process lock) made the
/// frontend's polling itself the contention source (16,738 `clipboard_open_failed` in one project).
pub(crate) fn available() -> Result<Value, String> {
    let data = hifishifter_clipboard::peek_bytes().and_then(|bytes| decode(&bytes).ok());
    Ok(
        json!({"ok":true,"available":data.is_some(),"kind":data.as_ref().map(|_|"clips"),
        "clipCount":data.as_ref().map(|data|data.items.len()).unwrap_or(0)}),
    )
}

/// All data, targets and GUIDs are prechecked before the native Undo block starts; the default
/// paste keeps relative track relations.
pub(crate) fn plan_paste(
    owner: &Arc<ExtensionOwner>,
    editor: &EditorSession,
    input: &Value,
    allowed: &impl Fn() -> bool,
) -> Result<PastePlan, String> {
    let bytes = hifishifter_clipboard::read_bytes()?.ok_or("no clip clipboard")?;
    let data = decode(&bytes)?;
    let mode = input["mode"].as_str().unwrap_or("selected");
    if !["selected", "new_tracks"].contains(&mode) {
        return Err("unknown native paste mode".into());
    }
    let host = owner
        .project_history_host()
        .filter(|host| host.can_clipboard_items())
        .ok_or("host clipboard capability unavailable")?;
    let (mut current, selected) = {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        (timeline.tracks.clone(), timeline.selected_track_id.clone())
    };
    current.sort_by_key(|track| track.order);
    let base = if mode == "selected" {
        let id = selected.ok_or("select a target track before pasting")?;
        current
            .iter()
            .position(|track| track.id == id)
            .ok_or("selected target track missing")?
    } else {
        current.len()
    };
    let mut tracks = Vec::new();
    for (slot, source) in data.tracks.into_iter().enumerate() {
        let target = if let Some(track) = current.get(base + slot) {
            let id = editor.host_track_id(&track.id)?;
            Some(owner.audio_import_target(Some(&id), allowed)?)
        } else {
            if !host.can_create_audio_track() {
                return Err("paste requires more host tracks; new-track API unavailable".into());
            }
            None
        };
        tracks.push((source.name, target));
    }
    owner.refresh_host_transport();
    let anchor = owner
        .clock
        .get()
        .map(|clock| clock.read().0)
        .ok_or("host playhead unavailable")?;
    let mut items = Vec::new();
    let mut generated = BTreeSet::new();
    for item in data.items {
        let start_sec = anchor + item.before.start_sec - data.origin_sec;
        let state = host.prepare_copied_item(&item.chunk, start_sec, allowed)?;
        if state
            .generated_guids
            .iter()
            .any(|guid| !generated.insert(guid.clone()))
        {
            return Err("duplicate generated identity across paste batch".into());
        }
        items.push(PasteItem {
            slot: item.track,
            state,
            before: item.before,
            start_sec,
            seed: item.seed,
        });
    }
    Ok(PastePlan {
        host,
        tracks,
        items,
    })
}

/// The real new GUIDs are registered as seeds before the state loader re-enters; the write-back
/// does not resend creation, and a partial failure keeps the host Undo.
pub(crate) fn execute_paste(
    owner: &Arc<ExtensionOwner>,
    plan: PastePlan,
    allowed: &impl Fn() -> bool,
) -> Result<MediaReceipt, String> {
    let document = owner.editor_document()?;
    let mut tracks = Vec::new();
    let mut new_tracks = Vec::new();
    for (name, target) in plan.tracks {
        let target = if let Some(target) = target {
            target
        } else {
            let track = plan.host.create_audio_track(&name, None, allowed)?;
            let target = track.target.clone();
            new_tracks.push(track);
            target
        };
        tracks.push(target);
    }
    let mut created = Vec::new();
    for item in plan.items {
        let target = &tracks[item.slot];
        owner.refresh_host_transport();
        let root = {
            let tracks = document.ui_tracks_snapshot();
            tracks
                .get(target.inventory_guid())
                .map(|track| track.id.clone())
        }
        .ok_or("new paste track has not entered host inventory")?;
        // Curves follow the clip: a linear remap from the copy-time window to the paste position
        // (`place_runs_from_window`); no geometry solving here.
        if let Some(seed) = item.seed.as_ref().filter(|seed| !seed.is_empty()) {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            edits.authority.place_runs_from_window(
                &root,
                (seed.start_sec, seed.start_sec + seed.length_sec),
                (item.start_sec, item.start_sec + item.before.length_sec),
                &seed.runs,
            );
            edits.revision = edits
                .revision
                .checked_add(1)
                .ok_or("edit revision exhausted")?;
        }
        let outcome = target.create_copied_item(&item.state, allowed);
        let actual = match outcome {
            Ok(actual) => actual,
            Err(error) => {
                // No curve rollback: a curve without a clip is a legal state; host Undo removes the
                // clip (see the design notes).
                return Err(format!(
                    "paste stopped after {} item(s): {error}; use host Undo to cancel",
                    created.len()
                ));
            }
        };
        if [
            (actual.start_sec, item.start_sec),
            (actual.duration_sec, item.before.length_sec),
            (actual.source_start_sec, item.before.source_start_sec()),
            (actual.playback_rate, item.before.playback_rate() as f64),
        ]
        .iter()
        .any(|(actual, expected)| !host_value_compatible(*actual, *expected))
        {
            return Err(
                "pasted item geometry differs from copied data; host Undo remains available".into(),
            );
        }
        created.push((target.inventory_guid().to_owned(), actual));
    }
    // Native setters may not advance the change count inside an Undo block: re-collect the
    // inventory and clear the geometry cache and presentation generation.
    ExtensionOwner::note_host_write_completed(&document);
    owner.refresh_host_transport();
    for track in &mut new_tracks {
        track.commit();
    }
    document.notify_render_input_changed(RenderDirtyReason::UserEdit);
    Ok(MediaReceipt {
        created,
        deleted: Vec::new(),
    })
}

/// Deletes after prechecking the whole batch; a stale GUI leftover, duplicate item or cross-project
/// selection starts no write at all.
pub(crate) fn plan_delete(
    owner: &Arc<ExtensionOwner>,
    editor: &EditorSession,
    input: &Value,
    single: bool,
    allowed: &impl Fn() -> bool,
) -> Result<DeletePlan, String> {
    let mut targets = Vec::<(HostClipTarget, String)>::new();
    for clip in selected_clips(editor, input, single)? {
        let target = target_for(owner, editor, &clip, allowed)?;
        if targets
            .iter()
            .any(|(other, _)| other.geometry.item_id == target.geometry.item_id)
            || targets
                .first()
                .is_some_and(|(first, _)| !first.same_project(&target))
        {
            return Err("duplicate item or cross-project delete batch".into());
        }
        targets.push((target, clip.id));
    }
    Ok(DeletePlan { targets })
}

/// Returns the set of really deleted GUIDs; the receipt waits until neither model nor GUI has them.
pub(crate) fn execute_delete(
    owner: &Arc<ExtensionOwner>,
    plan: DeletePlan,
    allowed: &impl Fn() -> bool,
) -> Result<MediaReceipt, String> {
    let mut deleted = Vec::new();
    for (target, id) in plan.targets {
        if let Err(error) = target.delete_item(allowed) {
            return Err(format!(
                "delete stopped after {} item(s): {error}; host Undo remains available",
                deleted.len()
            ));
        }
        deleted.push((target.geometry.item_id.clone(), id));
    }
    let document = owner.editor_document()?;
    ExtensionOwner::note_host_write_completed(&document);
    owner.refresh_host_transport();
    Ok(MediaReceipt {
        created: Vec::new(),
        deleted,
    })
}

impl MediaReceipt {
    /// Media create/delete is receipted by real inventory GUID, geometry and target track; audio
    /// readiness is marked separately and never blocks display.
    pub(crate) fn matches(
        &self,
        document: &DocumentSession,
        namespace: &str,
        payload: &mut Value,
    ) -> bool {
        let Some(clips) = payload["clips"].as_array() else {
            return false;
        };
        for (item, old_id) in &self.deleted {
            if document.gui_clip_for_host_item(item).is_some() {
                return false;
            }
            if clips.iter().any(|clip| {
                clip["id"] == *old_id || clip["id"] == format!("{namespace}ara-item-{item}")
            }) {
                return false;
            }
        }
        let mut created_ids = Vec::new();
        let mut audio_pending = false;
        for (track_guid, g) in &self.created {
            let Some(native) = document.gui_clip_for_host_item(&g.item_id) else {
                return false;
            };
            let id = format!("{namespace}{native}");
            let Some(clip) = clips.iter().find(|clip| clip["id"] == id) else {
                return false;
            };
            // A successful host media write, not a successful synthesis; without authorized PCM,
            // reading the source file privately is still forbidden.
            audio_pending |= clip["muted"] != true
                && (document.clip_for_host_item(&g.item_id).is_none()
                    || clip["source_path"].as_str().is_none_or(str::is_empty));
            if [
                ("start_sec", g.start_sec),
                ("length_sec", g.duration_sec),
                ("source_start_sec", g.source_start_sec),
                ("playback_rate", g.playback_rate),
            ]
            .iter()
            .any(|(key, expected)| {
                clip[*key]
                    .as_f64()
                    .is_none_or(|actual| !host_value_compatible(actual, *expected))
            }) {
                return false;
            }
            let track = document
                .ui_tracks
                .lock_or_recover_ranked(sync::LockRank::UiTracks)
                .get(track_guid)
                .map(|track| track.id.clone());
            if track.is_none_or(|track| clip["track_id"] != format!("{namespace}{track}")) {
                return false;
            }
            created_ids.push(id);
        }
        payload["created_clip_ids"] = json!(created_ids);
        payload["host_audio_pending"] = json!(audio_pending);
        true
    }
}

#[cfg(test)]
mod tests;
