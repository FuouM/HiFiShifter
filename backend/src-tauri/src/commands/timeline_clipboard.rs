//! Native cross-process timeline clipboard commands.
//!
//! The data is a msgpack-encoded `ProjectFragment` transported through
//! `hifishifter_clipboard::system_clipboard`.  Copying happens in the backend so no WebView
//! clipboard permission is required, and pasting works across two running
//! HiFiShifter processes.
//!
//! Single-clipboard rule: the `OBJECT_FORMAT` slot is the app's only logical clipboard; timeline
//! Clips and param-line payloads overwrite each other (last copy wins). Readers parse only their
//! own format; a parse failure means "nothing to paste" (details in the log).

use crate::project_fragment::{
    build_clip_fragment, build_track_fragment, merge_project_fragment, FragmentMergeOptions,
    FragmentTrackPlacement, ProjectFragment, ProjectFragmentKind,
};
use crate::state::AppState;
use hifishifter_clipboard::system_clipboard::{self, ClipboardCacheEntry};
use hifishifter_kernel::error_code::ErrorCode;
use hifishifter_kernel::sync::MutexExt;
use serde_json::json;

/// Param-line payload version: v1 = single-range `values` (legacy), v2 = multi-range `segments`.
const PARAM_PAYLOAD_VERSION: u64 = 2;
const PARAM_PAYLOAD_VERSION_LEGACY: u64 = 1;

/// Tells whether the bytes are a param-line payload and returns its JSON value if so. Reused by
/// the notebook staging block, which only needs "is it a param-line payload + summary metadata"
/// (domain parsing is the frontend `paramClipboardMapping`'s job).
pub(super) fn param_payload_value(bytes: &[u8]) -> Option<serde_json::Value> {
    let value = serde_json::from_slice::<serde_json::Value>(bytes).ok()?;
    if value.get("kind").and_then(|entry| entry.as_str())? != "param" {
        return None;
    }
    let version = value.get("version").and_then(|entry| entry.as_u64())?;
    if version == PARAM_PAYLOAD_VERSION_LEGACY || version == PARAM_PAYLOAD_VERSION {
        Some(value)
    } else {
        None
    }
}

fn current_project_name(state: &AppState) -> String {
    state.project.lock_or_recover().name.clone()
}

fn fragment_summary(fragment: &ProjectFragment) -> String {
    let clip_count = fragment.timeline.clips.len();
    let track_count = fragment.timeline.tracks.len();
    match fragment.kind {
        ProjectFragmentKind::Clips => format!(
            "HiFiShifter: {} clip(s) copied ({} track path(s)). Paste in HiFiShifter.",
            clip_count, track_count
        ),
        ProjectFragmentKind::Tracks => format!(
            "HiFiShifter: {} track(s) copied ({} clip(s)). Paste in HiFiShifter.",
            track_count, clip_count
        ),
        ProjectFragmentKind::Project => format!(
            "HiFiShifter: project fragment copied ({} track(s), {} clip(s)). Paste in HiFiShifter.",
            track_count, clip_count
        ),
    }
}

fn fragment_summary_with_reaper(
    fragment: &ProjectFragment,
    reaper: Option<&hifishifter_kernel::interchange::reaper::export::ReaperExportResult>,
) -> String {
    let mut summary = fragment_summary(fragment);
    if let Some(reaper) = reaper {
        if reaper.exported_clip_count > 0 {
            summary.push_str(&format!(
                " REAPERMedia: {} clip(s) exported. Paste in REAPER.",
                reaper.exported_clip_count
            ));
        }
    }
    summary
}

/// Record the OS clipboard state right after a successful HiFiShifter
/// write, so `has_timeline_clipboard` can answer without reopening the
/// clipboard while the sequence number is unchanged.
fn record_written_clipboard(
    kind: ProjectFragmentKind,
    clip_count: usize,
    track_count: usize,
    source_project_name: &str,
    reaper_available: bool,
) {
    if let Some(seq) = system_clipboard::clipboard_seq_num() {
        system_clipboard::write_clipboard_cache(ClipboardCacheEntry {
            seq,
            hifi_kind: Some(match kind {
                ProjectFragmentKind::Clips => "clips".to_string(),
                ProjectFragmentKind::Tracks => "tracks".to_string(),
                ProjectFragmentKind::Project => "project".to_string(),
            }),
            hifi_clip_count: clip_count as u64,
            hifi_track_count: track_count as u64,
            hifi_source_project: Some(source_project_name.to_string()),
            reaper_available,
        });
    }
}

/// Resolves the root tracks of a batch of anchor ids (clip or track) and runs the `dyn_orig`
/// assembly once for each, so the export has the energy channel. Why:
/// docs/backend/src-tauri/commands/timeline_clipboard.md.
///
/// Must be called BEFORE `state.timeline.lock()`: `maybe_schedule_dyn_orig` takes the timeline
/// lock itself (see `dyn_analysis.rs`), so calling it under the lock self-deadlocks (same rule
/// as `commands/params.rs`).
fn schedule_dyn_orig_for_roots(
    state: &AppState,
    roots_of: impl FnOnce(&crate::state::TimelineState) -> Vec<String>,
) {
    let mut roots = {
        let timeline = state.timeline.lock_or_recover();
        roots_of(&timeline)
    };
    roots.sort_unstable();
    roots.dedup();
    for root in &roots {
        let _ = hifishifter_kernel::pitch_analysis::maybe_schedule_dyn_orig(
            &state.timeline,
            root,
            hifishifter_kernel::gain::GainScope::AppOwned,
        );
    }
}

fn build_reaper_clipboard(
    timeline: &crate::state::TimelineState,
    clip_ids: &[String],
) -> Option<hifishifter_kernel::interchange::reaper::export::ReaperExportResult> {
    // The param-line -> envelope curve view is pre-resolved from the live timeline (pitch_orig,
    // child-track offset curves and root extra_curves are complete only on live state).
    let curves_by_clip: std::collections::BTreeMap<
        String,
        hifishifter_kernel::interchange::reaper::export::ClipExportCurves,
    > = clip_ids
        .iter()
        .filter_map(|clip_id| {
            timeline
                .clips
                .iter()
                .find(|clip| &clip.id == clip_id)
                .map(|clip| {
                    (
                        clip.id.clone(),
                        hifishifter_kernel::interchange::reaper::export::build_clip_export_curves(
                            timeline, clip,
                        ),
                    )
                })
        })
        .collect();
    hifishifter_kernel::interchange::reaper::export::build_reaper_clipboard(
        timeline,
        clip_ids,
        &curves_by_clip,
    )
    .ok()
}

fn write_fragment(
    fragment: &ProjectFragment,
    reaper: Option<&hifishifter_kernel::interchange::reaper::export::ReaperExportResult>,
) -> Result<(), String> {
    let summary = fragment_summary_with_reaper(fragment, reaper);
    let bytes = fragment.encode()?;
    // A write replaces the whole logical clipboard: other payloads (param lines...) are cleared
    // by empty() (system_clipboard::write_contents), so only one exists at a time.
    system_clipboard::write_bytes_with_reaper(&bytes, &summary, reaper.map(|r| r.bytes.as_slice()))
}

fn read_fragment() -> Result<ProjectFragment, String> {
    let bytes =
        system_clipboard::read_bytes()?.ok_or_else(|| "timeline_clipboard_empty".to_string())?;
    // Check the FORMAT before talking about parse failure: the slot may hold JSON that is not
    // ours (a param-line payload, or the plugin's host item clipboard
    // `format: "hifishifter-host-items-2"`). Feeding it to msgpack only yields a misleading
    // `invalid type: integer 123, expected struct ProjectFragment` (123 is `{`).
    if is_param_payload(&bytes) || is_plugin_host_clip_payload(&bytes) {
        return Err(ErrorCode::TimelineClipboardEmpty.code().to_string());
    }
    // Anything else unparsable (corrupt / unknown version) also means "nothing to paste" and the
    // caller continues with the REAPER fallback; details go to the log only.
    ProjectFragment::decode(&bytes).map_err(|error| {
        log::warn!("[hifishifter] timeline clipboard payload unusable: {error}");
        "timeline_clipboard_empty".to_string()
    })
}

/// Tells whether the slot bytes are the plugin-form host item clipboard payload. The standalone
/// app must recognize it: the plugin and the app share the system clipboard, the plugin writes
/// JSON (`format` + `version` + `kind`, see `host/reaper/clipboard.rs`) while the app's timeline
/// clipboard is msgpack `ProjectFragment`; they must not parse each other.
fn is_plugin_host_clip_payload(bytes: &[u8]) -> bool {
    const PLUGIN_FORMAT: &str = "hifishifter-host-items-2";
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return false;
    };
    value.get("format").and_then(|entry| entry.as_str()) == Some(PLUGIN_FORMAT)
}

/// Tells whether the slot bytes are a param-line payload (JSON written by the frontend
/// `writeSystemClipboardObject`, `kind:"param"` + a known version).
///
/// v2 introduced multi-range `segments:[{startFrame, values}]` (frame offset relative to the copy
/// origin, gaps kept as offset holes); v1 is single-range `values`. Both must be recognized, or
/// the paste routing (resolvePasteRoute) misjudges them as foreign data and falls back to REAPER.
fn is_param_payload(bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return false;
    };
    let Some(kind) = value.get("kind").and_then(|entry| entry.as_str()) else {
        return false;
    };
    if kind != "param" {
        return false;
    }
    let Some(version) = value.get("version").and_then(|entry| entry.as_u64()) else {
        return false;
    };
    version == PARAM_PAYLOAD_VERSION_LEGACY || version == PARAM_PAYLOAD_VERSION
}

/// Probes the current clipboard payload type (the paste routing basis, last-copy-wins).
///
/// Cache first: when the sequence number is unchanged after this process wrote, answer from the
/// cache without opening the system clipboard (opening is a global exclusive operation, see the
/// system_clipboard module). On a stale cache, read for real, judge "timeline payload first, then
/// param-line JSON" and refill the cache.
/// kind: "clips" | "tracks" | "project" | "param" | null (empty / foreign / unrecognized).
pub(super) fn clipboard_kind() -> serde_json::Value {
    if let Some(cache) = system_clipboard::read_clipboard_cache_if_current() {
        return json!({ "ok": true, "kind": cache.hifi_kind });
    }

    let bytes = match system_clipboard::read_bytes() {
        Ok(Some(bytes)) if !bytes.is_empty() => bytes,
        _ => return json!({ "ok": true, "kind": null }),
    };

    if let Ok(fragment) = ProjectFragment::decode(&bytes) {
        let kind = match fragment.kind {
            ProjectFragmentKind::Clips => "clips",
            ProjectFragmentKind::Tracks => "tracks",
            ProjectFragmentKind::Project => "project",
        };
        if let Some(seq) = system_clipboard::clipboard_seq_num() {
            system_clipboard::write_clipboard_cache(ClipboardCacheEntry {
                seq,
                hifi_kind: Some(kind.to_string()),
                hifi_clip_count: fragment.timeline.clips.len() as u64,
                hifi_track_count: fragment.timeline.tracks.len() as u64,
                hifi_source_project: Some(fragment.source_project_name.clone()),
                reaper_available: system_clipboard::has_reaper_format(),
            });
        }
        return json!({ "ok": true, "kind": kind });
    }

    if is_param_payload(&bytes) {
        if let Some(seq) = system_clipboard::clipboard_seq_num() {
            system_clipboard::write_clipboard_cache(ClipboardCacheEntry {
                seq,
                hifi_kind: Some("param".to_string()),
                // Param-line payloads do not count for timeline availability (with counts 0,
                // has_timeline_clipboard treats the timeline clipboard as unavailable).
                hifi_clip_count: 0,
                hifi_track_count: 0,
                hifi_source_project: None,
                reaper_available: system_clipboard::has_reaper_format(),
            });
        }
        return json!({ "ok": true, "kind": "param" });
    }

    json!({ "ok": true, "kind": null })
}

fn paste_placement(mode: Option<&str>) -> FragmentTrackPlacement {
    match mode.unwrap_or("selected") {
        "new_tracks" | "tracks" => FragmentTrackPlacement::AppendAtEnd,
        // Start target track = the selected track; multi-track data extends downward in display
        // order, creating tracks when short (track/project-fragment paste still uses AppendAtEnd).
        _ => FragmentTrackPlacement::SelectedTracksRelative,
    }
}

fn paste_fragment(
    state: &AppState,
    fragment: ProjectFragment,
    mode: Option<String>,
) -> serde_json::Value {
    let result = {
        let mut tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::PasteObjects);
        let playhead_sec = tl.playhead_sec.max(0.0);
        let track_placement = paste_placement(mode.as_deref());
        let merge = match merge_project_fragment(
            &mut tl,
            &fragment,
            FragmentMergeOptions {
                anchor_sec: Some(playhead_sec),
                track_placement,
            },
        ) {
            Ok(merge) => merge,
            Err(error) => return json!({ "ok": false, "error": error }),
        };

        for clip_id in &merge.created_clip_ids {
            if let Some(clip) = tl.clips.iter_mut().find(|clip| clip.id == *clip_id) {
                crate::state::TimelineState::populate_clip_file_metadata(clip);
            }
        }

        // Pasted clips get brand-new IDs, but linked parameter curves may be
        // written into an existing target root. Invalidate every clip on all
        // affected root tracks so playback never reuses a stale render whose
        // hash was computed before the paste.
        let affected_roots: std::collections::HashSet<String> = merge
            .created_clip_ids
            .iter()
            .filter_map(|clip_id| tl.clips.iter().find(|clip| clip.id == *clip_id))
            .filter_map(|clip| tl.resolve_root_track_id(&clip.track_id))
            .collect();
        for clip in &tl.clips {
            if tl
                .resolve_root_track_id(&clip.track_id)
                .as_ref()
                .map(|root| affected_roots.contains(root))
                .unwrap_or(false)
            {
                hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches(&clip.id);
                hifishifter_kernel::formant_cache::invalidate_formant_cache_for_clip(&clip.id);
            }
        }
        state.audio_engine.update_timeline(tl.clone());

        let mut payload = state.timeline_payload(&tl);
        payload.created_clip_ids = Some(merge.created_clip_ids.clone());
        payload.created_track_ids = Some(merge.created_track_ids.clone());
        payload.project = Some(state.project_meta_payload());

        let midi_root_tracks: Vec<String> = merge
            .created_clip_ids
            .iter()
            .filter_map(|clip_id| tl.clips.iter().find(|clip| clip.id == *clip_id))
            .filter(|clip| clip.has_pitch_source())
            .filter_map(|clip| tl.resolve_root_track_id(&clip.track_id))
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();

        drop(tl);

        // Clip fragments only carry sliced automation (no pitch_orig). If the
        // target root has no analyzed pitch_orig yet, schedule analysis so
        // pasted pitch edits render correctly even before the next reopen.
        if fragment.kind == ProjectFragmentKind::Clips {
            for root_id in &affected_roots {
                hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(
                    &state.timeline,
                    root_id,
                );
            }
        }
        for root_id in &midi_root_tracks {
            hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, root_id);
        }
        if let Some(handle) = state.app_handle.get() {
            crate::commands::playback::request_background_render(handle);
        }

        let mut json = serde_json::to_value(&payload).unwrap_or_default();
        json["sourceProject"] = json!(fragment.source_project_name);
        json["importedTrackCount"] = json!(merge.imported_track_count);
        json["importedClipCount"] = json!(merge.imported_clip_count);
        json
    };

    result
}

pub(super) fn copy_timeline_clips(state: &AppState, clip_ids: Vec<String>) -> serde_json::Value {
    // Energy channel: must run before taking the timeline lock (see `schedule_dyn_orig_for_roots`).
    schedule_dyn_orig_for_roots(state, |timeline| {
        clip_ids
            .iter()
            .filter_map(|id| timeline.clips.iter().find(|clip| &clip.id == id))
            .filter_map(|clip| timeline.resolve_root_track_id(&clip.track_id))
            .collect()
    });
    let timeline = state.timeline.lock_or_recover();
    let fragment = match build_clip_fragment(&timeline, &clip_ids, current_project_name(state)) {
        Ok(fragment) => fragment,
        Err(error) => return json!({ "ok": false, "error": error }),
    };

    // The native HiFiShifter copy now also publishes REAPERMedia data so the
    // same selection can be pasted directly in REAPER.
    let reaper_clip_ids: Vec<String> = fragment
        .timeline
        .clips
        .iter()
        .map(|clip| clip.id.clone())
        .collect();
    let reaper = if reaper_clip_ids.is_empty() {
        None
    } else {
        // The REAPER export (incl. the param-line -> envelope curve view) must use the LIVE
        // timeline: a clip-level fragment carries no params_by_root_track (pitch/volume/pan curves
        // of clips in a track group live in the root entry), so envelopes would be lost entirely.
        // The live timeline has the same clip ids as the fragment, so the export is equivalent.
        build_reaper_clipboard(&timeline, &reaper_clip_ids)
    };
    drop(timeline);

    match write_fragment(&fragment, reaper.as_ref()) {
        Ok(()) => {
            record_written_clipboard(
                fragment.kind,
                fragment.timeline.clips.len(),
                fragment.timeline.tracks.len(),
                &fragment.source_project_name,
                reaper.is_some(),
            );
            json!({
                "ok": true,
                "kind": fragment.kind,
                "clipCount": fragment.timeline.clips.len(),
                "trackCount": fragment.timeline.tracks.len(),
                "reaperExportedClipCount": reaper.as_ref().map_or(0, |r| r.exported_clip_count),
                "reaperSkippedClipCount": reaper.as_ref().map_or(0, |r| r.skipped_clip_count),
                "reaperTrackCount": reaper.as_ref().map_or(0, |r| r.track_count),
            })
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

pub(super) fn copy_timeline_tracks(state: &AppState, track_ids: Vec<String>) -> serde_json::Value {
    // Energy channel: a track id also resolves to its root, covering all clips under that root.
    schedule_dyn_orig_for_roots(state, |timeline| {
        track_ids
            .iter()
            .filter_map(|id| timeline.resolve_root_track_id(id))
            .collect()
    });
    let timeline = state.timeline.lock_or_recover();
    let fragment = match build_track_fragment(&timeline, &track_ids, current_project_name(state)) {
        Ok(fragment) => fragment,
        Err(error) => return json!({ "ok": false, "error": error }),
    };

    // Track copy includes every clip on the copied track (sub-)tree.
    let reaper_clip_ids: Vec<String> = fragment
        .timeline
        .clips
        .iter()
        .map(|clip| clip.id.clone())
        .collect();
    let reaper = if reaper_clip_ids.is_empty() {
        None
    } else {
        // The REAPER export (incl. the param-line -> envelope curve view) must use the LIVE
        // timeline: a clip-level fragment carries no params_by_root_track (pitch/volume/pan curves
        // of clips in a track group live in the root entry), so envelopes would be lost entirely.
        // The live timeline has the same clip ids as the fragment, so the export is equivalent.
        build_reaper_clipboard(&timeline, &reaper_clip_ids)
    };
    drop(timeline);

    match write_fragment(&fragment, reaper.as_ref()) {
        Ok(()) => {
            record_written_clipboard(
                fragment.kind,
                fragment.timeline.clips.len(),
                fragment.timeline.tracks.len(),
                &fragment.source_project_name,
                reaper.is_some(),
            );
            json!({
                "ok": true,
                "kind": "tracks",
                "clipCount": fragment.timeline.clips.len(),
                "trackCount": fragment.timeline.tracks.len(),
                "reaperExportedClipCount": reaper.as_ref().map_or(0, |r| r.exported_clip_count),
                "reaperSkippedClipCount": reaper.as_ref().map_or(0, |r| r.skipped_clip_count),
                "reaperTrackCount": reaper.as_ref().map_or(0, |r| r.track_count),
            })
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

pub(super) fn paste_timeline_clipboard(
    state: &AppState,
    mode: Option<String>,
) -> serde_json::Value {
    match read_fragment() {
        Ok(fragment) => paste_fragment(state, fragment, mode),
        Err(hifi_error) => {
            // No (or invalid) HiFiShifter clipboard data: fall back to the
            // REAPERMedia format so items copied in REAPER paste natively.
            let fallback = super::reaper_clipboard::paste_reaper_clipboard(state, None, None);
            if fallback.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
                return fallback;
            }
            let reaper_error = fallback
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("reaper_clipboard_empty");
            json!({ "ok": false, "error": format!("{}; Reaper clipboard: {}", hifi_error, reaper_error) })
        }
    }
}

pub(super) fn has_timeline_clipboard() -> serde_json::Value {
    // Answer from this process's cache while the clipboard sequence number is unchanged: the
    // frontend polls availability every 2 s, and reopening the system clipboard (a global
    // exclusive operation) widens races with clipboard managers, RDP and copy/cut writes, one
    // source of random Clip copy/cut failures.
    if let Some(cache) = system_clipboard::read_clipboard_cache_if_current() {
        if cache.hifi_clip_count > 0 || cache.hifi_track_count > 0 {
            return json!({
                "ok": true,
                "available": true,
                "kind": cache.hifi_kind,
                "clipCount": cache.hifi_clip_count,
                "trackCount": cache.hifi_track_count,
                "sourceProject": cache.hifi_source_project,
            });
        }
        if cache.reaper_available {
            return json!({ "ok": true, "available": true, "kind": "reaper" });
        }
        return json!({ "ok": true, "available": false });
    }

    match read_fragment() {
        Ok(fragment) => {
            if let Some(seq) = system_clipboard::clipboard_seq_num() {
                system_clipboard::write_clipboard_cache(ClipboardCacheEntry {
                    seq,
                    hifi_kind: Some(match fragment.kind {
                        ProjectFragmentKind::Clips => "clips".to_string(),
                        ProjectFragmentKind::Tracks => "tracks".to_string(),
                        ProjectFragmentKind::Project => "project".to_string(),
                    }),
                    hifi_clip_count: fragment.timeline.clips.len() as u64,
                    hifi_track_count: fragment.timeline.tracks.len() as u64,
                    hifi_source_project: Some(fragment.source_project_name.clone()),
                    // A copy from another HiFiShifter process may carry REAPERMedia too: probe for
                    // real so the cached flag is accurate.
                    reaper_available: system_clipboard::has_reaper_format(),
                });
            }
            json!({
                "ok": true,
                "available": true,
                "kind": fragment.kind,
                "clipCount": fragment.timeline.clips.len(),
                "trackCount": fragment.timeline.tracks.len(),
                "sourceProject": fragment.source_project_name,
            })
        }
        Err(_) => {
            let reaper = super::reaper_clipboard::has_reaper_clipboard();
            if let Some(seq) = system_clipboard::clipboard_seq_num() {
                system_clipboard::write_clipboard_cache(ClipboardCacheEntry {
                    seq,
                    hifi_kind: None,
                    hifi_clip_count: 0,
                    hifi_track_count: 0,
                    hifi_source_project: None,
                    reaper_available: reaper,
                });
            }
            if reaper {
                json!({ "ok": true, "available": true, "kind": "reaper" })
            } else {
                json!({ "ok": true, "available": false })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Param-line payload detection matches the JSON contract written by the frontend
    /// writeSystemClipboardObject. v1 (single-range values) and v2 (multi-range segments) must
    /// both be recognized, or multi-range payloads are misrouted as foreign data.
    #[test]
    fn param_payload_is_recognized() {
        let legacy = serde_json::json!({
            "version": 1,
            "kind": "param",
            "param": "pitch",
            "framePeriodMs": 5,
            "values": [123],
        });
        assert!(is_param_payload(legacy.to_string().as_bytes()));

        let multi_range = serde_json::json!({
            "version": 2,
            "kind": "param",
            "param": "pitch",
            "framePeriodMs": 5,
            "segments": [
                { "startFrame": 0, "values": [1, 2] },
                { "startFrame": 200, "values": [3] },
            ],
        });
        assert!(is_param_payload(multi_range.to_string().as_bytes()));
    }

    #[test]
    fn non_param_payloads_are_rejected() {
        // Other kinds / unknown versions / non-JSON (e.g. a timeline MessagePack payload) are not
        // param lines.
        let clip_json = serde_json::json!({ "version": 1, "kind": "clip", "param": "x" });
        assert!(!is_param_payload(clip_json.to_string().as_bytes()));
        let unknown_version = serde_json::json!({ "version": 3, "kind": "param" });
        assert!(!is_param_payload(unknown_version.to_string().as_bytes()));
        assert!(!is_param_payload(b"{\"kind\": \"param\"")); // truncated JSON
        assert!(!is_param_payload(&[0x7b, 0x00, 0xff])); // binary
        assert!(!is_param_payload(b""));
    }

    /// The plugin's host item clipboard must be recognized, not treated as corrupt msgpack
    /// (regression: feeding `{` to the msgpack decoder logs a bogus "payload unusable" per paste).
    #[test]
    fn a_plugin_host_clipboard_payload_is_recognized_not_decoded() {
        let plugin = serde_json::json!({
            "format": "hifishifter-host-items-2",
            "version": 1,
            "kind": "clips",
            "items": [],
        });
        let bytes = plugin.to_string().into_bytes();
        assert!(
            is_plugin_host_clip_payload(&bytes),
            "插件载荷必须被识别（否则会走 msgpack 解码并报 123）"
        );
        // It is not a param-line payload either: the two checks do not overlap.
        assert!(!is_param_payload(&bytes));
        // The first byte is 123 ('{'), the number seen in the log.
        assert_eq!(bytes.first().copied(), Some(b'{'));
    }

    #[test]
    fn other_payloads_are_not_mistaken_for_a_plugin_clipboard() {
        let param = serde_json::json!({ "version": 2, "kind": "param", "segments": [] });
        assert!(!is_plugin_host_clip_payload(param.to_string().as_bytes()));
        assert!(!is_plugin_host_clip_payload(
            b"{\"format\": \"something-else\"}"
        ));
        assert!(!is_plugin_host_clip_payload(b"not json"));
        assert!(!is_plugin_host_clip_payload(b""));
    }
}
