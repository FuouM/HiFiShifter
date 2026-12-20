//! Parameter reads: frame windows (`get_param_frames`) and static values.

use super::binary_codec::encode_param_frames_binary;
use super::defaults::{
    resolve_extra_curve_default_value, resolve_extra_curve_frame_pair,
    resolve_param_reference_kind, resolve_param_reference_value_with_timeline,
    resolve_static_param_default_value,
};
use crate::editor::ParamHost;
use crate::sync::MutexExt;

/// Legacy GUI read entry; stride, binary and default-value semantics match in both run modes.
pub fn get_param_frames(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    frame_count: u32,
    stride: Option<u32>,
    binary: Option<bool>,
    with_sentinel: Option<bool>,
) -> crate::models::ParamFramesPayload {
    if let Some(result) = state.read_authority_frames(
        &track_id,
        &param,
        start_frame,
        frame_count,
        stride,
        with_sentinel,
        binary,
    ) {
        return match result {
            Ok(payload) => payload,
            Err(_error) => crate::models::ParamFramesPayload {
                ok: false,
                root_track_id: String::new(),
                param: param.clone(),
                frame_period_ms: 5.0,
                start_frame,
                orig: Vec::new(),
                edit: Vec::new(),
                edited: Vec::new(),
                authority_revision: state.authority_revision(),
                baseline_revision: 0,
                geometry_revision: 0,
                geometry_signature: None,
                binary: None,
                reference_kind: resolve_param_reference_kind(&param),
                analysis_pending: None,
                orig_state: None,
                analysis_progress: None,
                pitch_edit_user_modified: None,
                pitch_edit_backend_available: None,
                edit_sentinel: None,
                dyn_orig_key: None,
                truncated: false,
            },
        };
    }
    // A probe, not a warning: it answers "which span did the UI just fetch" and is a
    // development readout, so it logs at DEBUG; the `probes_enabled` switch stays.
    if crate::log_policy::probes_enabled() {
        log::debug!(
            "get_param_frames(track_id={}, param={}, start_frame={}, frame_count={}, stride={:?} binary={:?})",
            track_id, param, start_frame, frame_count, stride, binary
        );
    }
    // Binary mode: orig/edit return as one Base64 blob instead of number[] in JSON.
    let binary = binary.unwrap_or(false);
    let (
        root,
        fp,
        entry,
        compose_enabled,
        pitch_algo,
        param_reference_value,
        param_kind,
        param_frame_target,
        authority_revision,
        geometry_signature,
    ) = {
        let mut tl = state.timeline().lock_or_recover();

        let root = match tl.resolve_root_track_id(&track_id) {
            Some(id) => id,
            None => {
                return crate::models::ParamFramesPayload {
                    ok: false,
                    root_track_id: "".to_string(),
                    param,
                    frame_period_ms: tl.frame_period_ms(),
                    start_frame,
                    orig: vec![],
                    edit: vec![],
                    edited: vec![],
                    authority_revision: state.authority_revision(),
                    baseline_revision: 0,
                    geometry_revision: 0,
                    geometry_signature: None,
                    binary: None,
                    reference_kind: resolve_param_reference_kind("pitch"),
                    analysis_pending: None,
                    orig_state: None,
                    analysis_progress: None,
                    pitch_edit_user_modified: None,
                    pitch_edit_backend_available: None,
                    edit_sentinel: None,
                    dyn_orig_key: None,
                    truncated: false,
                }
            }
        };

        tl.ensure_params_for_root(&root);
        let fp = tl.frame_period_ms();
        // Bound for the output frame count (see the count clamp below); the curve is built to it.
        let param_frame_target = tl.target_param_frames(fp);

        let track = tl.tracks.iter().find(|t| t.id == root);
        let compose_enabled = track.map(|t| t.compose_enabled).unwrap_or(false);
        let pitch_algo = track
            .map(|t| t.pitch_analysis_algo.clone())
            .unwrap_or_default();
        let kind = crate::state::SynthPipelineKind::from_track_algo(&pitch_algo);

        let entry = tl
            .params_by_root_track
            .get(&root)
            .cloned()
            .unwrap_or_default();

        let param_reference_value = resolve_param_reference_value_with_timeline(&tl, kind, &param);

        let authority_revision = state.authority_revision();
        let geometry_signature = crate::pitch_analysis::build_root_pitch_layout_key(&tl, &root);
        (
            root,
            fp,
            entry,
            compose_enabled,
            pitch_algo,
            param_reference_value,
            kind,
            param_frame_target,
            authority_revision,
            geometry_signature,
        )
    };

    let mut pitch_edit_user_modified = (param == "pitch").then_some(entry.pitch_edit_user_modified);

    let pitch_edit_backend_available = if param == "pitch" {
        let algo = crate::pitch_editing::PitchEditAlgorithm::from_track_algo(&pitch_algo);
        let available = match algo {
            crate::pitch_editing::PitchEditAlgorithm::WorldVocoder => {
                crate::world_vocoder::is_available()
            }
            crate::pitch_editing::PitchEditAlgorithm::NsfHifiganOnnx => {
                crate::nsf_hifigan_onnx::is_available()
            }
            #[cfg(feature = "vslib")]
            crate::pitch_editing::PitchEditAlgorithm::VocalShifterVslib => true,
            crate::pitch_editing::PitchEditAlgorithm::Bypass => true,
        };
        Some(available)
    } else {
        None
    };

    if param == "pitch" && !compose_enabled {
        return crate::models::ParamFramesPayload {
            ok: true,
            root_track_id: root,
            param,
            frame_period_ms: fp,
            start_frame,
            orig: vec![],
            edit: vec![],
            edited: vec![],
            authority_revision: state.authority_revision(),
            baseline_revision: 0,
            geometry_revision: 0,
            geometry_signature: None,
            binary: None,
            reference_kind: resolve_param_reference_kind("pitch"),
            analysis_pending: None,
            orig_state: None,
            analysis_progress: None,
            pitch_edit_user_modified,
            pitch_edit_backend_available,
            edit_sentinel: None,
            dyn_orig_key: None,
            truncated: false,
        };
    }

    // Schedule pitch_orig analysis in background; return current cached curve immediately.
    let analysis_pending = if param == "pitch" {
        Some(crate::pitch_analysis::maybe_schedule_pitch_orig(
            state.timeline(),
            &root,
        ))
    } else {
        None
    };

    // Dynamics: assemble the original-level baseline into state first (the sync path reads only
    // the computed per-clip cache), then read as an ordinary extra curve (a copy, since the curve
    // must be re-read). Asking for dyn means the dynamics panel shows this track group, so this
    // registers that state to compute the original level in the background even before the user
    // draws (dashed baseline and dB waveform need it), independent of `compose_enabled`:
    // dynamics is a mix-level parameter.
    let dyn_analysis_pending = if param == "dyn" {
        if let Ok(mut roots) = crate::pitch_analysis::clip_jobs::dyn_panel_open_roots().lock() {
            roots.insert(root.clone());
        }
        Some(crate::pitch_analysis::maybe_schedule_dyn_orig(
            state.timeline(),
            &root,
            crate::gain::GainScope::AppOwned,
        ))
    } else {
        None
    };
    // Re-read pitch: scheduling rewrites this root's original-line state synchronously (a partial
    // hit marks Stale, a full hit marks Ready), so the earlier `entry` snapshot would report
    // "just went stale" as "still fresh". Curves are unaffected, only the state's source changes.
    let (entry, param_reference_value) = if param == "dyn" || param == "pitch" {
        let tl = state.timeline().lock_or_recover();
        let e = tl
            .params_by_root_track
            .get(&root)
            .cloned()
            .unwrap_or_default();
        (e, param_reference_value)
    } else {
        (entry, param_reference_value)
    };
    if param == "pitch" {
        pitch_edit_user_modified = Some(entry.pitch_edit_user_modified);
    }

    let start = start_frame as usize;
    // frame_count comes from the UI (u32): a huge value would make the three output Vecs
    // preallocate and fill per frame (u32::MAX ~ 50 GB, allocation failure aborts the process).
    // Reads beyond the project frame count still return defaults (the length is not cut); a legal
    // request covers at most "whole project +- edge smoothing", so a fixed margin past the target
    // is the preallocation bound: legal windows match the old result frame for frame.
    const PARAM_FRAMES_HEADROOM: usize = 1 << 20;
    let requested = (frame_count as usize).max(1);
    let count = requested.min(param_frame_target.saturating_add(PARAM_FRAMES_HEADROOM));
    // Truncation must announce itself (see `ParamFramesPayload::truncated`): otherwise the
    // frontend cannot tell "server truncated" from "this span has no data".
    let truncated = count < requested;
    if truncated {
        // Leave a trace: truncation is the cap against malformed `frame_count` and normal reads
        // never hit it; when it does, it is the only clue to "why this span is not fully drawn".
        crate::log_limiter::emit_limited_key(
            log::Level::Warn,
            "params.frames-truncated",
            format_args!(
                "get_param_frames: requested {requested} frame(s) for param={param} but the \
                 server cap returned {count}; the caller should shrink the window or raise the stride"
            ),
        );
    }
    let step = (stride.unwrap_or(1).max(1)) as usize;

    let mut orig = Vec::with_capacity(count);
    let mut edit = Vec::with_capacity(count);
    // dyn's "unset" bitmap (filled only with `with_sentinel`; None for other parameters).
    let mut edit_sentinel: Option<Vec<bool>> = None;
    let mut edited: Vec<bool> = Vec::with_capacity(count);

    match param.as_str() {
        "pitch" => {
            for i in 0..count {
                let idx = start.saturating_add(i.saturating_mul(step));
                let o = entry.pitch_orig.get(idx).copied().unwrap_or(0.0);
                let e_raw = entry.pitch_edit.get(idx).copied().unwrap_or(0.0);
                // Treat 0 as "unset" and fall back to orig.
                let e = if e_raw == 0.0 && o != 0.0 { o } else { e_raw };
                orig.push(o);
                edit.push(e);
            }
        }
        "tension" => {
            let reference_value = param_reference_value;
            for i in 0..count {
                let idx = start.saturating_add(i.saturating_mul(step));
                let e = entry
                    .tension_edit
                    .get(idx)
                    .copied()
                    .unwrap_or(reference_value);
                orig.push(reference_value);
                edit.push(e);
            }
        }
        "dyn" => {
            // DYN: `orig` = original level baseline (dashed), `edit` = the user's target level.
            // The `DYN_FOLLOW_ORIG` (-1) sentinel in the curve is resolved to the real baseline
            // value at the exit, so the frontend never sees negatives and draws / smooths /
            // quantizes it like an ordinary 0..4 curve. Frames no clip covers have no sound, so
            // both land at 0 (see `common_params::DYN_NO_CONTENT_LEVEL`); same while analysis is
            // not ready. Sentinel bitmap: batch operations (smooth / quantize / average / drag
            // commit / copy-paste) read-transform-write back, and without sentinel information
            // unset frames would be materialized as explicit baseline values (loudness drifts
            // on re-analysis). With `with_sentinel` the caller gets a per-frame "is unset" bitmap
            // and writes sentinel frames back as the sentinel (pitch's 0 sentinel does the same).
            let orig_curve = entry.dyn_orig.as_slice();
            let user_curve = entry.extra_curves.get("dyn").map(|v| v.as_slice());
            let want_sentinel = with_sentinel.unwrap_or(false);
            let mut sentinels: Vec<bool> = Vec::new();
            for i in 0..count {
                let idx = start.saturating_add(i.saturating_mul(step));
                let baseline = crate::renderer::common_params::dyn_orig_level_at(orig_curve, idx);
                let user = user_curve.and_then(|c| c.get(idx)).copied();
                // The "unset" bitmap shares its source with the target-level resolution (single
                // judgment: `common_params::dyn_frame_is_unset`); diverging would make write-back
                // materialize unset frames into explicit target levels.
                if want_sentinel {
                    sentinels.push(crate::renderer::common_params::dyn_frame_is_unset(user));
                }
                orig.push(baseline);
                edit.push(crate::renderer::common_params::dyn_resolved_target_at(
                    user, baseline,
                ));
            }
            if want_sentinel {
                edit_sentinel = Some(sentinels);
            }
        }
        _ => {
            // Extra automation curve: dashed orig should stay at the processor default,
            // while solid edit reflects the user-authored curve.
            let curve = entry.extra_curves.get(&param).map(|v| v.as_slice());
            let default_value = param_reference_value;
            for i in 0..count {
                let idx = start.saturating_add(i.saturating_mul(step));
                let (o, e) = resolve_extra_curve_frame_pair(curve, default_value, idx);
                orig.push(o);
                edit.push(e);
            }
        }
    }

    // Explicit edit bitmap, judged from the same source as the value: pitch uses the 0 sentinel,
    // dyn -1, extra the parameter default; never inferred from orig/edit differences (that would
    // materialize the original).
    edited.clear();
    for i in 0..count {
        let idx = start.saturating_add(i.saturating_mul(step));
        let is_edited = match param.as_str() {
            "pitch" => entry.pitch_edit.get(idx).copied().is_some_and(|v| v != 0.0),
            "tension" => entry
                .tension_edit
                .get(idx)
                .copied()
                .is_some_and(|v| v != 0.0),
            "dyn" => entry
                .extra_curves
                .get("dyn")
                .and_then(|curve| curve.get(idx))
                .is_some_and(|v| *v >= 0.0 && v.is_finite()),
            _ => entry
                .extra_curves
                .get(&param)
                .and_then(|curve| curve.get(idx))
                .is_some_and(|v| {
                    crate::editor::param_authority::is_edited_value(
                        &crate::editor::param_authority::canonical_param_key(&param),
                        *v,
                        resolve_extra_curve_default_value(param_kind, &param),
                    )
                }),
        };
        edited.push(is_edited);
    }

    // dyn's analysis-pending flag shares the `analysis_pending` field with pitch (the frontend
    // only cares whether the parameter is still being analyzed in the background).
    let analysis_pending = analysis_pending.or(dyn_analysis_pending);

    crate::models::ParamFramesPayload {
        ok: true,
        root_track_id: root.clone(),
        param: param.clone(),
        frame_period_ms: fp,
        start_frame,
        binary: binary.then(|| encode_param_frames_binary(&orig, &edit, &edited)),
        orig: if binary { Vec::new() } else { orig.clone() },
        edit: if binary { Vec::new() } else { edit.clone() },
        edited: if binary { Vec::new() } else { edited },
        authority_revision,
        baseline_revision: 0,
        geometry_revision: 0,
        geometry_signature: Some(geometry_signature.clone()),
        reference_kind: resolve_param_reference_kind(&param),
        analysis_pending,
        // The tri-state is derived at the read boundary (see `crate::editor::pitch_ledger`) from
        // (curve, content key, layout key, current layout); `geometry_signature` is the current
        // layout key, the same value `baseline_for` compares.
        orig_state: (param == "pitch")
            .then(|| crate::editor::pitch_ledger::state_of(&entry, &geometry_signature).into()),
        analysis_progress: None,
        pitch_edit_user_modified,
        pitch_edit_backend_available,
        edit_sentinel,
        // Provenance key: None except for dyn (other parameters' orig is not geometry-derived).
        // Uses `dyn_orig_source_key` (written on every assembly) rather than `dyn_orig_key`
        // (written only on a full hit); `entry` is the re-cloned copy after
        // maybe_schedule_dyn_orig, so this key matches the `dyn_orig` read above.
        dyn_orig_key: if param == "dyn" {
            entry.dyn_orig_source_key.clone()
        } else {
            None
        },
        truncated,
    }
}

/// Reads track static parameters; missing values use the existing renderer descriptor defaults.
pub fn get_static_param(
    state: &impl ParamHost,
    track_id: String,
    param: String,
) -> crate::models::StaticParamValuePayload {
    let mut tl = state.timeline().lock_or_recover();

    let root = match tl.resolve_root_track_id(&track_id) {
        Some(id) => id,
        None => {
            return crate::models::StaticParamValuePayload {
                ok: false,
                root_track_id: String::new(),
                param,
                value: 0.0,
            }
        }
    };

    tl.ensure_params_for_root(&root);
    let kind = tl
        .tracks
        .iter()
        .find(|track| track.id == root)
        .map(|track| crate::state::SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo))
        .unwrap_or(crate::state::SynthPipelineKind::WorldVocoder);
    let value = tl
        .params_by_root_track
        .get(&root)
        .and_then(|entry| entry.extra_params.get(&param).copied())
        .unwrap_or_else(|| resolve_static_param_default_value(kind, &param));

    crate::models::StaticParamValuePayload {
        ok: true,
        root_track_id: root.clone(),
        param,
        value,
    }
}

#[cfg(test)]
mod frames_matrix_tests;

#[cfg(test)]
mod stride_contract_tests;
