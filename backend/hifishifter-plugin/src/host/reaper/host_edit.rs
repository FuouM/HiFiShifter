//! Pure planning and real host writes for the original GUI geometry commands; never edits the
//! actor's private timeline to fake REAPER success. Design notes:
//! docs/backend/hifishifter-plugin/host/reaper/host_edit.md
use super::{checked, HostClipTarget};
use crate::editor::session::EditorSession;
use crate::host::geometry::host_value_compatible;
use crate::render::extension::{ExtensionOwner, RenderDirtyReason};
use hifishifter_kernel::state::{Clip, ClipStatePatch, TimelineState};
use hifishifter_plugin_core::sync::{self, MutexExt, DOCUMENT_TRANSACTION};
use serde_json::Value;
use std::ffi::{c_void, CStr};
use std::sync::Arc;

/// Upper bound of the host `I_GROUPID` (0 is reserved for "ungrouped"). One shared constant: the
/// write side (this file) and the producer (`host_group_id_for` in `editor/webview.rs`) must agree.
pub(crate) const HOST_GROUP_ID_MAX: i32 = 2_000_000_000;

pub(crate) struct ClipEdit {
    pub native_id: String,
    pub source_track: String,
    pub destination_track: String,
    pub before: Clip,
    pub after: Clip,
    pub patch: ClipStatePatch,
    /// Per-take direction write-back for non-active takes. The active take is the bound take and
    /// goes through `patch.reversed`; only sibling takes need GUID addressing.
    pub take_direction: Option<TakeDirectionEdit>,
    /// Per-take channel-mode write-back for non-active takes (`I_CHANMODE` is a take property).
    pub take_channel_mode: Option<TakeChannelModeEdit>,
}

#[derive(Debug, Clone)]
pub(crate) struct TakeDirectionEdit {
    /// Kernel take id (with the GUI namespace prefix); used for receipt checking.
    pub take_id: String,
    /// Host take GUID (prefix stripped); used to locate the chunk rewrite and claim the pointer.
    pub take_guid: String,
    pub reversed: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct TakeChannelModeEdit {
    /// Kernel take id (with the GUI namespace prefix); used for receipt checking.
    pub take_id: String,
    pub take_guid: String,
    /// 0..=4, aligned with REAPER CHANMODE (same range as the clip-level `channelMode`).
    pub channel_mode: i32,
}
pub(crate) struct HostEditPlan {
    pub edits: Vec<ClipEdit>,
}

/// After the host setter, wait only for this exact clip's geometry readback; an old readable
/// timeline does not count as success.
#[derive(Debug)]
pub(crate) struct HostEditReceipt {
    clips: Vec<ClipReceipt>,
}

/// Receipt expectation of one clip: top-level fields plus (for per-take write-back) those of
/// sibling takes. The receipt answers two questions (does the host echo equal `after`:
/// `divergences`; which fields did the patch really write: `overlay`), which need separate lists.
#[derive(Debug)]
struct ClipReceipt {
    id: String,
    /// `(payload key, authoritative value after apply, whether this patch really wrote it)`
    fields: Vec<(&'static str, Value, bool)>,
    /// Per-take expectations keyed by kernel take id (same space as payload `takes[].id`).
    takes: Vec<(String, Vec<(&'static str, Value)>)>,
    /// Kernel snapshot for the three-layer gain reconciliation: `(clip_gain, gain, per-take
    /// gains)`. Kept because gain has two layers (item / take) plus the payload projection.
    gain_layers: (f32, f32, Vec<f32>),
}
impl HostEditPlan {
    /// Freezes this exact clip and the expected host geometry; fade widths, shape, curvature and S
    /// must all enter the completion gate (rationale: docs page, `HostEditReceipt::new`).
    pub(crate) fn receipt(&self, namespace: &str, fade_axes_v2: Option<bool>) -> HostEditReceipt {
        HostEditReceipt {
            clips: self
                .edits
                .iter()
                .map(|edit| {
                    let after = &edit.after;
                    // "Did the patch write this bit": only written bits may overlay the payload.
                    let moved = edit.source_track != edit.destination_track;
                    let mut fields = vec![
                        (
                            "start_sec",
                            serde_json::json!(after.start_sec),
                            edit.patch.start_sec.is_some(),
                        ),
                        (
                            "length_sec",
                            serde_json::json!(after.length_sec),
                            edit.patch.length_sec.is_some(),
                        ),
                        (
                            "source_start_sec",
                            serde_json::json!(after.source_start_sec()),
                            edit.patch.source_start_sec.is_some(),
                        ),
                        (
                            "playback_rate",
                            serde_json::json!(after.playback_rate()),
                            edit.patch.playback_rate.is_some(),
                        ),
                        (
                            "track_id",
                            serde_json::json!(format!("{namespace}{}", edit.destination_track)),
                            moved,
                        ),
                        // Both gain layers enter the gate and both use `after` (the clamped
                        // authoritative snapshot, not the request); see docs page.
                        (
                            "clip_gain",
                            serde_json::json!(after.clip_gain),
                            edit.patch.item_gain.is_some(),
                        ),
                        (
                            "gain",
                            serde_json::json!(after.gain()),
                            edit.patch.take_gain.is_some(),
                        ),
                        // Direction and looping enter the gate too: a patch changing only that
                        // bit would make `matches()` always true. Rule: every field a patch
                        // changes and the payload carries must enter the completion gate.
                        (
                            "reversed",
                            serde_json::json!(after.reversed()),
                            edit.patch.reversed.is_some(),
                        ),
                        (
                            "loop_enabled",
                            serde_json::json!(after.loop_enabled()),
                            edit.patch.loop_enabled.is_some(),
                        ),
                    ];
                    for (value, key) in [
                        (edit.patch.fade_in_sec, "fade_in_sec"),
                        (edit.patch.fade_out_sec, "fade_out_sec"),
                        (edit.patch.auto_fade_in_sec, "auto_fade_in_sec"),
                        (edit.patch.auto_fade_out_sec, "auto_fade_out_sec"),
                        (edit.patch.snap_offset_sec, "snap_offset_sec"),
                    ] {
                        if let Some(value) = value {
                            fields.push((key, serde_json::json!(value), true));
                        }
                    }
                    for (shape, dir, s, shape_key, dir_key, s_key) in [
                        (
                            edit.patch.fade_in_shape,
                            edit.patch.fade_in_dir,
                            edit.patch.fade_in_s,
                            "fade_in_shape",
                            "fade_in_dir",
                            "fade_in_s",
                        ),
                        (
                            edit.patch.fade_out_shape,
                            edit.patch.fade_out_dir,
                            edit.patch.fade_out_s,
                            "fade_out_shape",
                            "fade_out_dir",
                            "fade_out_s",
                        ),
                    ] {
                        if let Some(shape) = shape {
                            match fade_axes_v2 {
                                // Continuous axes: no writable shape number; the preset's curvature
                                // is written, and the payload `fade_*_dir` is the host's curvature.
                                Some(true) => {
                                    if let Some((curvature, preset_s)) =
                                        hifishifter_kernel::fade_axes::host_fade_preset_axes(shape)
                                    {
                                        fields.push((dir_key, serde_json::json!(curvature), true));
                                        // A shape preset carries its own S; an S in the patch wins
                                        // (same rule as the write block).
                                        fields.push((
                                            s_key,
                                            serde_json::json!(s.unwrap_or(preset_s)),
                                            true,
                                        ));
                                    }
                                }
                                // Old axes (or unreadable version): the shape number is writable
                                // and dir is written as is.
                                _ => {
                                    fields.push((shape_key, serde_json::json!(shape), true));
                                    if let Some(dir) = dir {
                                        fields.push((dir_key, serde_json::json!(dir), true));
                                    }
                                }
                            }
                            continue;
                        }
                        if let Some(dir) = dir {
                            fields.push((dir_key, serde_json::json!(dir), true));
                        }
                        // S enters the gate as well: the payload carries a top-level `fade_*_s`
                        // (`decorate_host_fades_locked`); skipping it makes an S-only patch always
                        // match and the curve snaps back.
                        if let Some(s) = s {
                            fields.push((s_key, serde_json::json!(s), true));
                        }
                    }
                    if let Some(group) = edit.patch.host_group_id {
                        fields.push((
                            "group_id",
                            if group == 0 {
                                serde_json::Value::Null
                            } else {
                                serde_json::json!(format!("host-group-{group}"))
                            },
                            true,
                        ));
                    }
                    // Per-take write-back enters the gate too: sibling takes' direction / channel
                    // mode live in `takes[]` and are collected separately (see `matches`).
                    let mut takes: Vec<(String, Vec<(&'static str, Value)>)> = Vec::new();
                    if let Some(direction) = &edit.take_direction {
                        takes.push((
                            direction.take_id.clone(),
                            vec![("reversed", serde_json::json!(direction.reversed))],
                        ));
                    }
                    if let Some(mode) = &edit.take_channel_mode {
                        takes.push((
                            mode.take_id.clone(),
                            vec![("channel_mode", serde_json::json!(mode.channel_mode))],
                        ));
                    }
                    ClipReceipt {
                        id: edit.before.id.clone(),
                        fields,
                        takes,
                        gain_layers: (
                            after.clip_gain,
                            after.gain(),
                            after.takes.iter().map(|take| take.gain).collect(),
                        ),
                    }
                })
                .collect(),
        }
    }
}
impl HostEditReceipt {
    /// Compares the authoritative snapshot (`after`) with the payload echo field by field and
    /// returns the mismatches. Diagnostic only, not a success criterion; it shares the write
    /// pre-check tolerance (`host_value_compatible`). See the docs page.
    pub(crate) fn divergences(&self, payload: &Value) -> Vec<String> {
        let Some(clips) = payload["clips"].as_array() else {
            return vec!["payload has no clips array".to_string()];
        };
        let mut out = Vec::new();
        for ClipReceipt {
            id, fields, takes, ..
        } in &self.clips
        {
            let Some(clip) = clips.iter().find(|clip| clip["id"] == *id) else {
                // A clip missing from the payload is the strongest divergence: wholly absent.
                out.push(format!("clip {id} missing from the payload"));
                continue;
            };
            // Compare only bits this patch really wrote: `fields` always holds structural fields
            // (`start_sec` / `clip_gain`), and comparing unwritten ones against `after` pits a
            // pre-patch value against a post-patch payload.
            for (key, expected, touched) in fields {
                if !touched {
                    continue;
                }
                if !value_compatible(&clip[*key], expected) {
                    out.push(format!(
                        "clip {id} {}={} expected {expected}",
                        gain_layer_label(key),
                        clip[*key]
                    ));
                }
            }
            for (take_id, take_fields) in takes {
                let Some(take) = clip["takes"].as_array().and_then(|takes| {
                    takes
                        .iter()
                        .find(|take| take["id"].as_str() == Some(take_id.as_str()))
                }) else {
                    out.push(format!("clip {id} take {take_id} missing from the payload"));
                    continue;
                };
                for (key, expected) in take_fields {
                    if !value_compatible(&take[*key], expected) {
                        out.push(format!(
                            "clip {id} take {take_id} {}={} expected {expected}",
                            gain_layer_label(key),
                            take[*key]
                        ));
                    }
                }
            }
        }
        out
    }

    /// Three-layer gain reconciliation in one line: kernel layer / payload projection / host
    /// reading. Produced only when a gain-type divergence exists (one line per clip would flood the
    /// log).
    pub(crate) fn gain_layers(&self, payload: &Value) -> Option<String> {
        let diverged = self.divergences(payload);
        if !diverged.iter().any(|line| line.contains("gain")) {
            return None;
        }
        let clips = payload["clips"].as_array()?;
        let mut lines = Vec::new();
        for receipt in &self.clips {
            let Some(clip) = clips.iter().find(|clip| clip["id"] == receipt.id) else {
                continue;
            };
            let take_gains: Vec<String> = clip["takes"]
                .as_array()
                .map(|takes| takes.iter().map(|take| take["gain"].to_string()).collect())
                .unwrap_or_default();
            let (kernel_clip, kernel_take, kernel_takes) = &receipt.gain_layers;
            // Each layer carries its name: `item=` is the timeline knob (item `D_VOL`), `take=`
            // the take property panel.
            lines.push(format!(
                "clip={} kernel{{item={kernel_clip} take={kernel_take} takes=[{}]}} \
                 payload{{item={} take={} takes=[{}]}} host{{item={} take={}}}",
                receipt.id,
                kernel_takes
                    .iter()
                    .map(|gain| gain.to_string())
                    .collect::<Vec<_>>()
                    .join(","),
                clip["clip_gain"],
                clip["gain"],
                take_gains.join(","),
                clip["host_gain"]["item"],
                clip["host_gain"]["take"],
            ));
        }
        if lines.is_empty() {
            None
        } else {
            Some(lines.join(" | "))
        }
    }

    /// Overlays the fields this patch really wrote onto the payload using `after` (I-E2: the
    /// authority of a successful write is the value we wrote, not the host echo). Only written
    /// bits are overlaid; the rest keep trusting the host.
    pub(crate) fn overlay(&self, payload: &mut Value) {
        let Some(clips) = payload["clips"].as_array_mut() else {
            return;
        };
        for ClipReceipt {
            id, fields, takes, ..
        } in &self.clips
        {
            let Some(clip) = clips.iter_mut().find(|clip| clip["id"] == *id) else {
                continue;
            };
            for (key, expected, touched) in fields {
                if *touched {
                    clip[*key] = expected.clone();
                }
            }
            for (take_id, take_fields) in takes {
                let Some(take) = clip["takes"].as_array_mut().and_then(|takes| {
                    takes
                        .iter_mut()
                        .find(|take| take["id"].as_str() == Some(take_id.as_str()))
                }) else {
                    continue;
                };
                for (key, expected) in take_fields {
                    take[*key] = expected.clone();
                }
            }
        }
    }

    /// Whether the payload echo is compatible with `after` field by field (`divergences` empty).
    /// Diagnostic only and compiled for tests only, so no dead method can be misused as a success
    /// criterion.
    #[cfg(test)]
    pub(crate) fn matches(&self, payload: &Value) -> bool {
        self.divergences(payload).is_empty()
    }
}

/// Payload key -> gain layer name (other fields unchanged), so a message shows whether item or take
/// disagrees (the two payload fields differ only by a prefix).
fn gain_layer_label(key: &str) -> &str {
    match key {
        "clip_gain" => "item(clip_gain)",
        "gain" => "take(gain)",
        other => other,
    }
}

/// Whether payload and expected values are compatible: numbers use the shared tolerance, others
/// must be equal.
fn value_compatible(actual: &Value, expected: &Value) -> bool {
    match (actual.as_f64(), expected.as_f64()) {
        (Some(actual), Some(expected)) => {
            crate::host::geometry::host_value_compatible(actual, expected)
        }
        _ => actual == expected,
    }
}

/// Intercepts only implemented host commands; unknown commands keep the original actor's explicit
/// error path.
pub(crate) fn is_clip_edit(command: &str) -> bool {
    matches!(
        command,
        "move_clip" | "move_clips" | "set_clip_state" | "set_clips_state_bulk"
    )
}

fn requests_fade_axes(patch: &ClipStatePatch) -> bool {
    patch.fade_in_shape.is_some()
        || patch.fade_out_shape.is_some()
        || patch.fade_in_dir.is_some()
        || patch.fade_out_dir.is_some()
        || patch.fade_in_s.is_some()
        || patch.fade_out_s.is_some()
}

/// Validity of fade-axis writes (pure function; axis sets per the official header, see docs
/// page): unreadable version -> reject; old axes + S -> reject; new axes + shape preset ->
/// accept via [`hifishifter_kernel::fade_axes`], shape numbers outside its table -> reject.
fn validate_fade_axes(axes_new: Option<bool>, patch: &ClipStatePatch) -> Result<(), String> {
    if !requests_fade_axes(patch) {
        return Ok(());
    }
    match axes_new {
        None => Err("host fade axis version unavailable; cannot write the fade shape".into()),
        Some(false) if patch.fade_in_s.is_some() || patch.fade_out_s.is_some() => {
            Err("fade S parameter requires REAPER 7.81 or later".into())
        }
        Some(true) => {
            for shape in [patch.fade_in_shape, patch.fade_out_shape]
                .into_iter()
                .flatten()
            {
                if hifishifter_kernel::fade_axes::host_fade_preset_axes(shape).is_none() {
                    return Err(format!(
                        "unknown fade shape {shape}: REAPER 7.81+ has no preset at that index"
                    ));
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// An unknown non-empty field must fail; a shape edit must not pass as a successful length edit.
fn patch(input: &Value) -> Result<ClipStatePatch, String> {
    let object = input.as_object().ok_or("clip patch must be an object")?;
    for (key, value) in object {
        if value.is_null() {
            continue;
        }
        if !matches!(
            key.as_str(),
            "clipId"
                | "checkpoint"
                | "name"
                | "startSec"
                | "lengthSec"
                | "sourceStartSec"
                | "sourceEndSec"
                | "playbackRate"
                | "clipPlaybackRate"
                // Two gain layers: `itemGain` writes the item's D_VOL, `takeGain` the take's. The
                // bare `gain` is kept for old frontends (read as take layer, see
                // `ClipStatePatch::take_gain`).
                | "takeGain"
                | "gain"
                | "itemGain"
                | "muted"
                | "snapOffsetSec"
                | "fadeInSec"
                | "fadeOutSec"
                | "autoFadeInSec"
                | "autoFadeOutSec"
                | "fadeInShape"
                | "fadeOutShape"
                | "fadeInDir"
                | "fadeOutDir"
                | "fadeInS"
                | "fadeOutS"
                | "reversed"
                | "loopEnabled"
                | "channelMode"
                | "hostGroupId"
                // Per-take write-back (rewritten form of the frontend `set_clip_take_reversed` /
                // `set_clip_take_channel_mode`); the value is `{takeId, reversed|channelMode}`.
                | "hostTakeReversed"
                | "hostTakeChannelMode"
                // Plugin-owned properties the host cannot express (clip color / formant warp):
                // not written to the host but to the local authority `EditState::clip_local` (as
                // `fades`). Outside the allow-list the whole `set_clip_state` was rejected.
                | "color"
                | "formantMorph"
        ) {
            return Err(format!("host clip property is not yet writable: {key}"));
        }
        if key == "hostTakeReversed" {
            let take = value
                .get("takeId")
                .and_then(|id| id.as_str())
                .ok_or("host take direction requires a takeId")?;
            if take.is_empty() || take.len() > 256 || take.contains('\0') {
                return Err("invalid host take id".into());
            }
            if value
                .get("reversed")
                .and_then(|reversed| reversed.as_bool())
                .is_none()
            {
                return Err("host take direction requires a boolean reversed".into());
            }
            continue;
        }
        if key == "hostTakeChannelMode" {
            let take = value
                .get("takeId")
                .and_then(|id| id.as_str())
                .ok_or("host take channel mode requires a takeId")?;
            if take.is_empty() || take.len() > 256 || take.contains('\0') {
                return Err("invalid host take id".into());
            }
            let mode = value
                .get("channelMode")
                .and_then(|mode| mode.as_f64())
                .filter(|mode| (0.0..=4.0).contains(mode) && mode.fract() == 0.0)
                .ok_or("host take channel mode outside 0..=4")?;
            let _ = mode;
            continue;
        }
        if key == "name" {
            if value
                .as_str()
                .is_none_or(|name| name.len() > 8192 || name.contains('\0'))
            {
                return Err("invalid take name".into());
            }
            continue;
        }
        if key == "color" {
            if value
                .as_str()
                .is_none_or(|color| color.len() > 64 || color.contains('\0'))
            {
                return Err("invalid clip color".into());
            }
            continue;
        }
        if key == "formantMorph" {
            if !value.is_object() {
                return Err("invalid clip formant morph".into());
            }
            continue;
        }
        if !matches!(
            key.as_str(),
            "clipId" | "checkpoint" | "muted" | "reversed" | "loopEnabled"
        ) {
            let number = value
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or("finite numeric clip edit required")?;
            // The three gain keys share the kernel bounds: item non-negative, take sign-keeping.
            // The write path still rejects a negative take (the host has no negative D_VOL), but
            // the model layer must accept legal negatives or polarity is lost in normalize.
            if key == "itemGain"
                && !(0.0..=f64::from(hifishifter_kernel::gain::GAIN_MAX)).contains(&number)
            {
                return Err(format!(
                    "item gain outside the supported range 0..{}",
                    hifishifter_kernel::gain::GAIN_MAX
                ));
            }
            if matches!(key.as_str(), "gain" | "takeGain")
                && !(-f64::from(hifishifter_kernel::gain::GAIN_MAX)
                    ..=f64::from(hifishifter_kernel::gain::GAIN_MAX))
                    .contains(&number)
            {
                return Err(format!(
                    "take gain outside the supported range -{}..{}",
                    hifishifter_kernel::gain::GAIN_MAX,
                    hifishifter_kernel::gain::GAIN_MAX
                ));
            }
            if matches!(
                key.as_str(),
                "fadeInDir" | "fadeOutDir" | "fadeInS" | "fadeOutS"
            ) {
                // The official header marks both new axes as -1..1 (curvature / S parameter).
                if !(-1.0..=1.0).contains(&number) {
                    return Err("fade curvature/S outside -1..1".into());
                }
            } else if key != "hostGroupId"
                && !matches!(key.as_str(), "gain" | "takeGain" | "itemGain")
                && !(0. ..=1_000_000.).contains(&number)
            {
                // `hostGroupId` skips the generic cap: that serves geometry quantities
                // (seconds / rate / gain), while group ids range over `0..=HOST_GROUP_ID_MAX`
                // (2e9). The generic cap would reject about 99.95% of group ids at parse time
                // and make the dedicated check below unreachable.
                return Err("clip edit outside supported finite range".into());
            }
            if matches!(key.as_str(), "fadeInShape" | "fadeOutShape") && number >= 7. {
                return Err("unknown fade shape".into());
            }
            if matches!(
                key.as_str(),
                "lengthSec" | "playbackRate" | "clipPlaybackRate"
            ) && number <= 0.
            {
                return Err("positive clip length/rate required".into());
            }
            if key == "channelMode" && (number.fract() != 0. || number > 4.) {
                return Err("invalid host channel mode".into());
            }
            if key == "hostGroupId"
                && (!(0.0..=HOST_GROUP_ID_MAX as f64).contains(&number) || number.fract() != 0.)
            {
                return Err("invalid host item group id".into());
            }
        }
    }
    let patch: ClipStatePatch = serde_json::from_value(input.clone()).map_err(|e| e.to_string())?;
    // Reverse is writable now: direction is a structural write-back by
    // `source_direction::rewrite_take_direction` (see `execute_managed`); whether it can really be
    // written is decided in the pre-check by `HostClipTarget::can_reverse_clips()`.
    Ok(patch)
}

impl EditorSession {
    /// The UI only briefly reads the current clip identity/geometry; large source-parameter arrays
    /// are not copied, materialized or analyzed here.
    pub(crate) fn plan_host_edit(
        &self,
        command: &str,
        input: &Value,
    ) -> Result<HostEditPlan, String> {
        let requests = match command {
            "move_clip" | "set_clip_state" => vec![input.clone()],
            "move_clips" => input["moves"]
                .as_array()
                .ok_or("move list missing")?
                .clone(),
            "set_clips_state_bulk" => input["updates"]
                .as_array()
                .ok_or("patch list missing")?
                .clone(),
            _ => return Err("unknown host clip command".into()),
        };
        if requests.is_empty() || requests.len() > 512 {
            return Err("host edit batch must contain 1..512 clips".into());
        }
        // Take the lock with `checked`: this writes the editor timeline back to the host, and a
        // poisoned lock would hand back possibly half-written clip state; refuse on recovery so
        // the user takes the explicit refresh/reopen path (S1). The timeline is only read here.
        // Host-thread probe / gate: see `host::thread_mark` (`HFS_HOST_LOCK=refuse` refuses).
        if crate::host::host_thread_may_not_lock(crate::host::LongLock::EditorTimeline) {
            return Err(
                "the host thread must not take the editor timeline; retry from the actor"
                    .to_owned(),
            );
        }
        let (timeline, recovered) = self.timeline.lock_or_recover_checked();
        if recovered {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Error,
                "editor.timeline-poisoned",
                format_args!(
                    "[ara] editor timeline was poisoned by a panic; refusing to write host edits"
                ),
            );
            return Err("editor state was reset after an internal error; refresh required".into());
        }
        // Move commands: parameter lines are moved by the atlas projection, not here. The single
        // decider of curve position is the `ParamAuthority` project-time run (see
        // `anchor_is_locked`). Clone `before` first: the pre-check compares the pre-edit position
        // with the host geometry, and reading late would misjudge a normal edit as "host changed".
        let mut before_by_id: std::collections::HashMap<String, hifishifter_kernel::state::Clip> =
            std::collections::HashMap::new();
        for request in &requests {
            let Some(id) = request["clipId"].as_str() else {
                continue;
            };
            if let Some(clip) = timeline.clips.iter().find(|clip| clip.id == id) {
                before_by_id.insert(id.to_owned(), clip.clone());
            }
        }

        let mut seen = std::collections::HashSet::new();
        let mut edits = Vec::new();
        for request in requests {
            let id = request["clipId"].as_str().ok_or("clipId missing")?;
            if !seen.insert(id.to_owned()) {
                return Err("duplicate clip in host edit batch".into());
            }
            let before = before_by_id.get(id).cloned().ok_or("unknown editor clip")?;
            let destination = request["trackId"].as_str().unwrap_or(&before.track_id);
            if !timeline.tracks.iter().any(|track| track.id == destination) {
                return Err("unknown target host track".into());
            }
            let mut changes = request.clone();
            changes
                .as_object_mut()
                .ok_or("clip request missing")?
                .remove("trackId");
            // Old frontends may still send this dimension (preference snapshot); it is not clip
            // state, so strip it before parsing. Curve position follows current settings.
            changes.as_object_mut().unwrap().remove("moveLinkedParams");
            let mut patch = patch(&changes)?;
            // Per-take write-back planning: the frontend rewrites `set_clip_take_reversed` /
            // `set_clip_take_channel_mode` into `hostTakeReversed` / `hostTakeChannelMode`, which
            // the kernel `ClipStatePatch` ignores, so take them from the raw request. The active
            // take is folded into the clip-level patch; only sibling takes go to the side fields,
            // located by GUID in the write loop.
            let mut take_direction: Option<TakeDirectionEdit> = None;
            let mut take_channel_mode: Option<TakeChannelModeEdit> = None;
            if let Some(direction) = changes.get("hostTakeReversed").filter(|v| !v.is_null()) {
                let take_id = direction["takeId"].as_str().unwrap_or_default().to_owned();
                let reversed = direction["reversed"].as_bool().unwrap_or(false);
                // Check existence only: sibling pointers are claimed by GUID in the write loop.
                if !before.takes.iter().any(|take| take.id == take_id) {
                    return Err("unknown host take".into());
                }
                let take_guid = take_id
                    .strip_prefix(&self.namespace)
                    .ok_or("take belongs to another editor session")?
                    .to_owned();
                if before.active_take_id.as_deref() == Some(take_id.as_str()) {
                    patch.reversed = Some(reversed);
                } else {
                    take_direction = Some(TakeDirectionEdit {
                        take_id,
                        take_guid,
                        reversed,
                    });
                }
            }
            if let Some(mode) = changes.get("hostTakeChannelMode").filter(|v| !v.is_null()) {
                let take_id = mode["takeId"].as_str().unwrap_or_default().to_owned();
                let channel_mode = mode["channelMode"].as_f64().unwrap_or(f64::NAN);
                if !(0.0..=4.0).contains(&channel_mode) || channel_mode.fract() != 0.0 {
                    return Err("invalid host take channel mode".into());
                }
                if !before.takes.iter().any(|take| take.id == take_id) {
                    return Err("unknown host take".into());
                }
                let take_guid = take_id
                    .strip_prefix(&self.namespace)
                    .ok_or("take belongs to another editor session")?
                    .to_owned();
                if before.active_take_id.as_deref() == Some(take_id.as_str()) {
                    patch.channel_mode = Some(channel_mode as i32);
                } else {
                    take_channel_mode = Some(TakeChannelModeEdit {
                        take_id,
                        take_guid,
                        channel_mode: channel_mode as i32,
                    });
                }
            }
            // A whole-width / crossover patch carries an unchanged shape; do not mistake it for a
            // custom fade request.
            if patch.fade_in_shape == Some(before.fade_in_shape) {
                patch.fade_in_shape = None;
            }
            if patch.fade_out_shape == Some(before.fade_out_shape) {
                patch.fade_out_shape = None;
            }
            if patch.fade_in_dir == Some(before.fade_in_dir) {
                patch.fade_in_dir = None;
            }
            if patch.fade_out_dir == Some(before.fade_out_dir) {
                patch.fade_out_dir = None;
            }
            // Same for S: on continuous-axis hosts every submit carries the current S (the frontend
            // sends the whole clip state); without dedup every geometry edit writes the fade axes.
            if patch.fade_in_s == Some(before.fade_in_s) {
                patch.fade_in_s = None;
            }
            if patch.fade_out_s == Some(before.fade_out_s) {
                patch.fade_out_s = None;
            }
            // Reuse the original clip multiplier / effective take rate / trim semantics instead of
            // treating clipPlaybackRate as the take rate.
            let mut view = TimelineState {
                clips: vec![before.clone()],
                ..Default::default()
            };
            view.patch_clip_state(id, patch.clone(), hifishifter_kernel::config::clip_policy());
            let mut after = view.clips.remove(0);
            if let Some(end) = patch.source_end_sec {
                if patch.length_sec.is_none() {
                    // A loop window is not an interval: `source_start_sec / source_end_sec` are
                    // wrap-phase anchors on looped sources (end < start is legal after wrapping),
                    // so `(end - start) / rate` would be negative. The length comes from the patch
                    // (trim carries `lengthSec`) or the pre-edit value, both already in `after`.
                    if !after.loop_enabled() {
                        after.length_sec =
                            (end - after.source_start_sec()) / (after.playback_rate() as f64);
                        if after.length_sec <= 0. {
                            return Err("source trim window must have positive length".into());
                        }
                    }
                }
            }
            let native_id = id
                .strip_prefix(&self.namespace)
                .ok_or("clip belongs to another editor session")?
                .to_owned();
            let destination_track = destination
                .strip_prefix(&self.namespace)
                .ok_or("target track belongs to another editor session")?
                .to_owned();
            let source_track = before
                .track_id
                .strip_prefix(&self.namespace)
                .ok_or("source track belongs to another editor session")?
                .to_owned();
            edits.push(ClipEdit {
                native_id,
                source_track,
                destination_track,
                before,
                after,
                patch,
                take_direction,
                take_channel_mode,
            });
        }
        Ok(HostEditPlan { edits })
    }
}

/// Host `D_STARTOFFS` value: a reversed take stores the mirrored start (`D - forward end`),
/// forward takes the forward start itself. The inverse of `project_host_take_facts_locked`; `None`
/// when the media length is unavailable (better not to write a wrong start).
fn host_start_offset(clip: &hifishifter_kernel::state::Clip) -> Option<f64> {
    if !clip.reversed() {
        return Some(clip.source_start_sec());
    }
    // Reverse does not distinguish loop from non-loop: the read side gives a forward window for
    // both and the mirror `soffs = axis - forward end` is the same formula (a separate loop
    // branch drifted `soffs` on every write).
    let axis = hifishifter_kernel::take_geometry::take_axis_sec(
        None,
        hifishifter_kernel::state::clip_source_media_duration_sec(clip),
        None,
    );
    // The same inverse as the read side (`forward_source_window`), avoiding two copies.
    let (start, end) = hifishifter_kernel::state::clip_playback_window_sec(clip);
    let window = hifishifter_kernel::take_geometry::ForwardWindow::new(start, end)?;
    hifishifter_kernel::take_geometry::host_start_offset(window, axis).map(|offset| offset.value())
}

/// The forward window start derived from the host geometry, using the same solve as
/// `project_host_take_facts_locked` (`hifishifter_kernel::take_geometry`). The write pre-check
/// must compare forward-domain values: the host mirror domain and the editor forward domain are
/// different coordinate systems on reversed clips.
pub(super) fn host_forward_window_start(
    geometry: &crate::host::geometry::HostClipGeometry,
    media_duration_sec: Option<f64>,
) -> Option<f64> {
    hifishifter_kernel::take_geometry::TakeGeometry {
        start_offset_sec: geometry.source_start_sec,
        item_length_sec: geometry.duration_sec,
        play_rate_signed: geometry.play_rate_signed,
        media_duration_sec,
        section: geometry.section,
        reversed: Some(geometry.reversed),
        loop_enabled: geometry.loop_source,
    }
    .forward_source_window()
    .map(|window| window.start())
}

/// Computes the parameters (SECTION and SOFFS) that write a take's direction from the clip and the
/// total media length. Reverse is always `SOFFS = D - forward end` plus `<SOURCE SECTION ... MODE 3
/// ...>` (host-measured encoding, see docs page); forward removes the SECTION and sets `SOFFS`
/// to the forward window start. `Err` when the media length is unavailable or the window leaves
/// the media.
fn host_take_direction(
    clip: &hifishifter_kernel::state::Clip,
    media_duration_sec: Option<f64>,
) -> Result<super::source_direction::DirectionEdit, String> {
    if !clip.reversed() {
        return Ok(super::source_direction::DirectionEdit::forward(
            clip.source_start_sec(),
        ));
    }
    let duration = media_duration_sec
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or("cannot write a reversed take without its media duration")?;
    if clip.loop_enabled() {
        // Loop: the wrap domain is the whole media, anchor `min(source_end, D) mod D`, the same
        // formula as the read side `(min_bound.min(anchor), anchor)` (window start 0 there).
        let anchor = clip.source_end_sec().min(duration).rem_euclid(duration);
        return Ok(super::source_direction::DirectionEdit::reversed(
            anchor.max(1e-9),
            (duration - anchor).rem_euclid(duration),
        ));
    }
    let (start, end) = hifishifter_kernel::state::clip_playback_window_sec(clip);
    let window = hifishifter_kernel::take_geometry::ForwardWindow::new(start, end)
        .ok_or("reversed take has no valid forward window")?;
    if window.end() > duration + 1e-9 || window.start() < -1e-9 {
        return Err("reversed take window falls outside the media".into());
    }
    Ok(super::source_direction::DirectionEdit::reversed(
        window.span().max(1e-9),
        (duration - window.end()).max(0.0),
    ))
}

/// Direction write-back of a sibling take: resolve the take pointer, compute the encoding, take the
/// chunk or action path. `DirectionEdit` is computed here because the sibling's forward window and
/// media length exist only on the host thread; same mirror formula as [`host_take_direction`].
fn write_sibling_take_direction(
    target: &HostClipTarget,
    edit: &TakeDirectionEdit,
    authorized: &impl Fn() -> bool,
) -> Result<DirectionWrite, String> {
    if !target.can_reverse_clips() {
        return Err("the host cannot write the take direction".into());
    }
    let take = target.take_pointer_by_guid(&edit.take_guid, authorized)?;
    let expected = edit.reversed;
    if !target.hosts_this_instance() {
        let original = target.item_state_chunk(authorized)?;
        let rewritten = {
            let direction = sibling_take_direction_edit(target, take, expected, authorized)?;
            super::source_direction::rewrite_take_direction(&original, &edit.take_guid, &direction)?
        };
        match target.set_item_state_chunk(&rewritten, authorized) {
            Ok(()) => {
                if target.take_reversed_now(take, authorized)? != expected {
                    return Err("the host did not apply the requested take direction".into());
                }
                return Ok(DirectionWrite::Chunk { original });
            }
            Err(error) if error == super::write::ITEM_STATE_REFUSED => {
                crate::log_line(&format!(
                    "[ara] the host refused the item state ({error}); \
                     writing the sibling take direction through its own action"
                ));
            }
            Err(error) => return Err(error),
        }
    }
    // Host action path: `run_item_action` switches I_CURTAKE to the target take and back. The
    // host's own toggle computes the direction, byte-identical to ours (see `source_direction`).
    let before = target.take_reversed_now(take, authorized)?;
    target.apply_take_direction_on(take, expected, authorized)?;
    if target.take_reversed_now(take, authorized)? != expected {
        return Err("the host did not apply the requested take direction".into());
    }
    Ok(DirectionWrite::Action { before, take })
}

/// Writes a sibling take's channel mode to the host, returning (take pointer, old value).
/// `I_CHANMODE` is a take property valid for any take pointer on the item, claimed by GUID via
/// [`HostClipTarget::take_pointer_by_guid`]; the old value serves rollback.
fn set_take_channel_mode_for_take(
    target: &HostClipTarget,
    edit: &TakeChannelModeEdit,
    authorized: &impl Fn() -> bool,
) -> Result<(usize, i32), String> {
    let take = target.take_pointer_by_guid(&edit.take_guid, authorized)?;
    let geometry = target
        .host_geometry_api()
        .ok_or("REAPER geometry API unavailable")?;
    let read = |name: &CStr| -> Result<f64, String> {
        let value = checked(authorized, || unsafe {
            (geometry.take_value)(take as *mut c_void, name.as_ptr())
        })?;
        if !value.is_finite() {
            return Err("the host reported a nonfinite take channel mode".into());
        }
        Ok(value)
    };
    let old = read(c"I_CHANMODE")?;
    if old.fract() != 0.0 || !(0.0..=4.0).contains(&old) {
        return Err("the host reported an invalid take channel mode".into());
    }
    if old as i32 != edit.channel_mode {
        target.set_take_pointer_value(take, c"I_CHANMODE", edit.channel_mode as f64, authorized)?;
        // Write, read back, compare: a host refusal or converted value is reported honestly.
        let now = read(c"I_CHANMODE")?;
        if now as i32 != edit.channel_mode {
            return Err("the host did not apply the requested take channel mode".into());
        }
    }
    Ok((take, old as i32))
}

/// Computes the direction encoding (SECTION and SOFFS) from a sibling take's host readings.
fn sibling_take_direction_edit(
    target: &HostClipTarget,
    take: usize,
    desired_reversed: bool,
    authorized: &impl Fn() -> bool,
) -> Result<super::source_direction::DirectionEdit, String> {
    let geometry = target
        .host_geometry_api()
        .ok_or("REAPER geometry API unavailable")?;
    let facts = target.host_take_direction_facts(take as *mut c_void, authorized);
    // An unreadable direction bit means forward, not an error: `PCM_Source_GetSectionInfo` returns
    // false for a bare source (never reversed). Only writing reverse without a media length errors.
    let (current_reversed, section) =
        facts.map_or((false, None), |facts| (facts.reversed, facts.section));
    let read = |name: &CStr| -> Result<f64, String> {
        let value = checked(authorized, || unsafe {
            (geometry.take_value)(take as *mut c_void, name.as_ptr())
        })?;
        if !value.is_finite() {
            return Err(format!(
                "nonfinite sibling take field {}",
                name.to_string_lossy()
            ));
        }
        Ok(value)
    };
    let offs = read(c"D_STARTOFFS")?;
    let length = read(c"D_LENGTH")?;
    let rate = read(c"D_PLAYRATE")?;
    let media = target
        .host_take_source_length(take as *mut c_void, authorized)
        .filter(|value| *value > 0.0);
    let take_geometry = hifishifter_kernel::take_geometry::TakeGeometry {
        start_offset_sec: offs,
        item_length_sec: length,
        play_rate_signed: rate,
        media_duration_sec: media,
        section,
        reversed: Some(current_reversed),
        loop_enabled: false,
    };
    let forward = take_geometry
        .forward_source_window()
        .ok_or("the sibling take window is not resolvable")?;
    if !desired_reversed {
        // Back to forward: SOFFS = forward window start, SECTION removed
        // (`rewrite_take_direction` is idempotent for a source that is not a SECTION).
        return Ok(super::source_direction::DirectionEdit::forward(
            forward.start(),
        ));
    }
    let duration = media.ok_or("cannot write a reversed take without its media duration")?;
    if forward.end() > duration + 1e-9 || forward.start() < -1e-9 {
        return Err("reversed take window falls outside the media".into());
    }
    Ok(super::source_direction::DirectionEdit::reversed(
        forward.span().max(1e-9),
        (duration - forward.end()).max(0.0),
    ))
}

/// Freezes and validates the whole batch before Undo and the setters; any pre-check failure writes
/// no host item.
// Kept as a one-shot entry without undo context; callers all go through execute_managed now.
#[cfg(test)]
pub(crate) fn execute(
    owner: &Arc<ExtensionOwner>,
    plan: HostEditPlan,
    authorized: impl Fn() -> bool,
) -> Result<(), String> {
    execute_managed(owner, plan, authorized, false)
}
pub(crate) fn execute_managed(
    owner: &Arc<ExtensionOwner>,
    plan: HostEditPlan,
    authorized: impl Fn() -> bool,
    managed: bool,
) -> Result<(), String> {
    let document = owner.editor_document()?;
    let mut targets: Vec<(ClipEdit, HostClipTarget, Option<HostClipTarget>)> = Vec::new();
    let mut styles = std::collections::BTreeMap::new();
    // Direction structure write-back plan per edit (None = this run does not change direction).
    let mut reverse_plans: Vec<Option<super::source_direction::DirectionEdit>> = Vec::new();
    // Plugin-owned per-clip properties the host cannot express (color / formant warp), keyed by the
    // host's stable item identity.
    let mut locals = std::collections::BTreeMap::new();
    for edit in plan.edits {
        if !authorized() {
            return Err(format!(
                "host {}",
                crate::editor::errors::LEASE_REVOKED.message
            ));
        }
        let target = owner.host_edit_target(&edit.native_id)?;
        if !target.geometry.markers.is_empty()
            && (edit.patch.length_sec.is_some()
                || edit.patch.source_start_sec.is_some()
                || edit.patch.source_end_sec.is_some()
                || edit.patch.playback_rate.is_some()
                || edit.patch.clip_playback_rate.is_some())
        {
            return Err("nonlinear host stretch-marker editing is not supported".into());
        }
        // Same criterion as binding (`host::geometry::host_value_compatible`): `before` is a
        // derivative (f32 round trip via `normalize_takes`), and normal rounding against the host
        // value must not be judged "host changed".
        if !host_value_compatible(target.geometry.start_sec, edit.before.start_sec)
            || !host_value_compatible(target.geometry.duration_sec, edit.before.length_sec)
        {
            // Put the numbers in the message: it is the only on-site evidence (the status bar shows
            // only "clip edit rejected"). Keep the original prefix; the frontend classifies it as
            // retryable by substring (see clipEditFailure).
            return Err(format!(
                "host clip changed before GUI commit; refresh required (host start={:.9} length={:.9}, editor start={:.9} length={:.9})",
                target.geometry.start_sec,
                target.geometry.duration_sec,
                edit.before.start_sec,
                edit.before.length_sec,
            ));
        }
        if (edit.patch.source_start_sec.is_some()
            || edit.patch.source_end_sec.is_some()
            || edit.patch.length_sec.is_some()
            || edit.patch.playback_rate.is_some()
            || edit.patch.clip_playback_rate.is_some())
            && (!host_value_compatible(
                // Compare both sides in the forward domain: host geometry is mirror / section
                // relative while `before` comes from the editor timeline (already forward). The
                // media length is `before`'s own ARA source duration, frozen with the clip.
                host_forward_window_start(
                    &target.geometry,
                    hifishifter_kernel::state::clip_source_media_duration_sec(&edit.before),
                )
                // No window => reject: with unreadable direction / no mirror axis there is no value
                // to compare, and letting it pass would compare two coordinate systems.
                .ok_or(
                    "the host take window is not resolvable (direction or mirror axis missing); refresh the plugin window before editing a reversed take",
                )?,
                edit.before.source_start_sec(),
            ) || !host_value_compatible(
                target.geometry.playback_rate,
                edit.before.playback_rate() as f64,
            ))
        {
            return Err(format!(
                "host source window/rate changed before GUI commit; refresh required (host start={:.9} rate={:.9}, editor start={:.9} rate={:.9})",
                host_forward_window_start(
                    &target.geometry,
                    hifishifter_kernel::state::clip_source_media_duration_sec(&edit.before),
                )
                .unwrap_or(target.geometry.source_start_sec),
                target.geometry.playback_rate,
                edit.before.source_start_sec(),
                edit.before.playback_rate() as f64,
            ));
        }
        let destination = if edit.source_track == edit.destination_track {
            None
        } else {
            let clip = {
                let timeline = document
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                timeline
                    .as_ref()
                    .ok_or("host timeline unavailable")?
                    .clips
                    .iter()
                    .find(|clip| clip.track_id == edit.destination_track)
                    .map(|clip| clip.id.clone())
                    .ok_or("target track has no directly bound ARA item")?
            };
            Some(owner.host_edit_target(&clip)?)
        };
        if targets
            .first()
            .is_some_and(|(_, first, _)| !first.same_project(&target))
        {
            return Err("host batch spans multiple projects".into());
        }
        if destination
            .as_ref()
            .is_some_and(|dest| !target.same_project(dest))
        {
            return Err("target track belongs to another project".into());
        }
        // Fade shape / curvature / S: the host field depends on the host version (old axes
        // `C_FADE*SHAPE` / `D_FADE*DIR` up to v7.80, new `D_FADE*DIR_NEW` / `D_FADE*DIR2_NEW` from
        // v7.81), so branch on `fade_axes_v2`, never on mode or a guess.
        if requests_fade_axes(&edit.patch) {
            // Store the HFS own style only when delegating (the host hands the boundary envelope
            // to HFS to render); otherwise write the host's own axes. REAPER never delegates.
            let delegated = {
                let key = {
                    let ids = document.clip_ids.lock_or_recover();
                    ids.iter()
                        .find(|(_, id)| id.as_str() == edit.native_id)
                        .map(|(key, _)| *key)
                        .ok_or("fade region identity missing")?
                };
                document
                    .regions
                    .lock_or_recover()
                    .get(&key)
                    .is_some_and(|region| {
                        region.has_content_based_fade_at_head
                            || region.has_content_based_fade_at_tail
                    })
            };
            if delegated {
                // No axis validation when delegating: HFS renders the shape itself (`FadeStyle`
                // in plugin state), host axes are not involved. S has no place in `FadeStyle`, so
                // it is still rejected, not dropped silently.
                if edit.patch.fade_in_s.is_some() || edit.patch.fade_out_s.is_some() {
                    return Err("fade S parameter is not part of the HiFiShifter fade style".into());
                }
                let mut style = document
                    .edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .fades
                    .get(&target.geometry.item_id)
                    .cloned()
                    .unwrap_or_default();
                if let Some(value) = edit.patch.fade_in_shape {
                    style.in_shape = value;
                }
                if let Some(value) = edit.patch.fade_out_shape {
                    style.out_shape = value;
                }
                if let Some(value) = edit.patch.fade_in_dir {
                    style.in_dir = value;
                }
                if let Some(value) = edit.patch.fade_out_dir {
                    style.out_dir = value;
                }
                style.validate()?;
                styles.insert(target.geometry.item_id.clone(), style);
            } else {
                // Writing host axes directly: validate axis semantics here (unknown version / new
                // axes reject unknown presets).
                validate_fade_axes(target.geometry.fade_axes_v2, &edit.patch)?;
            }
        }
        // Plugin-owned per-clip properties the host cannot express: registered only, not written.
        // The key is `edit.native_id` (`ara-item-{guid}`), consistent with `clip.id` in
        // `EditState::apply` so it matches after a cold rebuild (`fades` uses a bare GUID for its
        // geometry lookup; do not mix the two key conventions).
        if edit.patch.color.is_some() || edit.patch.formant_morph.is_some() {
            let entry = locals
                .entry(edit.native_id.clone())
                .or_insert_with(crate::state_channel::ClipLocalState::default);
            if let Some(color) = &edit.patch.color {
                entry.color = Some(color.clone());
            }
            if let Some(morph) = &edit.patch.formant_morph {
                entry.formant_morph = Some(morph.clone());
            }
        }
        // Direction (reverse) structure write-back, pre-check: pure computation only. The chunk
        // read/write sits at the end of the write loop because it must read the text after
        // position / length / rate were written, or it would overwrite them.
        let reverse_plan = if edit.before.reversed() != edit.after.reversed() {
            if !target.can_reverse_clips() {
                return Err("the host cannot write the take direction".into());
            }
            if !target.geometry.markers.is_empty() {
                return Err("nonlinear host stretch-marker editing is not supported".into());
            }
            // The mirror axis is the smaller of the two readings: the read side `take_axis_sec`
            // takes min(section end, ARA source length); the larger would offset the read-back
            // anchor by `D - ara`. The same rule on both sides keeps them exact inverses.
            let media = match (
                hifishifter_kernel::state::clip_source_media_duration_sec(&edit.after),
                target.geometry.source_length_sec,
            ) {
                (Some(ara), Some(host)) => Some(ara.min(host)),
                (ara, host) => ara.or(host),
            };
            Some(host_take_direction(&edit.after, media)?)
        } else {
            None
        };
        // Per-take write-back pre-check: capability bits only. Sibling pointers and geometry are
        // resolved in the write loop (only the latest host reading is trustworthy); here a doomed
        // batch is rejected before the first setter.
        if edit.take_direction.is_some() && !target.can_reverse_clips() {
            return Err("the host cannot write the take direction".into());
        }
        if edit.take_channel_mode.is_some() && !target.host_can_write_take_fields() {
            return Err("the host cannot write take fields".into());
        }
        reverse_plans.push(reverse_plan);
        targets.push((edit, target, destination));
    }
    let undo = if managed {
        None
    } else {
        Some(targets[0].1.begin_undo(&authorized)?)
    };
    // Clips whose write has begun. Registered before writing: a mid-write failure may leave the
    // last clip half written (position changed, length not yet) and it must be rolled back too.
    let mut applied: Vec<(&ClipEdit, &HostClipTarget)> = Vec::new();
    // Applied structural write-backs: rolled back the same way (chunk back to the original / toggle
    // the action again).
    let mut applied_structural: Vec<(HostClipTarget, DirectionWrite)> = Vec::new();
    // Applied sibling-take channel-mode write-backs: rolled back to the old value (take pointer,
    // I_CHANMODE). Kept apart from `applied`: they write another take.
    let mut applied_take_modes: Vec<(HostClipTarget, usize, i32)> = Vec::new();
    let result: Result<(), String> = (|| {
        for (index, (edit, target, destination)) in targets.iter().enumerate() {
            applied.push((edit, target));
            let before = &edit.before;
            let after = &edit.after;
            // Preserve pitch explicitly when writing rate; plain move/trim never changes B_PPITCH.
            if (before.playback_rate() - after.playback_rate()).abs() > 1e-6 {
                target.set_take(c"B_PPITCH", 1., &authorized)?;
                // Keep the sign: a negative rate is one of the host's ways to express reverse
                // (the other is the SECTION `MODE` reverse bit); always writing a positive value
                // silently turned reverse into forward. The sign comes from the raw host reading.
                let sign = if target.geometry.play_rate_signed < 0.0 {
                    -1.0
                } else {
                    1.0
                };
                target.set_take(
                    c"D_PLAYRATE",
                    sign * after.playback_rate() as f64,
                    &authorized,
                )?;
            }
            // Reverse must write the mirrored start: host `D_STARTOFFS` on a reversed take is
            // `D - forward end` (F-4 measured) while the clip holds the restored forward window. A
            // clip whose direction changes this run is not written here: SOFFS and SECTION are two
            // components of one computation and are written together by the structural write-back.
            if reverse_plans[index].is_none() {
                let after_offs = host_start_offset(after)
                    .ok_or("cannot write a reversed take without its media duration")?;
                if host_start_offset(before).is_none_or(|b| (b - after_offs).abs() > 1e-9) {
                    target.set_take(c"D_STARTOFFS", after_offs, &authorized)?;
                }
            }
            let position_moved = (before.start_sec - after.start_sec).abs() > 1e-9;
            let length_changed = (before.length_sec - after.length_sec).abs() > 1e-9;
            if position_moved {
                target.set_item(c"D_POSITION", after.start_sec, &authorized)?;
            }
            if length_changed {
                target.set_item(c"D_LENGTH", after.length_sec, &authorized)?;
            }
            // Fades are written in the same pass as geometry: REAPER writes `D_FADEINLEN_AUTO` /
            // `D_FADEOUTLEN_AUTO` the moment `D_POSITION` lands (project auto-crossfade), and the
            // plugin overwrites it with the model value right away, so the crossfaded intermediate
            // state is never read. `(start, length, autoIn, autoOut)` live and die together.
            if position_moved || length_changed {
                for (name, value, host_before) in [
                    (
                        c"D_FADEINLEN_AUTO",
                        after.auto_fade_in_sec,
                        target.geometry.auto_fade_in_sec_host,
                    ),
                    (
                        c"D_FADEOUTLEN_AUTO",
                        after.auto_fade_out_sec,
                        target.geometry.auto_fade_out_sec_host,
                    ),
                ] {
                    if (host_before - value).abs() > 1e-9 {
                        target.set_item(name, value, &authorized)?;
                    }
                }
            }
            if let Some(value) = edit.patch.muted {
                target.set_item(c"B_MUTE", if value { 1. } else { 0. }, &authorized)?;
            }
            // Item gain -> host item D_VOL (the timeline knob layer). Write `after`, not the raw
            // patch: `after` is the kernel-normalized authority and the receipt derives from it.
            if edit.patch.item_gain.is_some() {
                target.set_item(c"D_VOL", after.item_gain() as f64, &authorized)?;
            }
            // Take gain -> host take D_VOL (the take property panel layer). Written separately:
            // they are two fields and two knobs in REAPER.
            if edit.patch.take_gain.is_some() {
                let value = after.take_gain();
                if value < 0.0 {
                    return Err("reaper does not accept a negative take D_VOL".into());
                }
                target.set_take(c"D_VOL", value as f64, &authorized)?;
            }
            if let Some(enabled) = edit.patch.loop_enabled {
                // Both directions: `B_LOOPSRC` is an item property and is what is read back (see
                // `HostClipGeometry`).
                target.set_item(c"B_LOOPSRC", if enabled { 1. } else { 0. }, &authorized)?;
            }
            if let Some(value) = edit.patch.channel_mode {
                if !(0..=4).contains(&value) {
                    return Err("invalid host channel mode".into());
                }
                target.set_take(c"I_CHANMODE", value as f64, &authorized)?;
            }
            if let Some(value) = edit.patch.host_group_id {
                if !(0..=HOST_GROUP_ID_MAX).contains(&value) {
                    return Err("invalid host item group id".into());
                }
                target.set_item(c"I_GROUPID", value as f64, &authorized)?;
            }
            if let Some(value) = edit
                .patch
                .name
                .as_deref()
                .filter(|value| *value != before.name)
            {
                target.set_take_name(value, &authorized)?;
            }
            if let Some(value) = edit.patch.snap_offset_sec {
                target.set_item(c"D_SNAPOFFSET", value, &authorized)?;
            }
            for (value, name) in [
                (edit.patch.fade_in_sec, c"D_FADEINLEN"),
                (edit.patch.fade_out_sec, c"D_FADEOUTLEN"),
                (edit.patch.auto_fade_in_sec, c"D_FADEINLEN_AUTO"),
                (edit.patch.auto_fade_out_sec, c"D_FADEOUTLEN_AUTO"),
            ] {
                if let Some(value) = value {
                    target.set_item(name, value, &authorized)?;
                }
            }
            // Record the model value: read-backs trust it (see `NativeHost::model_auto_fades`). It
            // is the storage of "the plugin is the only fade authority"; the two host fields are
            // merely a shared landing spot, not the criterion.
            target.remember_auto_fades(after.auto_fade_in_sec, after.auto_fade_out_sec);
            if let Some(destination) = destination {
                target.move_to(destination, &authorized)?;
            }
            // Two cases: when delegating, the host keeps the default style and HFS shape/dir go to
            // plugin state; otherwise the host's own axes are written directly, the path that lets
            // users adjust fade type and curvature.
            if styles.contains_key(&target.geometry.item_id) {
                // REAPER keeps only the default style; custom shape/dir go to HFS state, not the
                // host c/S axes.
                match target.geometry.fade_axes_v2 {
                    Some(true) => {
                        for (name, value) in [
                            (c"D_FADEINDIR_NEW", target.geometry.fade_in_dir_new),
                            (c"D_FADEOUTDIR_NEW", target.geometry.fade_out_dir_new),
                            (c"D_FADEINDIR2_NEW", target.geometry.fade_in_dir2_new),
                            (c"D_FADEOUTDIR2_NEW", target.geometry.fade_out_dir2_new),
                        ] {
                            if value != 0. {
                                target.set_item(name, 0., &authorized)?;
                            }
                        }
                    }
                    Some(false) => {
                        for (name, value) in [
                            (c"C_FADEINSHAPE", target.geometry.fade_in_shape),
                            (c"C_FADEOUTSHAPE", target.geometry.fade_out_shape),
                            (c"D_FADEINDIR", target.geometry.fade_in_dir),
                            (c"D_FADEOUTDIR", target.geometry.fade_out_dir),
                        ] {
                            if value != 0. {
                                target.set_item(name, 0., &authorized)?;
                            }
                        }
                    }
                    None => {
                        return Err(
                            "host fade version unavailable; cannot normalize default style".into(),
                        )
                    }
                }
            } else if let Some(axes_new) = target.geometry.fade_axes_v2 {
                // Write host axes directly. `fade_axes_v2` was checked against `None` above;
                // fetch it again for the value.
                if axes_new {
                    // A shape preset is written as a `(curvature, S)` pair (>= 7.81 has no shape
                    // number). Within one patch the shape wins over dir: the UI sends HFS's own
                    // default dir with the preset and the axis parameterizations differ.
                    for (shape, dir, s, dir_key, s_key) in [
                        (
                            edit.patch.fade_in_shape,
                            edit.patch.fade_in_dir,
                            edit.patch.fade_in_s,
                            c"D_FADEINDIR_NEW",
                            c"D_FADEINDIR2_NEW",
                        ),
                        (
                            edit.patch.fade_out_shape,
                            edit.patch.fade_out_dir,
                            edit.patch.fade_out_s,
                            c"D_FADEOUTDIR_NEW",
                            c"D_FADEOUTDIR2_NEW",
                        ),
                    ] {
                        if let Some(shape) = shape {
                            let (curvature, preset_s) =
                                hifishifter_kernel::fade_axes::host_fade_preset_axes(shape)
                                    .ok_or_else(|| format!("unknown fade shape {shape}"))?;
                            target.set_item(dir_key, curvature, &authorized)?;
                            // An S in the patch wins over the preset's S (the more specific
                            // request); the receipt compares by the same rule.
                            target.set_item(s_key, s.unwrap_or(preset_s), &authorized)?;
                            continue;
                        }
                        if let Some(value) = dir {
                            target.set_item(dir_key, value, &authorized)?;
                        }
                        if let Some(value) = s {
                            target.set_item(s_key, value, &authorized)?;
                        }
                    }
                } else {
                    for (value, name) in [
                        (edit.patch.fade_in_shape, c"C_FADEINSHAPE"),
                        (edit.patch.fade_out_shape, c"C_FADEOUTSHAPE"),
                        (edit.patch.fade_in_dir, c"D_FADEINDIR"),
                        (edit.patch.fade_out_dir, c"D_FADEOUTDIR"),
                    ] {
                        if let Some(value) = value {
                            target.set_item(name, value, &authorized)?;
                        }
                    }
                }
            }
            if let Some(direction) = &reverse_plans[index] {
                // The structural write-back goes last: it reads the text after position / length /
                // rate were written.
                let write = write_take_direction(target, direction, &authorized)?;
                applied_structural.push((target.clone(), write));
            }
            if let Some(edit) = &edit.take_direction {
                // Sibling take direction write-back: same "last" rule (the chunk read sees the
                // text with this batch's numbers applied); rollback uses `applied_structural`.
                let write = write_sibling_take_direction(target, edit, &authorized)?;
                applied_structural.push((target.clone(), write));
            }
            if let Some(edit) = &edit.take_channel_mode {
                // Sibling take channel mode: field setter + write/read/compare. The old value goes
                // into applied_take_modes and is restored if the batch fails.
                let (take, old) = set_take_channel_mode_for_take(target, edit, &authorized)?;
                applied_take_modes.push((target.clone(), take, old));
            }
            target.update(&authorized)?;
        }
        Ok(())
    })();
    if result.is_ok() && !styles.is_empty() {
        {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            edits.fades.extend(styles);
            edits.revision = edits
                .revision
                .checked_add(1)
                .ok_or("edit revision exhausted")?;
        }
        document.notify_render_input_changed(RenderDirtyReason::UserEdit);
    }
    // Local properties share the geometry commit point: a host write failure drops `locals`. No
    // revision bump here (geometry already bumped); a local-only batch writes nothing to the host
    // but still re-projects, so it merges in the same transaction and `prepare()` runs below.
    if result.is_ok() && !locals.is_empty() {
        let changed = {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            let mut changed = false;
            for (item, local) in locals {
                let entry = edits.clip_local.entry(item).or_default();
                if *entry != local {
                    *entry = local;
                    changed = true;
                }
            }
            if changed {
                edits.revision = edits
                    .revision
                    .checked_add(1)
                    .ok_or("edit revision exhausted")?;
            }
            changed
        };
        if changed {
            document.notify_render_input_changed(RenderDirtyReason::UserEdit);
        }
    }
    let result = match result {
        Ok(()) => Ok(()),
        Err(error) => {
            // Roll back so that "rejected" means "unchanged" (clips 1..N-1 are already on the
            // host when clip N fails). Undo structure first, then numbers: a chunk write-back
            // already undid its clip's numbers.
            let mut rollback_errors: Vec<String> = Vec::new();
            for (target, write) in applied_structural.iter().rev() {
                let rollback = match write {
                    DirectionWrite::Chunk { original } => {
                        target.set_item_state_chunk(original, &authorized)
                    }
                    DirectionWrite::Action { before, take } => {
                        // Undo on the take it was applied to: the bound take uses the original
                        // entry; a sibling's direction action is toggled back on that same take
                        // pointer
                        // (undoing on the active take would flip a take the user never touched).
                        if *take == target.bound_take() {
                            target.apply_take_direction(*before, &authorized)
                        } else {
                            target.apply_take_direction_on(*take, *before, &authorized)
                        }
                    }
                };
                if let Err(rollback) = rollback {
                    rollback_errors.push(rollback);
                }
            }
            // Sibling take channel modes are restored to the old values. They write another take;
            // a chunk rollback already undid them with the whole original text, so only items
            // without a chunk write-back need it.
            for (target, take, old) in applied_take_modes.iter().rev() {
                let covered_by_chunk = applied_structural.iter().any(|(done, write)| {
                    matches!(write, DirectionWrite::Chunk { .. }) && done.same_item(target)
                });
                if covered_by_chunk {
                    continue;
                }
                if let Err(rollback) =
                    target.set_take_pointer_value(*take, c"I_CHANMODE", *old as f64, &authorized)
                {
                    rollback_errors.push(rollback);
                }
            }
            let numeric: Vec<(&ClipEdit, &HostClipTarget)> = applied
                .iter()
                .filter(|(_, target)| {
                    // A chunk write-back covers the whole item and already undid the numbers; the
                    // action path only changed direction, so position / length / SOFFS still
                    // roll back field by field.
                    !applied_structural.iter().any(|(done, write)| {
                        matches!(write, DirectionWrite::Chunk { .. }) && done.same_item(target)
                    })
                })
                .copied()
                .collect();
            if let Err(rollback) = restore_applied_geometry(&numeric, &authorized) {
                rollback_errors.push(rollback);
            }
            if rollback_errors.is_empty() {
                Err(format!(
                    "host clip edit rolled back; nothing was changed ({error})"
                ))
            } else {
                Err(format!(
                    "host clip edit failed and could not be rolled back; use host Undo ({error}; rollback: {})",
                    rollback_errors.join("; ")
                ))
            }
        }
    };
    drop(undo);
    // The completion gate compares the editor timeline, whose take-level facts update through a
    // throttled path: pull the new geometry synchronously and clear `ui_inventory_sampled_at`, or
    // the manifest refresh early-exits on the pre-write sample. See docs page.
    if result.is_ok() {
        if let Ok(document) = owner.editor_document() {
            // One single entry: the manifest sample time, geometry cache and presentation
            // generation must be invalidated together, or `HostEditReceipt` reads pre-write
            // geometry and
            // reports a successful write-back as "host did not catch up".
            ExtensionOwner::note_host_write_completed(&document);
        }
        owner.refresh_host_transport();
    }
    result.map_err(|error| format!("host clip edit failed (Undo block retained): {error}"))
}

/// Which path a direction write-back took. Rollback differs: a chunk write-back restores the whole
/// item text (this batch's numbers too), while a host action only changed direction.
enum DirectionWrite {
    Chunk {
        original: String,
    },
    /// The host's own action; rolled back by toggling again per `before`. `take` records which
    /// take it acted on (bound or sibling): undoing on another take would flip one the user never
    /// touched.
    Action {
        before: bool,
        take: usize,
    },
}

/// Writes a take's playback direction to the host, by whole-chunk rewrite
/// ([`super::source_direction::rewrite_take_direction`]) or by the host's own `Item properties:
/// Toggle take reverse` action (the host refuses to rebuild an item with an online ARA FX, see
/// [`super::take_env`]). The result is verified after writing; a mismatch errors and the caller
/// rolls the batch back. Path choice: docs page.
fn write_take_direction(
    target: &HostClipTarget,
    direction: &super::source_direction::DirectionEdit,
    authorized: &impl Fn() -> bool,
) -> Result<DirectionWrite, String> {
    let expected = direction.section.is_some();
    if !target.hosts_this_instance() {
        let original = target.item_state_chunk(authorized)?;
        let rewritten = super::source_direction::rewrite_take_direction(
            &original,
            &target.geometry.take_id,
            direction,
        )?;
        match target.set_item_state_chunk(&rewritten, authorized) {
            Ok(()) => {
                if target.reversed_now(authorized)? != expected {
                    return Err("the host did not apply the requested take direction".into());
                }
                return Ok(DirectionWrite::Chunk { original });
            }
            Err(error) if error == super::write::ITEM_STATE_REFUSED => {
                crate::log_line(&format!(
                    "[ara] the host refused the item state ({error}); \
                     writing the take direction through its own action"
                ));
            }
            Err(error) => return Err(error),
        }
    }
    let before = target.reversed_now(authorized)?;
    target.apply_take_direction(expected, authorized)?;
    // SOFFS is pinned by the model: the host toggle mirrors `D_STARTOFFS` against its own old value
    // (this batch has not written it yet); pinning the `DirectionEdit` value keeps the round trip
    // independent of the host's state (measured: the setter works on reversed sections).
    target.set_take(c"D_STARTOFFS", direction.s_offs, authorized)?;
    if target.reversed_now(authorized)? != expected {
        return Err("the host did not apply the requested take direction".into());
    }
    Ok(DirectionWrite::Action {
        before,
        take: target.bound_take(),
    })
}

/// Writes already-written clips back to the pre-edit geometry (position / length / source start
/// only). Volume and fades are not rolled back: their original values sit in two host fields and
/// only the kernel `before` is at hand here; writing from the wrong source is worse than none.
/// Such failures are still reported and the Undo block is kept.
fn restore_applied_geometry(
    applied: &[(&ClipEdit, &HostClipTarget)],
    authorized: &impl Fn() -> bool,
) -> Result<(), String> {
    let mut first_error: Option<String> = None;
    for (edit, target) in applied.iter().rev() {
        let before = &edit.before;
        let restore = (|| -> Result<(), String> {
            if let Some(offset) = host_start_offset(before) {
                target.set_take(c"D_STARTOFFS", offset, authorized)?;
            }
            target.set_item(c"D_POSITION", before.start_sec, authorized)?;
            target.set_item(c"D_LENGTH", before.length_sec, authorized)?;
            target.update(authorized)
        })();
        if let Err(error) = restore {
            first_error.get_or_insert(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fade_axis_validation_tests;
