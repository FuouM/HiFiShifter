//! Parameter commands: checkpoint controls undo, and a successful write must still record
//! project dirty.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/params.md
use super::{ConvertRange, ParamEditIntent, ParamHost};
use crate::sync::MutexExt;

// ===================== param curves =====================

const CHILD_PITCH_OFFSET_CENTS_PREFIX: &str = "child_pitch_offset_cents@";
const CHILD_PITCH_OFFSET_DEGREES_PREFIX: &str = "child_pitch_offset_degrees@";
const CHILD_FORMANT_OFFSET_CENTS_PREFIX: &str = "child_formant_offset_cents@";
const CHILD_PITCH_OFFSET_CENTS_DEFAULT: f32 = 0.0;
const CHILD_PITCH_OFFSET_DEGREES_INTERNAL_DEFAULT: f32 = 0.0;
const CHILD_FORMANT_OFFSET_CENTS_DEFAULT: f32 = 0.0;
const CHILD_FORMANT_OFFSET_CENTS_RANGE: (f32, f32) = (-2400.0, 2400.0);

#[derive(Clone, Copy)]
enum ChildPitchOffsetParamMode {
    Cents,
    Degrees,
    Formant,
}

#[derive(Clone, Copy)]
struct ChildPitchOffsetParamSpec<'a> {
    mode: ChildPitchOffsetParamMode,
    track_id: &'a str,
}

fn parse_child_pitch_offset_param(param: &str) -> Option<ChildPitchOffsetParamSpec<'_>> {
    if let Some(track_id) = param.strip_prefix(CHILD_PITCH_OFFSET_CENTS_PREFIX) {
        if !track_id.is_empty() {
            return Some(ChildPitchOffsetParamSpec {
                mode: ChildPitchOffsetParamMode::Cents,
                track_id,
            });
        }
    }
    if let Some(track_id) = param.strip_prefix(CHILD_PITCH_OFFSET_DEGREES_PREFIX) {
        if !track_id.is_empty() {
            return Some(ChildPitchOffsetParamSpec {
                mode: ChildPitchOffsetParamMode::Degrees,
                track_id,
            });
        }
    }
    if let Some(track_id) = param.strip_prefix(CHILD_FORMANT_OFFSET_CENTS_PREFIX) {
        if !track_id.is_empty() {
            return Some(ChildPitchOffsetParamSpec {
                mode: ChildPitchOffsetParamMode::Formant,
                track_id,
            });
        }
    }
    None
}

fn resolve_child_pitch_offset_curve_default_value(
    timeline: &crate::state::TimelineState,
    param: &str,
) -> Option<f32> {
    let spec = parse_child_pitch_offset_param(param)?;
    let track = timeline
        .tracks
        .iter()
        .find(|track| track.id == spec.track_id)?;
    track.parent_id.as_ref()?;

    match spec.mode {
        ChildPitchOffsetParamMode::Cents => Some(CHILD_PITCH_OFFSET_CENTS_DEFAULT),
        ChildPitchOffsetParamMode::Degrees => Some(CHILD_PITCH_OFFSET_DEGREES_INTERNAL_DEFAULT),
        ChildPitchOffsetParamMode::Formant => Some(CHILD_FORMANT_OFFSET_CENTS_DEFAULT),
    }
}

fn invalidate_rendered_clip_caches_for_child_track(
    timeline: &crate::state::TimelineState,
    child_track_id: &str,
) {
    let clip_ids: Vec<String> = timeline
        .clips
        .iter()
        .filter(|clip| clip.track_id == child_track_id)
        .map(|clip| clip.id.clone())
        .collect();

    if clip_ids.is_empty() {
        return;
    }

    {
        let mut cache = crate::synth_clip_cache::global_rendered_clip_cache().lock_or_recover();
        for clip_id in &clip_ids {
            cache.invalidate(clip_id);
        }
    }
    {
        let mut noise_cache =
            crate::synth_clip_cache::global_breath_noise_cache().lock_or_recover();
        for clip_id in &clip_ids {
            noise_cache.invalidate(clip_id);
        }
    }
    for clip_id in &clip_ids {
        crate::synth_clip_cache::remove_pending_rendered_key(clip_id);
    }
}

pub fn resolve_extra_curve_default_value(
    kind: crate::state::SynthPipelineKind,
    param: &str,
) -> f32 {
    crate::renderer::automation_curve_default_value(kind, param).unwrap_or(0.0)
}

/// What to fill when a parameter has "no data" (range fill, shift padding, out-of-range frames
/// requested by the frontend). It differs from `resolve_extra_curve_default_value` only for
/// `dyn`; see `common_params::automation_curve_pad_value`.
fn resolve_extra_curve_pad_value(kind: crate::state::SynthPipelineKind, param: &str) -> f32 {
    crate::renderer::common_params::automation_curve_pad_value(kind, param)
}

fn resolve_param_reference_value(kind: crate::state::SynthPipelineKind, param: &str) -> f32 {
    match param {
        "pitch" => 0.0,
        "tension" => 0.0,
        // Write-path reference value = pad value: for `dyn` the "follow original" sentinel (-1),
        // not the descriptor default 1.0 (which would read no-data frames as "flatten to
        // reference").
        _ => resolve_extra_curve_pad_value(kind, param),
    }
}

fn resolve_param_reference_value_with_timeline(
    timeline: &crate::state::TimelineState,
    kind: crate::state::SynthPipelineKind,
    param: &str,
) -> f32 {
    resolve_child_pitch_offset_curve_default_value(timeline, param)
        .unwrap_or_else(|| resolve_param_reference_value(kind, param))
}

fn resolve_param_reference_kind(param: &str) -> crate::models::ParamReferenceKind {
    match param {
        "pitch" | "dyn" => crate::models::ParamReferenceKind::SourceCurve,
        _ => crate::models::ParamReferenceKind::DefaultValue,
    }
}

fn resolve_extra_curve_frame_pair(
    curve: Option<&[f32]>,
    default_value: f32,
    idx: usize,
) -> (f32, f32) {
    let edit_value = curve
        .and_then(|values| values.get(idx))
        .copied()
        .unwrap_or(default_value);
    (default_value, edit_value)
}

fn resolve_static_param_default_value(kind: crate::state::SynthPipelineKind, param: &str) -> f64 {
    crate::renderer::static_enum_default_value(kind, param)
        .map(|value| value as f64)
        .unwrap_or(0.0)
}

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
/// PFB2 encoding entry reused by the plugin authority path.
pub fn encode_pfb2(orig: &[f32], edit: &[f32], edited: &[bool]) -> String {
    encode_param_frames_binary(orig, edit, edited)
}

/// Encodes the orig/edit f32 curves as Base64 binary, little-endian:
/// `[Header 16B: "PFB2"+count+flags+reserved][orig][edit][edited u8]`. The layout is planar
/// (all of orig, then all of edit), so the frontend can build zero-copy
/// `new Float32Array(buffer, offset, count)` views. It pairs with the frontend
/// `paramFramesBinaryCodec.ts`: change one side only together with the other.
pub fn encode_param_frames_binary(orig: &[f32], edit: &[f32], edited: &[bool]) -> String {
    use base64::Engine as _;

    debug_assert_eq!(orig.len(), edit.len(), "orig/edit length mismatch");
    debug_assert_eq!(orig.len(), edited.len(), "orig/edited length mismatch");
    let count = orig.len().min(edit.len()).min(edited.len());
    let orig = &orig[..count];
    let edit = &edit[..count];
    let edited = &edited[..count];

    let mut bytes = Vec::with_capacity(16 + count * 9);
    bytes.extend_from_slice(b"PFB2");
    bytes.extend_from_slice(&(count as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    for v in orig {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    for v in edit {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    for flag in edited {
        bytes.push(u8::from(*flag));
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Writes parameter frames (legacy app entry; the explicit-bitmap entry is below).
pub fn set_param_frames(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    values: Vec<f32>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    set_param_frames_with_present(
        state,
        track_id,
        param,
        start_frame,
        values,
        None,
        checkpoint,
    )
}

/// Writes parameter frames: `present` is the explicit edit bitmap; the plugin authority path
/// honors only it and never diffs whole arrays.
pub fn set_param_frames_with_present(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    values: Vec<f32>,
    present: Option<Vec<bool>>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let do_checkpoint = checkpoint.unwrap_or(true);
    if let Some(result) = state.write_authority_frames(
        &track_id,
        &param,
        start_frame,
        &values,
        present.as_deref(),
        do_checkpoint,
    ) {
        return match result {
            Ok(value) => value,
            Err(error) => serde_json::json!({"ok": false, "error": error}),
        };
    }
    set_param_frames_legacy_body(
        state,
        track_id,
        param,
        start_frame,
        values,
        present.as_deref(),
        checkpoint,
    )
}

/// Array-write body of the legacy app; the plugin authority path has already returned before it.
fn set_param_frames_legacy_body(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    values: Vec<f32>,
    present: Option<&[bool]>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let mut tl = state.timeline().lock_or_recover();
    let do_checkpoint = checkpoint.unwrap_or(true);
    if do_checkpoint {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamCurve);
    }

    let Some(root) = tl.resolve_root_track_id(&track_id) else {
        return serde_json::json!({"ok": false});
    };
    tl.ensure_params_for_root(&root);
    let kind = tl
        .tracks
        .iter()
        .find(|track| track.id == root)
        .map(|track| crate::state::SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo))
        .unwrap_or(crate::state::SynthPipelineKind::WorldVocoder);
    let param_reference_value = resolve_param_reference_value_with_timeline(&tl, kind, &param);

    let Some(entry) = tl.params_by_root_track.get_mut(&root) else {
        return serde_json::json!({"ok": false, "error": "params missing"});
    };

    // For extra_curves we need separate handling; batch into known vs extra below.
    let is_extra_curve = !matches!(param.as_str(), "pitch" | "tension");
    if is_extra_curve {
        // Ensure the curve vector exists and is long enough.
        let curve = entry
            .extra_curves
            .entry(param.clone())
            .or_insert_with(Vec::new);
        let needed = start_frame as usize + values.len();
        let default_value = param_reference_value;
        if curve.len() < needed {
            curve.resize(needed, default_value);
        }
    }

    let dst = match param.as_str() {
        "pitch" => &mut entry.pitch_edit,
        "tension" => &mut entry.tension_edit,
        _ => {
            // Invariant: the ensure above guarantees extra_curves[&param] exists.
            entry
                .extra_curves
                .get_mut(&param)
                .expect("invariant: the extra-curves entry was ensured above")
        }
    };

    let debug = crate::log_policy::probes_enabled();
    let extra_curve_default = if is_extra_curve {
        param_reference_value
    } else {
        0.0
    };

    let start = start_frame as usize;
    let mut written = 0usize;
    let mut non_finite = 0usize;
    let mut clamped = 0usize;
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    let mut max_delta = 0.0f32;
    let mut prev_v: Option<f32> = None;
    for (i, v) in values.into_iter().enumerate() {
        let idx = start.saturating_add(i);
        if idx >= dst.len() {
            break;
        }

        let present_frame = present.is_none_or(|mask| mask.get(i).copied().unwrap_or(false));
        let mut v = if !present_frame {
            // present=false means "no user target on this frame": pitch/tension return to 0,
            // dyn / extra return to their default sentinels. Never materialize old values or
            // baseline.
            if is_extra_curve {
                if param == "dyn" {
                    crate::renderer::common_params::DYN_FOLLOW_ORIG
                } else {
                    extra_curve_default
                }
            } else {
                0.0
            }
        } else if v.is_finite() {
            v
        } else {
            non_finite += 1;
            if is_extra_curve {
                extra_curve_default
            } else {
                0.0
            }
        };

        if let Some(spec) = parse_child_pitch_offset_param(&param) {
            if matches!(spec.mode, ChildPitchOffsetParamMode::Formant) {
                let vv = v.clamp(
                    CHILD_FORMANT_OFFSET_CENTS_RANGE.0,
                    CHILD_FORMANT_OFFSET_CENTS_RANGE.1,
                );
                if vv != v {
                    clamped += 1;
                }
                v = vv;
            }
        }

        match param.as_str() {
            "pitch" => {
                // MIDI pitch. Keep 0 as "unset"; otherwise clamp into a reasonable range.
                if v != 0.0 {
                    let vv = v.clamp(1.0, 127.0);
                    if vv != v {
                        clamped += 1;
                    }
                    v = vv;
                }
            }
            "tension" => {
                // Tension is a UI parameter in [-100, 100].
                let vv = v.clamp(-100.0, 100.0);
                if vv != v {
                    clamped += 1;
                }
                v = vv;
            }
            "volume" | "hifigan_volume" => {
                // Volume: multiplicative gain clamped to the descriptor range 0..2 (+-6 dB);
                // negative values are meaningless and clamp to 0 (full mute).
                let vv = v.clamp(0.0, 2.0);
                if vv != v {
                    clamped += 1;
                }
                v = vv;
            }
            "dyn" => {
                // Dyn: a positive value is the target level (0..1 ratio, see the range notes of
                // common_params::DYN_PARAM); any negative value converges to the "follow
                // original" sentinel (the frontend must not write intermediate values like -0.7).
                // The upper bound must match the descriptor range (0..1) exactly: the write path
                // once clamped to 2.0 on its own, so the frontend could draw targets above 1.0
                // while descriptor, conversion and axis all use 0..1. The descriptor is the only
                // source of the bound; read it from there.
                let vv = if v < 0.0 {
                    crate::renderer::common_params::DYN_FOLLOW_ORIG
                } else {
                    v.clamp(0.0, crate::renderer::common_params::DYN_VALUE_MAX)
                };
                if vv != v {
                    clamped += 1;
                }
                v = vv;
            }
            _ => {}
        }

        min_v = min_v.min(v);
        max_v = max_v.max(v);
        if let Some(p) = prev_v {
            max_delta = max_delta.max((v - p).abs());
        }
        prev_v = Some(v);

        dst[idx] = v;
        written += 1;
    }

    if debug {
        // This helps diagnose whether the frontend is sending invalid / extreme curves.
        log::warn!(
            "set_param_frames(param={param}, start_frame={start_frame}, len={}): non_finite={non_finite} clamped={clamped} min={min_v:.3} max={max_v:.3} max_delta={max_delta:.3}",
            written
        );
    }

    if param == "pitch" {
        entry.pitch_edit_user_modified = entry.pitch_edit.iter().any(|value| *value > 0.0);
    }

    // checkpoint only decides undo; chunk tails / async smoothing must re-mark dirty inside the
    // lock.
    state.mark_dirty();

    // Writing dyn may have just satisfied the baseline's assembly precondition (first dyn line):
    // trigger assembly/scheduling so the user hears the right result, not the 1.0 placeholder.
    let dyn_touched = param == "dyn";
    let root_for_dyn = root.clone();

    if let Some(spec) = parse_child_pitch_offset_param(&param) {
        invalidate_rendered_clip_caches_for_child_track(&tl, spec.track_id);
    }

    state.note_param_edit(ParamEditIntent::SetFrames {
        track_id: root.clone(),
        param: param.clone(),
        start_frame: start_frame as usize,
        frame_count: written,
    });
    // Ensure realtime playback reflects edits immediately.
    state.publish_timeline(tl.clone());

    // Release the timeline lock above before calling the path below, which locks AGAIN.
    // `std::sync::Mutex` is not reentrant: `entry` borrows from `tl`, so the guard lives until
    // return, and `maybe_schedule_dyn_orig` takes `state.timeline().lock()` internally. Calling it
    // while holding the guard would self-deadlock (the user sees "crash after drawing a dyn line").
    // That is why it is called outside the lock rather than passing root in.
    drop(tl);

    if dyn_touched {
        let _ = crate::pitch_analysis::maybe_schedule_dyn_orig(
            state.timeline(),
            &root_for_dyn,
            crate::gain::GainScope::AppOwned,
        );
    }

    serde_json::json!({"ok": true})
}

/// Restores parameters to original or default values; a non-checkpoint tail also keeps the
/// in-lock ordering with the commit that clears dirty.
pub fn restore_param_frames(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    start_frame: u32,
    frame_count: u32,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let do_checkpoint = checkpoint.unwrap_or(true);
    if let Some(result) =
        state.restore_authority_frames(&track_id, &param, start_frame, frame_count, do_checkpoint)
    {
        return match result {
            Ok(value) => value,
            Err(error) => serde_json::json!({"ok": false, "error": error}),
        };
    }
    let mut tl = state.timeline().lock_or_recover();
    let do_checkpoint = checkpoint.unwrap_or(true);
    if do_checkpoint {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamRestore);
    }

    let Some(root) = tl.resolve_root_track_id(&track_id) else {
        return serde_json::json!({"ok": false});
    };
    tl.ensure_params_for_root(&root);
    let kind = tl
        .tracks
        .iter()
        .find(|track| track.id == root)
        .map(|track| crate::state::SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo))
        .unwrap_or(crate::state::SynthPipelineKind::WorldVocoder);
    let param_reference_value = resolve_param_reference_value_with_timeline(&tl, kind, &param);
    let Some(entry) = tl.params_by_root_track.get_mut(&root) else {
        return serde_json::json!({"ok": false, "error": "params missing"});
    };

    let start = start_frame as usize;
    let count = (frame_count as usize).max(1);

    match param.as_str() {
        "pitch" => {
            // Without an original value there is nothing to initialize to: writing 0 would zero
            // the whole line. Keep the current value until the baseline arrives.
            if entry.pitch_orig.is_empty() {
                return serde_json::json!({"ok": true, "pending": true});
            }
            for i in 0..count {
                let idx = start.saturating_add(i);
                if idx >= entry.pitch_edit.len() {
                    break;
                }
                // "Initialize" = drop the explicit target, back to the 0 sentinel; readers fall
                // back to pitch_orig instead of writing baseline values into the edit layer.
                entry.pitch_edit[idx] = 0.0;
            }
            entry.pitch_edit_user_modified = entry.pitch_edit.iter().any(|value| *value > 0.0);
        }
        "tension" => {
            let reference_value = param_reference_value;
            for i in 0..count {
                let idx = start.saturating_add(i);
                if idx >= entry.tension_edit.len() {
                    break;
                }
                entry.tension_edit[idx] = reference_value;
            }
        }
        "dyn" => {
            // "Initialize" for dyn = back to the original (write the sentinel), not the descriptor
            // default 1.0, which would flatten to the reference level (a big loudness jump).
            let follow = crate::renderer::common_params::DYN_FOLLOW_ORIG;
            if let Some(curve) = entry.extra_curves.get_mut("dyn") {
                for i in 0..count {
                    let idx = start.saturating_add(i);
                    if idx >= curve.len() {
                        break;
                    }
                    curve[idx] = follow;
                }
            }
        }
        _ => {
            let default_value = param_reference_value;
            if let Some(curve) = entry.extra_curves.get_mut(&param) {
                for i in 0..count {
                    let idx = start.saturating_add(i);
                    if idx >= curve.len() {
                        break;
                    }
                    curve[idx] = default_value;
                }
            }
        }
    }

    if let Some(spec) = parse_child_pitch_offset_param(&param) {
        invalidate_rendered_clip_caches_for_child_track(&tl, spec.track_id);
    }

    state.note_param_edit(ParamEditIntent::RestoreFrames {
        track_id: root.clone(),
        param: param.clone(),
        start_frame: start_frame as usize,
        frame_count: frame_count as usize,
    });
    // Ensure realtime playback reflects edits immediately.
    state.publish_timeline(tl.clone());

    // A non-checkpoint restore may land after the ARA success response; do not reuse a cleared
    // dirty.
    state.mark_dirty();
    serde_json::json!({"ok": true})
}

// ===================== volume <-> dyn conversion (mix-level parameters) =====================

/// Conversion direction (command input).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MixConversionDirection {
    /// Volume to dyn.
    VolumeToDyn,
    /// Dyn to volume.
    DynToVolume,
}

/// Converts one frame between volume and dyn (pure; the single place correctness lives, tested
/// directly). The conversion compensates for the baseline so the effective gain is unchanged;
/// derivation, silence-floor rule and clamp asymmetry are in the design notes.
///
/// Parameters: `direction`; `volume_value` raw volume value (`None` = no data); `dyn_raw` raw dyn
/// value with the sentinel unresolved (`None` = no data); `baseline` the frame's original level
/// (`dyn_orig`, caller guarantees finite and > 0). Returns `(new_volume, new_dyn)`, both always
/// set (every selected frame is converted or reset to "no change"); the caller writes them as is.
fn convert_mix_frame_value(
    direction: MixConversionDirection,
    volume_value: Option<f32>,
    dyn_raw: Option<f32>,
    baseline: f32,
) -> (f32, f32) {
    let sentinel = crate::renderer::common_params::DYN_FOLLOW_ORIG;
    // Target-side ranges come from the descriptor (single source, see
    // common_params::DYN_VALUE_MAX).
    let dyn_max = crate::renderer::common_params::DYN_VALUE_MAX;
    let vol_max = 2.0_f32; // matches the volume descriptor range (0..2, +-6 dB)
    match direction {
        MixConversionDirection::VolumeToDyn => {
            // Volume resets to 1.0; dyn takes over (frames with data convert, frames without
            // express "follow original"). Inverse of `compute_dyn_gain(new_dyn, baseline) == v`:
            // above the floor it is exactly `v x baseline`; below it the gain formula's "no
            // content fade" would need an out-of-range target, so the approximation is kept and
            // the frame ends up quieter (safe direction; matches
            // `volume_to_dyn_is_effect_equivalent`).
            let new_dyn = match volume_value {
                Some(v) if v.is_finite() && baseline > 0.0 => (v * baseline).clamp(0.0, dyn_max),
                _ => sentinel,
            };
            (1.0, new_dyn)
        }
        MixConversionDirection::DynToVolume => {
            // Dyn returns to the sentinel (follow original); volume takes over.
            let new_volume = match dyn_raw {
                // Frames the user drew: take the frame's dynamic gain directly from
                // `compute_dyn_gain` (single source of truth) so gains stay equal frame by frame.
                Some(t) if t.is_finite() && t >= 0.0 => {
                    crate::renderer::common_params::compute_dyn_gain(t, baseline)
                        .clamp(0.0, vol_max)
                }
                // Sentinel / no-data frame: already "no change", so volume 1.0.
                _ => 1.0,
            };
            (new_volume, sentinel)
        }
    }
}

/// Conversion of one selection range (pure): applies [`convert_mix_frame_value`] per frame with
/// `(volume, dyn_raw, baseline)`. Frames with an out-of-range / invalid baseline (missing
/// `dyn_orig`, non-finite, <= 0) yield `None` and count into `skipped`; normally skipped is 0.
/// Skipping means "do not write", not "write a neutral value" (writing `volume=1.0` would
/// overwrite the user's volume). Returns `(volume_values, dyn_values, skipped)`, the first two of
/// length `count`, frame-aligned with the selection; the caller must not write `None` frames.
fn compute_mix_conversion_range(
    direction: MixConversionDirection,
    volume_curve: Option<&[f32]>,
    dyn_curve: Option<&[f32]>,
    dyn_orig: &[f32],
    start: usize,
    count: usize,
) -> (Vec<Option<f32>>, Vec<Option<f32>>, usize) {
    let mut volume_out = Vec::with_capacity(count);
    let mut dyn_out = Vec::with_capacity(count);
    let mut skipped = 0usize;
    for k in 0..count {
        let idx = start + k;
        let baseline = dyn_orig
            .get(idx)
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0);
        match baseline {
            Some(b) => {
                let volume_value = volume_curve.and_then(|c| c.get(idx)).copied();
                let dyn_raw = dyn_curve.and_then(|c| c.get(idx)).copied();
                let (v, d) = convert_mix_frame_value(direction, volume_value, dyn_raw, b);
                volume_out.push(Some(v));
                dyn_out.push(Some(d));
            }
            None => {
                skipped += 1;
                volume_out.push(None);
                dyn_out.push(None);
            }
        }
    }
    (volume_out, dyn_out, skipped)
}

/// Volume <-> dyn curve conversion command (one backend transaction). It must run in the backend
/// because equivalence needs the per-frame baseline, only the backend knows which frames have
/// volume data, and the conversion must be atomic (single lock, single undo point, single
/// snapshot commit; see the design notes). If `dyn_orig` is not ready it returns
/// `{ok:false, reason:"analysis_pending"}` and triggers background analysis; the frontend retries
/// after `dyn_orig_updated`. It never converts against the placeholder baseline (1.0).
pub fn convert_mix_param(
    state: &impl ParamHost,
    track_id: String,
    from: String,
    ranges: Vec<ConvertRange>,
) -> serde_json::Value {
    let direction = match from.as_str() {
        "volume" => MixConversionDirection::VolumeToDyn,
        "dyn" => MixConversionDirection::DynToVolume,
        _ => return serde_json::json!({"ok": false, "reason": "unsupported_param"}),
    };
    if ranges.is_empty() {
        return serde_json::json!({"ok": false, "reason": "empty_selection"});
    }

    let root = {
        let tl = state.timeline().lock_or_recover();
        match tl.resolve_root_track_id(&track_id) {
            Some(id) => id,
            None => return serde_json::json!({"ok": false, "reason": "no_root"}),
        }
    };

    // The baseline must be ready (key hit); otherwise schedule assembly and reject explicitly.
    let analysis_pending = crate::pitch_analysis::maybe_schedule_dyn_orig(
        state.timeline(),
        &root,
        crate::gain::GainScope::AppOwned,
    );
    if analysis_pending {
        return serde_json::json!({"ok": false, "reason": "analysis_pending"});
    }

    let mut tl = state.timeline().lock_or_recover();
    // Validate before checkpoint: the `params_missing` failure path leaves no empty undo step
    // (same convention as `set_clip_take_channel_mode`).
    if !tl.params_by_root_track.contains_key(&root) {
        return serde_json::json!({"ok": false, "reason": "params_missing"});
    }
    // One undo point for the whole batch: a single Ctrl+Z reverts conversion and reset together.
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamCurve);

    // `resize` targets start+count: bound a huge u32 input by the project frame count.
    let param_frame_target = tl.target_param_frames(tl.frame_period_ms());
    let Some(entry) = tl.params_by_root_track.get_mut(&root) else {
        return serde_json::json!({"ok": false, "reason": "params_missing"});
    };

    // volume curve: new key first, the old `hifigan_volume` is read-only legacy (never written).
    let volume_snapshot: Vec<f32> = entry
        .extra_curves
        .get("volume")
        .or_else(|| entry.extra_curves.get("hifigan_volume"))
        .cloned()
        .unwrap_or_default();
    let dyn_snapshot: Vec<f32> = entry
        .extra_curves
        .get(crate::renderer::common_params::DYN_PARAM_ID)
        .cloned()
        .unwrap_or_default();
    let dyn_orig_snapshot: Vec<f32> = entry.dyn_orig.clone();

    let mut converted_frames = 0usize;
    let mut skipped_frames = 0usize;
    let mut volume_writes: Vec<(usize, Vec<f32>)> = Vec::new();
    let mut dyn_writes: Vec<(usize, Vec<f32>)> = Vec::new();

    for range in &ranges {
        let start = range.start_frame as usize;
        // A valid selection stays inside the project; out-of-range / huge values truncate to the
        // project frame count so `resize(start+count)` and the loop do not expand to u32 scale.
        let count = (range.frame_count as usize)
            .max(1)
            .min(param_frame_target.saturating_sub(start));
        let (volume_values, dyn_values, skipped) = compute_mix_conversion_range(
            direction,
            if volume_snapshot.is_empty() {
                None
            } else {
                Some(volume_snapshot.as_slice())
            },
            if dyn_snapshot.is_empty() {
                None
            } else {
                Some(dyn_snapshot.as_slice())
            },
            &dyn_orig_snapshot,
            start,
            count,
        );
        skipped_frames += skipped;
        // Selection segments arrive ascending: adjacent/overlapping ones merge (later wins, as with
        // the frontend's multi-segment writes); disjoint ones stay separate, so gap frames are not
        // written. Frames with a missing baseline are skipped too (see
        // `merge_write_segment_skipping_gaps`).
        merge_write_segment_skipping_gaps(&mut volume_writes, start, &volume_values);
        merge_write_segment_skipping_gaps(&mut dyn_writes, start, &dyn_values);
        converted_frames += count - skipped;
    }

    // Write back: extend a short curve with that parameter's "no change" value (volume=1.0,
    // dyn=sentinel), never inventing a real action such as "flatten to reference level".
    for (start, values) in &volume_writes {
        let volume_curve = entry.extra_curves.entry("volume".to_string()).or_default();
        let needed = start + values.len();
        if volume_curve.len() < needed {
            volume_curve.resize(needed, 1.0);
        }
        for (k, v) in values.iter().enumerate() {
            volume_curve[start + k] = *v;
        }
    }
    for (start, values) in &dyn_writes {
        let dyn_curve = entry
            .extra_curves
            .entry(crate::renderer::common_params::DYN_PARAM_ID.to_string())
            .or_default();
        let needed = start + values.len();
        if dyn_curve.len() < needed {
            dyn_curve.resize(needed, crate::renderer::common_params::DYN_FOLLOW_ORIG);
        }
        for (k, v) in values.iter().enumerate() {
            dyn_curve[start + k] = *v;
        }
    }

    let root_for_dyn = root.clone();
    // Ensure realtime playback reflects the conversion immediately (single snapshot commit).
    state.publish_timeline(tl.clone());
    drop(tl);
    // The dyn curve may just have got its first non-sentinel value (volume -> dyn); as in
    // set_param_frames, assemble/schedule once outside the lock (a no-op when the baseline is
    // ready).
    let _ = crate::pitch_analysis::maybe_schedule_dyn_orig(
        state.timeline(),
        &root_for_dyn,
        crate::gain::GainScope::AppOwned,
    );

    serde_json::json!({
        "ok": true,
        "convertedFrames": converted_frames,
        "skippedFrames": skipped_frames,
    })
}

/// Merges one write into the write-window list: a segment adjacent to the last one
/// (start == old end) is concatenated, otherwise a new segment starts. Segments apply to the
/// curve in write order, so later wins on overlap. The caller guarantees ascending `start`;
/// selection segments are disjoint, so overlapping input does not occur.
fn merge_write_segment(writes: &mut Vec<(usize, Vec<f32>)>, start: usize, values: &[f32]) {
    if values.is_empty() {
        return;
    }
    if let Some(&(last_start, _)) = writes.last() {
        let last = &mut writes
            .last_mut()
            .expect("invariant: writes.last() was just matched non-empty")
            .1;
        let prev_end = last_start + last.len();
        if start == prev_end {
            last.extend_from_slice(values);
            return;
        }
    }
    writes.push((start, values.to_vec()));
}

/// Splits conversion output with skipped-frame holes into contiguous sub-segments: `None` frames
/// (missing baseline) are not written and keep their value; contiguous `Some` frames become one
/// segment for [`merge_write_segment`]. Sub-segments still arrive in ascending order, as its
/// call contract requires.
fn merge_write_segment_skipping_gaps(
    writes: &mut Vec<(usize, Vec<f32>)>,
    start: usize,
    values: &[Option<f32>],
) {
    let mut run_start = start;
    let mut run: Vec<f32> = Vec::new();
    for (k, value) in values.iter().enumerate() {
        match value {
            Some(v) => run.push(*v),
            None => {
                if !run.is_empty() {
                    merge_write_segment(writes, run_start, &run);
                    run.clear();
                }
                run_start = start + k + 1;
            }
        }
    }
    if !run.is_empty() {
        merge_write_segment(writes, run_start, &run);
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

/// Writes track static parameters; merged undo does not cancel the dirty accounting of this write.
pub fn set_static_param(
    state: &impl ParamHost,
    track_id: String,
    param: String,
    value: f64,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let mut tl = state.timeline().lock_or_recover();
    let do_checkpoint = checkpoint.unwrap_or(true);
    if do_checkpoint {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamStatic);
    }

    let Some(root) = tl.resolve_root_track_id(&track_id) else {
        return serde_json::json!({"ok": false});
    };
    tl.ensure_params_for_root(&root);

    let Some(entry) = tl.params_by_root_track.get_mut(&root) else {
        return serde_json::json!({"ok": false, "error": "params missing"});
    };

    entry.extra_params.insert(param, value);
    state.mark_dirty();
    state.publish_timeline(tl.clone());

    serde_json::json!({"ok": true})
}

/// "Lock parameter line": after a clip stretch, maps the parameter curves of the old range onto
/// the new range in one backend pass (pitch when user-edited, tension, and every existing
/// automation curve regardless of UI activation). By default it creates no separate undo
/// checkpoint: the curve mapping merges with the clip geometry change into one undo step; the
/// standalone checkpoint switch does not affect dirty accounting after a successful mapping.
pub fn stretch_track_linked_params(
    state: &impl ParamHost,
    track_id: String,
    mappings: Vec<crate::state::StretchLinkedRangeSec>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    let mut tl = state.timeline().lock_or_recover();
    if checkpoint.unwrap_or(false) {
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ParamStretch);
    }

    let Some(root) = tl.resolve_root_track_id(&track_id) else {
        return serde_json::json!({"ok": false});
    };
    tl.stretch_linked_params_in_root_range(&root, &mappings);
    state.mark_dirty();

    // Ensure realtime playback reflects edits immediately.
    state.publish_timeline(tl.clone());

    serde_json::json!({"ok": true})
}

#[cfg(test)]
mod mix_conversion_tests;

#[cfg(test)]
mod stride_contract_tests;
