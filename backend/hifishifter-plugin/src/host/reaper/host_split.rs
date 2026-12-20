//! Original GUI split writes only the owning REAPER item; success needs whole-batch preflight,
//! a host Undo block and a real two-part readback.
use super::HostClipTarget;
use crate::editor::session::EditorSession;
use crate::host::geometry::{host_value_compatible, HostClipGeometry};
use crate::render::{
    document::DocumentSession,
    extension::{ExtensionOwner, RenderDirtyReason},
};
use hifishifter_kernel::state::Clip;
use hifishifter_plugin_core::sync::{self, MutexExt, DOCUMENT_TRANSACTION};
use serde_json::{json, Value};
use std::sync::Arc;

pub(crate) struct SplitPlan {
    clips: Vec<(String, Clip)>,
    position: f64,
}
pub(crate) struct SplitReceipt {
    pairs: Vec<(HostClipGeometry, HostClipGeometry)>,
}

impl EditorSession {
    /// Plans with the current GUI identity; no host-unrelated UUID in the private timeline.
    pub(crate) fn plan_host_split(
        &self,
        command: &str,
        input: &Value,
    ) -> Result<SplitPlan, String> {
        let position = input["splitSec"]
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or("finite splitSec required")?;
        let ids = if command == "split_clip" {
            vec![input["clipId"].as_str().ok_or("clipId missing")?.to_owned()]
        } else {
            input["clipIds"]
                .as_array()
                .ok_or("clipIds missing")?
                .iter()
                .map(|v| v.as_str().map(str::to_owned).ok_or("invalid clipId"))
                .collect::<Result<Vec<_>, _>>()?
        };
        if ids.is_empty() || ids.len() > 512 {
            return Err("split batch must contain 1..512 clips".into());
        }
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let mut seen = std::collections::HashSet::new();
        let mut clips = Vec::new();
        for id in ids {
            if !seen.insert(id.clone()) {
                return Err("duplicate clip in split batch".into());
            }
            let clip = timeline
                .clips
                .iter()
                .find(|clip| clip.id == id)
                .ok_or("unknown GUI clip")?;
            if position <= clip.start_sec + 1e-6
                || position >= clip.start_sec + clip.length_sec - 1e-6
            {
                return Err("split position must be inside every selected clip".into());
            }
            let native = id
                .strip_prefix(&self.namespace)
                .ok_or("clip belongs to another editor session")?
                .to_owned();
            clips.push((native, clip.clone()));
        }
        Ok(SplitPlan { clips, position })
    }
}

/// Splits only if every item's current source window/rate matches; on failure the real host
/// Undo is kept and success is not faked.
pub(crate) fn execute(
    owner: &Arc<ExtensionOwner>,
    plan: SplitPlan,
    authorized: &impl Fn() -> bool,
) -> Result<SplitReceipt, String> {
    let document = owner.editor_document()?;
    if !owner
        .project_history_host()
        .is_some_and(|host| host.can_split_clips())
    {
        return Err("host split capability unavailable".into());
    }
    let mut targets: Vec<HostClipTarget> = Vec::new();
    for (native, before) in &plan.clips {
        if !authorized() {
            return Err(format!(
                "host split: {}",
                crate::editor::errors::LEASE_REVOKED.message
            ));
        }
        let target = owner.host_edit_target(native)?.current(authorized)?;
        let g = &target.geometry;
        if !g.markers.is_empty() {
            return Err("nonlinear host split is not supported".into());
        }
        // Convert the source window to the forward domain before comparing:
        // `g.source_start_sec` is host-mirror domain (reversed: D_STARTOFFS = D - forward end),
        // `before.source_start_sec` is forward domain. Comparing raw would reject every
        // reversed clip as "host changed".
        let host_source_start = super::host_edit::host_forward_window_start(
            g,
            hifishifter_kernel::state::clip_source_media_duration_sec(before),
        )
        // No window => refuse to split (same rule as `host_edit`: the two domains must not mix).
        .ok_or(
            "the host take window is not resolvable (direction or mirror axis missing);              refresh the plugin window before splitting a reversed take",
        )?;
        if [
            (g.start_sec, before.start_sec),
            (g.duration_sec, before.length_sec),
            (host_source_start, before.source_start_sec),
            (g.playback_rate, before.playback_rate as f64),
        ]
        .iter()
        .any(|(a, b)| !host_value_compatible(*a, *b))
        {
            return Err("host clip changed before split; refresh required".into());
        }
        if targets
            .first()
            .is_some_and(|first| !first.same_project(&target))
        {
            return Err("split batch spans multiple projects".into());
        }
        if targets
            .iter()
            .any(|other| other.geometry.item_id == g.item_id)
        {
            return Err("duplicate host item in split batch".into());
        }
        targets.push(target);
    }
    let mut pairs = Vec::new();
    let total = targets.len();
    for target in targets {
        // The host splits one item at a time with no dry run, so when item N fails the first N-1
        // are really split: report the done count and the recovery step. No auto-undo: the batch
        // sits in one host Undo block (`begin_request` in `client.rs`) that the caller closes; a
        // blind `Undo_DoUndo` here could be rejected or undo the user's previous edit.
        let done = pairs.len();
        let pair = target
            .split_at(plan.position, authorized)
            .map_err(|error| {
                format!(
                "host split failed after {done} of {total} item(s) were already split: {error}; \
                 one undo step in the host reverts the batch"
            )
            })?;
        // Curves need no handling: a split moves nothing in project time, so both halves keep
        // their runs and lines on both sides are the default result. Only bump the revision so
        // the edit generation records a user action (drives undo points and auto-render).
        {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            edits.revision = edits
                .revision
                .checked_add(1)
                .ok_or("edit revision exhausted")?;
        }
        // Media lineage: the right half has no region of its own but shares the parent's file,
        // which ARA already authorized. Recording the edge shows the waveform at once instead of
        // the "waiting for REAPER audio" placeholder (see `DocumentSession::split_media_from`).
        document
            .split_media_from
            .lock_or_recover()
            .insert(pair.1.item_id.clone(), pair.0.item_id.clone());
        pairs.push(pair);
    }
    // A split is also a host write-back: recapture both halves' geometry now; the right
    // half's media identity (`split_media_from`) is projected only after the presentation
    // generation moves.
    ExtensionOwner::note_host_write_completed(&document);
    owner.refresh_host_transport();
    document.notify_render_input_changed(RenderDirtyReason::UserEdit);
    Ok(SplitReceipt { pairs })
}

impl SplitReceipt {
    /// The selected-right-half receipt is filled only after both halves resolve by real GUID
    /// and the source window/length read back.
    pub(crate) fn matches(
        &self,
        document: &DocumentSession,
        namespace: &str,
        payload: &mut Value,
    ) -> bool {
        let mut created = Vec::new();
        for (left, right) in &self.pairs {
            for (is_right, g) in [(false, left), (true, right)] {
                let Some(native) = document.gui_clip_for_host_item(&g.item_id) else {
                    return false;
                };
                let id = format!("{namespace}{native}");
                let Some(clip) = payload["clips"]
                    .as_array()
                    .and_then(|clips| clips.iter().find(|clip| clip["id"] == id))
                else {
                    return false;
                };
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
                if is_right {
                    created.push(id);
                }
            }
        }
        payload["created_clip_ids"] = json!(created);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Boundary, duplicate, foreign-session and stale-source-window cases fail before writing;
    /// planning must not modify the private model.
    #[test]
    fn host_split_planning_rejects_invalid_batches_without_mutation() {
        let (_model, owner, _id) = crate::test_support::fixture();
        let editor = owner.editor_session().unwrap();
        editor.ensure_loaded(false).unwrap();
        let clip = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .clone();
        let mid = clip.start_sec + clip.length_sec / 2.;
        assert!(editor
            .plan_host_split("split_clip", &json!({"clipId":clip.id,"splitSec":mid}))
            .is_ok());
        for position in [clip.start_sec, clip.start_sec + clip.length_sec] {
            assert!(editor
                .plan_host_split("split_clip", &json!({"clipId":clip.id,"splitSec":position}))
                .is_err());
        }
        assert!(editor
            .plan_host_split(
                "split_clips_at",
                &json!({"clipIds":[clip.id,clip.id],"splitSec":mid})
            )
            .is_err());
        assert_eq!(
            editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips
                .len(),
            1
        );
        editor.close();
    }
    /// The new GUID comes through the raw SplitMediaItem binding; source start advances by rate,
    /// and the private timeline is not edited to fake a readback.
    #[test]
    fn host_split_native_returns_distinct_item_guids_and_keeps_source_window() {
        let (model, owner, _id) = crate::test_support::fixture();
        let document = model.session();
        let host = crate::host::reaper::MockHost::new();
        host.enable_split();
        host.clear_markers();
        host.set_value("D_POSITION", 0.);
        host.set_value("D_LENGTH", 4. / 44100.);
        host.set_value("D_PLAYRATE", 1.);
        host.set_value("D_STARTOFFS", 0.);
        unsafe {
            owner.bind_host_adapter(host.context());
        }
        owner.refresh_host_transport();
        let editor = owner.editor_session().unwrap();
        editor.ensure_loaded(false).unwrap();
        let clip = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .clone();
        let plan = editor
            .plan_host_split(
                "split_clip",
                &json!({"clipId":clip.id,"splitSec":2./44100.}),
            )
            .unwrap();
        host.reset();
        let receipt = execute(&owner, plan, &|| document.is_alive()).unwrap();
        let (left, right) = &receipt.pairs[0];
        assert_ne!(left.item_id, right.item_id);
        assert!((left.duration_sec - 2. / 44100.).abs() < 1e-10);
        assert!((right.source_start_sec - 2. / 44100.).abs() < 1e-10);
        assert_eq!(
            host.calls()
                .iter()
                .filter(|name| *name == "split-item")
                .count(),
            1
        );
        assert_eq!(
            editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips
                .len(),
            1,
            "fixture未模拟ARA创建，不能假装已看见两段"
        );
        document.close();
    }
}
