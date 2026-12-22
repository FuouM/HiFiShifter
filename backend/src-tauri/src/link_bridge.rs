//! Receiving side of the host link: open a workspace and write edits back.
//!
//! Design notes: docs/backend/src-tauri/link_bridge.md

use crate::state::AppState;
use hifishifter_host_link::{
    LinkManifest, SourceKind, Workspace, WorkspaceLock, EDIT_FORMAT, FORMAT_VERSION,
};
use hifishifter_kernel::editor::host_pcm::{
    materialize_with_byte_limit, PcmView, ReversePolicy, MAX_HOST_PCM_BYTES,
};
use hifishifter_kernel::editor::host_timeline::Admission;
use hifishifter_kernel::editor::host_timeline::{
    sanitize_host_timeline, Rejection, SanitizeReport,
};
use hifishifter_kernel::state::TimelineState;
use hifishifter_kernel::sync::MutexExt;
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use tauri::Manager;

/// Session state of the host link.
pub(crate) struct LinkBridge {
    inner: Mutex<Option<LinkSession>>,
}

impl Default for LinkBridge {
    fn default() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }
}

impl LinkBridge {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<LinkSession>> {
        self.inner.lock_or_recover()
    }
}

/// One opened workspace.
struct LinkSession {
    workspace: Workspace,
    identity: String,
    /// Manifest reading at open time: revisions and capabilities come from here.
    manifest: LinkManifest,
    /// Host geometry baseline captured at open; sent back unchanged for the producer's drift check.
    host_geometry: serde_json::Value,
    /// Local project reading at open time (to tell whether the project changed after submit).
    project_baseline: serde_json::Value,
    /// Per-item degradation report of this import (what was skipped and why).
    report: SanitizeReport,
    /// Open mark of the workspace: holding it claims "this window is editing this directory".
    /// Released on `Drop` (only the mark it wrote itself, see `WorkspaceLock`).
    _mark: Option<WorkspaceLock>,
}

// ─── open ─────────────────────────────────────────────────────────────────────

/// Lists the workspaces that can be opened (one directory scan; see the design notes).
pub(crate) fn list(directory: Option<String>) -> Result<serde_json::Value, String> {
    let root = match directory {
        Some(directory) => std::path::PathBuf::from(directory),
        None => hifishifter_host_link::workspace::default_root()
            .ok_or_else(|| "no data directory to look for link workspaces in".to_string())?,
    };
    let mut items = Vec::new();
    for workspace in hifishifter_host_link::workspace::workspaces_under(&root) {
        // One unreadable directory must not fail the whole list.
        match workspace.read_manifest() {
            Ok(manifest) => {
                let (complete, partial, external) = manifest.audio_summary();
                items.push(serde_json::json!({
                    "directory": workspace.root().display().to_string(),
                    "identity": manifest.link_id,
                    "hostLabel": manifest.host_label,
                    "sourceKind": manifest.source_kind.tag(),
                    "createdAt": manifest.created_unix_ms,
                    "clips": manifest.clip_count(),
                    "tracks": manifest.track_count(),
                    "audio": { "complete": complete, "partial": partial, "extern": external },
                    "losses": manifest.losses.len(),
                    "acceptsCommit": manifest.grants(hifishifter_host_link::Capability::Commit),
                }));
            }
            Err(error) => items.push(serde_json::json!({
                "directory": workspace.root().display().to_string(),
                "unreadable": error,
            })),
        }
    }
    Ok(serde_json::json!({ "root": root.display().to_string(), "items": items }))
}

pub(crate) fn open(
    app: &tauri::AppHandle,
    directory: String,
    force: bool,
) -> Result<serde_json::Value, String> {
    let state = app.state::<AppState>();
    guard_replace(&state, force)?;
    // Invalidate the in-flight fake-stereo fold scan: clip/take ids are reused between
    // sessions and a stale result would rewrite the host-owned `take.channel_mode`.
    crate::commands::channel_scan::bump_generation();
    let version = state.timeline_version.load(Ordering::Acquire);

    let workspace = Workspace::at(directory);
    let manifest = workspace.read_manifest()?;
    let mark = match workspace.acquire_open_mark(Some("HiFiShifter"), 12 * 60 * 60 * 1000) {
        Ok(mark) => Some(mark),
        // Another window holds it: two windows writing `edits.hfsedit` would overwrite each other.
        Err(error) => return Err(format!("this workspace is already open: {error}")),
    };

    // The admission policy is decided by the source; `prepare_import` picks it by `source_kind`.
    let prepared = prepare_import(&manifest, &workspace, MAX_HOST_PCM_BYTES as u64)?;
    if !prepared.report.is_clean() {
        // The fact a bug report needs most: what was skipped and why.
        log::warn!("[host-link] import degraded: {}", prepared.report.summary());
    }
    let mut timeline = prepared.timeline;
    timeline.playhead_sec = 0.0;
    timeline.selected_track_id = timeline.tracks.first().map(|track| track.id.clone());
    timeline.selected_clip_id = timeline.clips.first().map(|clip| clip.id.clone());
    // Do not recompute: the producer's baseline is sent back unchanged (see
    // `LinkManifest::host_geometry`), otherwise float normalisation causes false drift.
    let host_geometry = manifest.host_geometry.clone();

    let bridge = app.state::<LinkBridge>();
    let mut inner = bridge.lock();
    let project_baseline;
    {
        let mut current = state.timeline.lock_or_recover();
        let mut project = state.project.lock_or_recover();
        if state.timeline_version.load(Ordering::Acquire) != version || (project.dirty && !force) {
            return Err(
                "the local project changed while the workspace was being read; retry".into(),
            );
        }
        state.audio_engine.stop();
        for clip in &current.clips {
            hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches(&clip.id);
        }
        hifishifter_kernel::pitch_analysis::clip_jobs::clear_pitch_analysis_state();
        *current = timeline;
        let recent = std::mem::take(&mut project.recent);
        *project = crate::state::ProjectState::default();
        project.recent = recent;
        project.name = format!(
            "{} / {}",
            prefix_for(manifest.source_kind),
            manifest.host_label
        );
        project_baseline = project_projection(&project);
        state.audio_engine.update_timeline(current.clone());
        state.bump_timeline_version();
    }
    state.clear_history();
    state.reset_notebook_assets();
    hifishifter_kernel::render_cache::set_current_project_id(0);

    let identity = manifest.link_id.clone();
    let revisions = manifest.revisions;
    let session = LinkSession {
        workspace,
        identity,
        manifest,
        host_geometry,
        project_baseline,
        report: prepared.report,
        _mark: mark,
    };
    let session_payload_open = session_payload(&session);
    inner.replace(session);
    let roots: Vec<_> = state
        .timeline
        .lock_or_recover()
        .tracks
        .iter()
        .filter(|track| track.parent_id.is_none())
        .map(|track| track.id.clone())
        .collect();
    for root in roots {
        hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
    }
    let mut payload = {
        // Take the version while holding the lock: see the `AppState::timeline_payload` convention.
        let tl = state.timeline.lock_or_recover();
        state.timeline_payload(&tl)
    };
    payload.project = Some(state.project_meta_payload());
    let mut result = session_payload_open;
    result["timeline"] = serde_json::to_value(payload).map_err(|e| e.to_string())?;
    log::info!(
        "[host-link] opened {} clips / {} tracks (revisions {:?})",
        result["clips"].as_u64().unwrap_or_default(),
        result["tracks"].as_u64().unwrap_or_default(),
        revisions
    );
    Ok(result)
}

fn prefix_for(source_kind: SourceKind) -> &'static str {
    match source_kind {
        SourceKind::Ara => "ARA",
        SourceKind::Capture => "Capture",
        SourceKind::Bridge => "Host",
    }
}

/// Pure-data part of an import: read audio, drop clips without audio, admission checks,
/// materialise. Does not touch `AppState`, so it is unit-testable.
fn prepare_import(
    manifest: &LinkManifest,
    workspace: &Workspace,
    max_bytes: u64,
) -> Result<PreparedImport, String> {
    let mut timeline: TimelineState = serde_json::from_value(manifest.timeline.clone())
        .map_err(|error| format!("decode host timeline: {error}"))?;
    let mut report = SanitizeReport::default();

    // 1) Sources with audio: read and verify the digest byte for byte (`read_audio_bounded`).
    //    A mismatch is a hard failure. Each source has a size limit checked before reading,
    //    and decoded bytes are accumulated in the loop, so the budget acts on the read path.
    let mut pending: Vec<(String, u32, Vec<Vec<f32>>)> = Vec::new();
    let mut decoded_bytes: u64 = 0;
    for entry in &manifest.sources {
        if !entry.state.requires_file() {
            continue;
        }
        let audio = workspace.read_audio_bounded(entry, max_bytes)?;
        decoded_bytes += audio
            .planes
            .iter()
            .map(|plane| plane.len() as u64 * 4)
            .sum::<u64>();
        if decoded_bytes > max_bytes {
            return Err(format!(
                "imported audio exceeds the {max_bytes} byte budget at source {}",
                entry.key
            ));
        }
        pending.push((entry.key.clone(), audio.sample_rate, audio.planes));
    }
    let known: std::collections::HashSet<&str> =
        pending.iter().map(|(key, _, _)| key.as_str()).collect();

    // 2) Sources with missing audio: clips referencing them cannot come in. They are reported
    //    (clip id + reason) in `SanitizeReport`, not dropped silently. Keeping the geometry with
    //    an empty audio slot is a deliberate non-goal; see the design notes.
    let mut kept = Vec::with_capacity(timeline.clips.len());
    for clip in std::mem::take(&mut timeline.clips) {
        let references: Vec<&str> = std::iter::once(clip.source_path().as_deref())
            .chain(clip.takes.iter().map(|take| take.source_path.as_deref()))
            .flatten()
            .collect();
        let missing = references.iter().find(|key| !known.contains(**key));
        match missing {
            None => kept.push(clip),
            Some(key) => report.dropped_clips.push(Rejection {
                id: clip.id.clone(),
                reason: format!("the host has not provided {key}'s audio yet"),
            }),
        }
    }
    timeline.clips = kept;

    // 3) Admission checks (same rules as the plugin side).
    let mut views: Vec<PcmView<'_>> = pending
        .iter()
        .map(|(key, rate, planes)| PcmView {
            persistent_id: key.as_str(),
            sample_rate: *rate,
            planes,
        })
        .collect();
    let sanitize = sanitize_host_timeline(
        &mut timeline,
        &mut views,
        MAX_HOST_PCM_BYTES,
        admission_of(manifest.source_kind),
    )?;
    merge_report(&mut report, sanitize);

    // 4) Materialise into the workspace's own audio directory: the files there are already the
    //    same content-addressed audio, so `materialize` hits and skips the write.
    let (timeline, _reverse) = materialize_with_byte_limit(
        timeline,
        &views,
        &workspace.audio_dir(),
        MAX_HOST_PCM_BYTES,
        // ARA also uses `Materialize`, not `Reject`: reverse isolation is a plugin-side render
        // need; the receiver passes on the direction the host already expressed.
        ReversePolicy::Materialize,
    )?;
    Ok(PreparedImport { timeline, report })
}

#[derive(Debug)]
struct PreparedImport {
    timeline: TimelineState,
    report: SanitizeReport,
}

fn admission_of(source_kind: SourceKind) -> Admission {
    match source_kind {
        SourceKind::Ara => Admission::Strict,
        SourceKind::Capture | SourceKind::Bridge => Admission::Degrade,
    }
}

fn merge_report(into: &mut SanitizeReport, extra: SanitizeReport) {
    into.dropped_sources.extend(extra.dropped_sources);
    into.dropped_clips.extend(extra.dropped_clips);
    into.remapped_clips.extend(extra.remapped_clips);
}

// ─── submit ───────────────────────────────────────────────────────────────────

/// Writes the current parameter edits as `edits.hfsedit` and polls briefly for the host's
/// answer; without one it reports "submitted, waiting for the host".
pub(crate) fn submit(app: &tauri::AppHandle) -> Result<serde_json::Value, String> {
    let state = app.state::<AppState>();
    let bridge = app.state::<LinkBridge>();
    // The bridge lock is taken in three stages (read fields, IO + polling outside, record the
    // receipt) so refresh/release are not blocked behind the poll.
    let (identity, base_revisions, host_geometry, root, project_baseline_before) = {
        let inner = bridge.lock();
        let session = inner.as_ref().ok_or("no host workspace is open")?;
        if !session
            .manifest
            .grants(hifishifter_host_link::Capability::Commit)
        {
            return Err("this host does not accept edits".into());
        }
        (
            session.identity.clone(),
            session.manifest.revisions,
            session.host_geometry.clone(),
            session.workspace.root().to_path_buf(),
            session.project_baseline.clone(),
        )
    };
    let version = state.timeline_version.load(Ordering::Acquire);
    let (params, tracks) = {
        let timeline = state.timeline.lock_or_recover();
        (
            serde_json::to_value(&timeline.params_by_root_track)
                .map_err(|error| error.to_string())?,
            serde_json::to_value(&timeline.tracks).map_err(|error| error.to_string())?,
        )
    };
    let edit = hifishifter_host_link::EditManifest {
        format: EDIT_FORMAT.into(),
        format_version: FORMAT_VERSION,
        link_id: identity,
        base_revisions,
        host_geometry,
        params,
        tracks,
    };
    // File IO outside the lock: record the pre-submit state, write the edit, poll the receipt.
    let workspace = hifishifter_host_link::Workspace::at(root);
    let before_stamp = workspace
        .read_status()
        .as_ref()
        .map(|status| status.updated_unix_ms);
    workspace.write_edit(&edit)?;

    let mut status = None;
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let current = workspace.read_status();
        let changed = current
            .as_ref()
            .is_some_and(|status| Some(status.updated_unix_ms) != before_stamp);
        if changed {
            status = current;
            break;
        }
    }
    let project_baseline = {
        let project = state.project.lock_or_recover();
        project_projection(&project)
    };
    let params_sent = {
        let timeline = state.timeline.lock_or_recover();
        serde_json::to_value(&timeline.params_by_root_track).map_err(|e| e.to_string())?
    };
    let accepted = status.as_ref().is_some_and(|status| status.ok);
    if accepted
        && state.timeline_version.load(Ordering::Acquire) == version
        && project_baseline == project_baseline_before
        && params_sent == edit.params
    {
        // Clear dirty only when what was sent equals the current state (confirmed inside the
        // timeline lock, not via the undo version).
        let mut project = state.project.lock_or_recover();
        project.dirty = false;
    }
    // Record the receipt only if the session was not replaced by a concurrent refresh/release
    // (same identity), otherwise an old receipt lands on a new session.
    let mut inner = bridge.lock();
    let session = inner.as_mut().ok_or("no host workspace is open")?;
    if session.identity != edit.link_id {
        return Err("host workspace changed while submitting".into());
    }
    if let Some(status) = status.as_ref().filter(|status| status.ok) {
        session.manifest.revisions = status.revisions;
        // The host accepted the edit: revisions advanced, so the next submit uses them as baseline.
    }
    let mut payload = session_payload(session);
    payload["applied"] = serde_json::json!(status.as_ref().is_some_and(|status| status.ok));
    payload["pending"] = serde_json::json!(status.is_none());
    payload["status"] = match status {
        Some(status) => serde_json::json!({
            "ok": status.ok,
            "code": status.code,
            "error": status.error,
            "atUnixMs": status.updated_unix_ms,
        }),
        None => serde_json::Value::Null,
    };
    Ok(payload)
}

/// Re-reads the workspace manifest (after the host changed something), carrying local
/// parameter edits over to the tracks that still exist; see the design notes.
pub(crate) fn refresh(app: &tauri::AppHandle, force: bool) -> Result<serde_json::Value, String> {
    let state = app.state::<AppState>();
    let bridge = app.state::<LinkBridge>();
    let directory = {
        let inner = bridge.lock();
        inner
            .as_ref()
            .ok_or("no host workspace is open")?
            .workspace
            .root()
            .display()
            .to_string()
    };
    let carried = {
        let timeline = state.timeline.lock_or_recover();
        (
            timeline.params_by_root_track.clone(),
            timeline.tracks.clone(),
        )
    };
    let mut result = open(app, directory, force)?;
    let (carried_params, carried_tracks) = {
        let mut timeline = state.timeline.lock_or_recover();
        let known: std::collections::HashSet<String> = timeline
            .tracks
            .iter()
            .map(|track| track.id.clone())
            .collect();
        let (params, tracks) = carried;
        let mut carried_params = 0_usize;
        for (id, params) in params {
            if known.contains(&id) {
                timeline.params_by_root_track.insert(id, params);
                carried_params += 1;
            }
        }
        let mut carried_tracks = 0_usize;
        for track in &mut timeline.tracks {
            if let Some(edited) = tracks.iter().find(|known| known.id == track.id) {
                track.volume = edited.volume;
                track.muted = edited.muted;
                track.solo = edited.solo;
                track.compose_enabled = edited.compose_enabled;
                track.pitch_analysis_algo = edited.pitch_analysis_algo.clone();
                carried_tracks += 1;
            }
        }
        (carried_params, carried_tracks)
    };
    state.bump_timeline_version();
    // Carried-over user edits are not yet submitted to the host, so mark the project dirty
    // (otherwise they are lost silently on exit). Carrying nothing leaves it clean.
    if carried_params > 0 || carried_tracks > 0 {
        state.mark_project_dirty_and_retitle();
    }
    // Report how many edits were carried over: the user's main fear is "are my curves gone".
    result["carriedParams"] = serde_json::json!(carried_params);
    result["carriedTracks"] = serde_json::json!(carried_tracks);
    Ok(result)
}

pub(crate) fn release(app: &tauri::AppHandle) -> serde_json::Value {
    let bridge = app.state::<LinkBridge>();
    *bridge.lock() = None;
    serde_json::json!({ "ok": true, "attached": false })
}

// ─── payload ──────────────────────────────────────────────────────────────────

fn session_payload(session: &LinkSession) -> serde_json::Value {
    let manifest = &session.manifest;
    let (complete, partial, external) = manifest.audio_summary();
    serde_json::json!({
        "attached": true,
        "directory": session.workspace.root().display().to_string(),
        "identity": session.identity,
        "hostLabel": manifest.host_label,
        "sourceKind": manifest.source_kind.tag(),
        "createdAt": manifest.created_unix_ms,
        "clips": manifest.clip_count(),
        "tracks": manifest.track_count(),
        "audio": { "complete": complete, "partial": partial, "extern": external },
        "acceptsCommit": manifest.grants(hifishifter_host_link::Capability::Commit),
        "gatesGeometry": !manifest.grants(hifishifter_host_link::Capability::GeometryWrite),
        "edits": manifest.revisions.edits,
        "model": manifest.revisions.model,
        "skipped": session.report.summary(),
        "skippedCount": session.report.dropped_sources.len()
            + session.report.dropped_clips.len()
            + session.report.remapped_clips.len(),
        "skippedDetail": session
            .report
            .dropped_clips
            .iter()
            .chain(session.report.dropped_sources.iter())
            .take(8)
            .map(|item| format!("{} ({})", item.id, item.reason))
            .collect::<Vec<_>>(),
        "losses": manifest.losses.iter().take(8).map(|loss| format!("{} ({})", loss.id, loss.reason)).collect::<Vec<_>>(),
        "unsupportedPrecision": false,
    })
}

/// Refuses to replace a local project that still has unsaved changes.
fn guard_replace(state: &AppState, force: bool) -> Result<(), String> {
    if force {
        return Ok(());
    }
    let project = state.project.lock_or_recover();
    if project.dirty {
        return Err("dirty_project: the current project has unsaved changes".into());
    }
    Ok(())
}

/// Local project reading; used at submit to tell whether the project changed afterwards.
fn project_projection(project: &crate::state::ProjectState) -> serde_json::Value {
    serde_json::json!({
        "name": project.name, "path": project.path,
        "content": project_content_fingerprint(project),
    })
}

/// Project content fingerprint: the project readings other than name/path.
///
/// Keep in sync with the snapshot build in `commands::project`; fields change in both places.
pub(crate) fn project_content_fingerprint(
    project: &crate::state::ProjectState,
) -> serde_json::Value {
    serde_json::json!({
        "notes": project.notes_markdown,
        "assets": project.notebook_assets, "base_scale": project.base_scale,
        "use_custom_scale": project.use_custom_scale, "custom_scale": project.custom_scale,
        "beats_per_bar": project.beats_per_bar, "denominator": project.time_signature_denominator,
        "grid_size": project.grid_size, "stretch": project.stretch_algorithm_override,
        "mel_stretch": project.hifigan_mel_stretch_override, "save_undo": project.save_undo_history
    })
}

#[cfg(test)]
mod tests;
