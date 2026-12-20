use super::*;
use hifishifter_plugin_core::sync;
use serde_json::json;
/// Clip volume writes the real item D_VOL, zero included; take volume/polarity cannot be written
/// and a local gain must not pose as success.
#[test]
fn host_clip_gain_writes_item_volume_and_preserves_take_polarity() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_take_volume(-0.25);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
    for gain in [0.5, 0.] {
        let plan = editor
            .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"itemGain":gain}))
            .unwrap();
        let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
        host.reset();
        execute(&owner, plan, || document.is_alive()).unwrap();
        let native = clip.id.strip_prefix(&editor.namespace).unwrap();
        let g = owner.host_edit_target(native).unwrap().geometry;
        assert_eq!(g.item_gain, gain);
        assert_eq!(g.take_gain, -0.25);
        assert!(host.calls().contains(&"write-item:D_VOL".into()));
        assert!(!host.calls().iter().any(|call| call == "write-take:D_VOL"));
        // The payload follows the real `TimelineClip` shape: `clip_gain` (item layer) and `gain`
        // (active take projection). Only the item layer changes, so `gain` keeps the fixture value.
        let payload = json!({"clips":[{"id":clip.id,"start_sec":clip.start_sec,"length_sec":clip.length_sec,
                "source_start_sec":clip.source_start_sec(),"playback_rate":clip.playback_rate(),"track_id":clip.track_id,
                "clip_gain":gain,"gain":clip.gain(),
                // A real payload always carries these two (`decorate_host_*` reads geometry and
                // take) and the gate judges direction/loop by them; without them it is no "echo".
                "reversed":clip.reversed(),"loop_enabled":clip.loop_enabled()}]});
        assert!(receipt.matches(&payload), "{receipt:?} vs {payload}");
        let mut stale = payload;
        stale["clips"][0]["clip_gain"] = json!(1.);
        assert!(!receipt.matches(&stale), "item 增益的陈旧回显必须被门拦下");
    }
    // A negative take value is legal in the model (polarity) but the REAPER write path must reject it.
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"gain":-1.}))
        .expect("model accepts a signed take gain");
    assert!((plan.edits[0].after.take_gain() + 1.0).abs() < 1e-6);
    assert!(execute(&owner, plan, || document.is_alive()).is_err());
    // +24 dB (linear 16) must be accepted: REAPER's item gain limit is +24.08 dB, while the old
    // bound 4.0 (+12 dB) rejected any louder clip. Call `patch` directly: this pins the range
    // criterion without a host fixture (`plan_host_edit` also queries host geometry).
    assert!(patch(&json!({"clipId":clip.id,"gain":16.})).is_ok());
    // Rejected only above the host's own limit.
    assert!(patch(&json!({"clipId":clip.id,"gain":17.})).is_err());
    document.close();
}

/// Invariant: `takeGain` writes only the take layer and leaves the item layer untouched. The two
/// layers are two knobs in REAPER (item `D_VOL` / take `D_VOL`) that differ by a prefix in the
/// payload; a bare `gain` once changed the take when the timeline knob was turned.
#[test]
fn the_take_gain_key_writes_only_the_take_layer() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_take_volume(0.25);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
    // Record the item layer first: the baseline must be the pre-write host reading, not the
    // kernel clip value (they may differ in the fixture).
    let native = clip.id.strip_prefix(&editor.namespace).unwrap();
    let item_before = owner.host_edit_target(native).unwrap().geometry.item_gain;
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"takeGain":4.0}))
        .unwrap();
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    assert!(
        host.calls().contains(&"write-take:D_VOL".into()),
        "take 层必须走 take 的 D_VOL：{:?}",
        host.calls()
    );
    assert!(
        !host.calls().iter().any(|call| call == "write-item:D_VOL"),
        "item 层一位都不许动：{:?}",
        host.calls()
    );
    let g = owner.host_edit_target(native).unwrap().geometry;
    assert_eq!(g.take_gain, 4.0);
    assert!(
        (g.item_gain - item_before).abs() < 1e-9,
        "item 层保持原值：{} -> {}",
        item_before,
        g.item_gain
    );
    document.close();
}
/// Regression: a stale echo is corrected by `after` before reaching the frontend (see
/// `workspace::the_item_gain_the_ui_reads_is_projected_into_the_payload` for the projection half):
/// `overlay` overlays only the bits the patch wrote; unwritten bits keep trusting the host.
#[test]
fn a_stale_echo_is_repaired_before_the_ui_applies_it() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"itemGain":1.7}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    // Echo: `clip_gain` still at the old value; `start_sec` differs from the model (the host
    // snapped it to a grid point).
    let host_snapped_start = clip.start_sec + 0.125;
    let mut payload = json!({"clips":[{
        "id":clip.id,
        "start_sec":host_snapped_start,
        "length_sec":clip.length_sec,
        "source_start_sec":clip.source_start_sec(),
        "playback_rate":clip.playback_rate(),
        "track_id":clip.track_id,
        "clip_gain":1.0,
        "gain":clip.gain(),
        "reversed":clip.reversed(),
        "loop_enabled":clip.loop_enabled(),
    }]});
    let diverged = receipt.divergences(&payload);
    assert!(
        diverged.iter().any(|line| line.contains("clip_gain")),
        "陈旧回显必须被**看见**（诊断），实际：{diverged:?}"
    );
    receipt.overlay(&mut payload);
    // `clip_gain` is f32 in the kernel (1.7 becomes 1.700000047... in JSON): compare with tolerance.
    let written = payload["clips"][0]["clip_gain"].as_f64().unwrap();
    assert!(
        (written - 1.7).abs() < 1e-6,
        "前端读的就是这一栏：载荷必须带着我们写下去的值（实际 {written}）"
    );
    assert_eq!(
        payload["clips"][0]["start_sec"],
        json!(host_snapped_start),
        "本次补丁没写过 start_sec，宿主真值不得被快照覆盖"
    );
    // After the overlay the written bits must not diverge; remaining divergence may only be
    // host-owned unwritten fields (here the snapped `start_sec`): echo is for diagnostics only.
    let remaining = receipt.divergences(&payload);
    assert!(
        !remaining.iter().any(|line| line.contains("clip_gain")),
        "写过的位覆盖之后不得再有分歧：{remaining:?}"
    );
    assert!(
        remaining.iter().all(|line| line.contains("start_sec")),
        "覆盖只碰本次写过的位：{remaining:?}"
    );
    document.close();
}

/// Regression: fields the patch did not write must not report divergence. On site +12 dB then reset
/// logged two mirror-image lines (`gain=4.0 expected 1.0` / `gain=1.0 expected 4.0`): the knob wrote
/// `item_gain`, `gain` (take layer) did not move, and the receipt compared the pre-patch take gain
/// with the post-write payload. A receipt only answers whether the bits we wrote caught up.
#[test]
fn an_untouched_field_never_reports_a_divergence() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"itemGain":4.0}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let mut payload = crate::editor::commands::payload(&editor, false).unwrap();
    // The payload is the post-write projection: the take layer differs from the pre-patch model
    // value (the host's real take volume).
    payload["clips"][0]["gain"] = json!(0.5);
    let diverged = receipt.divergences(&payload);
    // The message carries the layer name: `take(gain)` and `item(clip_gain)` differ by one prefix in
    // the payload and the on-site mirror readings took a whole round to attribute.
    assert!(
        !diverged.iter().any(|line| line.contains("take(gain)")),
        "take 层没被这次补丁写过，不得拿它报分歧：{diverged:?}"
    );
    assert!(
        diverged.iter().any(|line| line.contains("item(clip_gain)")),
        "写过的位仍然必须被看见，且必须带层名：{diverged:?}"
    );
    let layers = receipt
        .gain_layers(&payload)
        .expect("增益分歧必须带三层对账行");
    assert!(layers.contains("kernel{item="), "{layers}");
    assert!(layers.contains("take="), "{layers}");
    assert!(layers.contains("payload{item="), "{layers}");
    assert!(layers.contains("host{item="), "{layers}");
    document.close();
}

/// S1: after a panic poisons the editor timeline, a half-written state must not edit the host:
/// planning must refuse.
#[test]
fn a_poisoned_editor_timeline_refuses_host_edits() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .id
        .clone();
    // Panic while holding the lock on another thread => poisons the timeline lock (simulating a
    // thread crashing mid-write).
    let poisoned = Arc::clone(&editor);
    let _ = std::thread::spawn(move || {
        let _guard = poisoned
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        panic!("poison the editor timeline");
    })
    .join();
    assert!(editor.timeline.is_poisoned(), "前提：时间线锁被毒化");
    let error = match editor.plan_host_edit("set_clip_state", &json!({"clipId":clip_id,"gain":0.5}))
    {
        Ok(_) => panic!("毒化后必须拒绝写回宿主"),
        Err(error) => error,
    };
    assert!(error.contains("refresh required"), "{error}");
}
/// Planning reuses the original Clip x Take rate and rejects illegal/unknown fields for the whole
/// batch before any host write.
#[test]
fn host_edit_planning_preserves_effective_rate_and_rejects_unknown_batch_fields() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"lengthSec":1.,"clipPlaybackRate":2.}),
        )
        .unwrap();
    assert_eq!(plan.edits[0].after.playback_rate(), 2.);
    assert_eq!(plan.edits[0].after.length_sec, 1.);
    // Reverse is no longer rejected at planning: direction is a structural write-back
    // (`source_direction`) and writability is decided at execution by `can_reverse_clips`.
    assert!(editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .is_ok());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"reversed":false})
        )
        .is_ok());
    // A looped source can be planned: `B_LOOPSRC` is a pure item property, matching kernel semantics.
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"loopEnabled":true})
        )
        .is_ok());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"loopEnabled":false})
        )
        .is_ok());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostGroupId":1234})
        )
        .is_ok());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"name":"renamed active take"})
        )
        .is_ok());
    assert!(editor.plan_host_edit("set_clips_state_bulk",&json!({"updates":[{"clipId":clip.id,"startSec":1.},{"clipId":"other","lengthSec":-1.}]})).is_err());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInShape":99.})
        )
        .is_err());
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .start_sec,
        clip.start_sec,
        "纯规划不得修改actor私有几何"
    );
    editor.close();
}
/// A loop clip's slip submit must not derive the length from `(end - start) / rate`: loop source
/// bounds are wrap-phase anchors (end < start is legal). The kernel rewrites the window from
/// "start + length x rate", so this pins start unchanged and span equal to the consumed material.
#[test]
fn a_loop_slip_with_a_wrapped_window_keeps_its_length() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    // Wrapped window: media length 2.0, slip pushes the window past the file head, end(0.4) <
    // start(1.6): the shape of the frontend `computeSlipWindow` modulo output.
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({
                "clipId": clip.id,
                "loopEnabled": true,
                "sourceStartSec": 1.6,
                "sourceEndSec": 0.4
            }),
        )
        .expect("loop 的回绕窗口必须被接受");
    let edit = &plan.edits[0];
    assert!(edit.after.loop_enabled(), "补丁打开循环源");
    assert!(
        (edit.after.length_sec - clip.length_sec).abs() < 1e-9,
        "slip 不改长度：before={:?} after={:?}",
        clip.length_sec,
        edit.after.length_sec
    );
    assert!(
        (edit.after.source_start_sec() - 1.6).abs() < 1e-9,
        "回绕锚点必须原样入库：{:?}",
        edit.after.source_start_sec()
    );
    let consumed = clip.length_sec * f64::from(clip.playback_rate());
    assert!(
        (edit.after.source_end_sec() - (1.6 + consumed)).abs() < 1e-9,
        "回绕窗口必须被修成一条跨度一致的正向窗口：{:?}",
        (edit.after.source_start_sec(), edit.after.source_end_sec())
    );
    editor.close();
}

/// Uses the production clip routing, official typed getter/setter and Undo block; assigning the
/// private timeline is not treated as sync.
#[test]
fn host_edit_writes_directly_bound_item_under_one_project_undo_block() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"startSec":3.,"lengthSec":8./44100.,"clipPlaybackRate":0.5}),
        )
        .unwrap();
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    let calls = host.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|name| name.as_str() == "undo-begin")
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|name| name.as_str() == "undo-end")
            .count(),
        1
    );
    assert!(calls.contains(&"write-item:D_POSITION".into()));
    assert!(calls.contains(&"write-take:D_PLAYRATE".into()));
    let geometry = owner.host_geometry().unwrap_err();
    assert!(
        geometry.to_string().contains("incompatible"),
        "未模拟ARA回流，不能伪造已同步模型"
    );
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .start_sec,
        0.
    );
    document.close();
}
/// An old snapshot still being ok must not end a move; length / rate / fade width must read back
/// exactly, and a missing clip cannot succeed.
#[test]
fn host_edit_receipt_rejects_readable_old_geometry_and_waits_for_widths() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"startSec":3.,"fadeInSec":0.2}),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let mut payload = crate::editor::commands::payload(&editor, false).unwrap();
    assert!(!receipt.matches(&payload));
    payload["clips"][0]["start_sec"] = json!(3.);
    assert!(!receipt.matches(&payload));
    payload["clips"][0]["fade_in_sec"] = json!(0.2);
    assert!(receipt.matches(&payload), "{receipt:?} vs {payload}");
    payload["clips"][0]["id"] = json!("other");
    assert!(!receipt.matches(&payload));
    editor.close();
}
/// Invariant: the completion gate and the write pre-check share one tolerance. The pre-check uses
/// `host_value_compatible` (relative `1e-6 + 1e-9 * max`) while the gate once used a pure absolute
/// `1e-6`, making "write accepted but the gate says the host has not caught up" possible
/// (`geometry_waiting` stuck true). `playback_rate` is f32 in the kernel, ~1e-7 relative round-trip
/// error against REAPER's f64.
#[test]
fn host_edit_receipt_uses_the_same_tolerance_as_the_writeback_precheck() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"startSec":3.}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let mut payload = crate::editor::commands::payload(&editor, false).unwrap();
    payload["clips"][0]["start_sec"] = json!(3.);
    assert!(receipt.matches(&payload));

    // An f32-round-trip relative error must still count as "the host caught up".
    payload["clips"][0]["start_sec"] = json!(3. * (1.0 + 1e-7));
    assert!(
        receipt.matches(&payload),
        "f32 往返误差不得把完成门判成失败，否则每次编辑都会报\"音频块编辑被拒绝\""
    );

    // A real move (1e-4 s, about 4 samples at 44.1k) must still be rejected.
    payload["clips"][0]["start_sec"] = json!(3.0001);
    assert!(!receipt.matches(&payload), "真实几何变化不得被容差吞掉");
    editor.close();
}
/// Invariant: per-clip properties the host cannot express are no longer rejected whole; they land
/// in the local authority and are not written to the host. `color` / `formantMorph` were outside the
/// `patch()` allow-list ("host clip property is not yet writable: color"). They are plugin-owned,
/// accepted into `EditState::clip_local` (as `fades`) and re-seeded by the shared projection;
/// `formant_morph` also feeds rendering and must survive rebuilds.
#[test]
fn host_edit_accepts_plugin_local_clip_properties_without_writing_the_host() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();

    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"color":"#123456","formantMorph":{"enabled":true}}),
        )
        .expect("插件自有属性不得被拒");
    assert_eq!(plan.edits[0].patch.color.as_deref(), Some("#123456"));
    assert!(
        plan.edits[0]
            .patch
            .formant_morph
            .as_ref()
            .is_some_and(|morph| morph.enabled),
        "formantMorph 必须能反序列化进 patch"
    );
    // They are not host fields: the write plan must hold no matching host property name (`patch()`
    // accepts implemented writable keys only; the host side is decided by the `execute_managed` list).
    assert!(
        !plan.edits[0]
            .patch
            .color
            .as_deref()
            .is_some_and(|color| color.contains("D_")),
        "颜色不得被当成宿主属性"
    );
    editor.close();
}
/// Regression: an auto-fade write-back must be confirmed by the gate within one round (the
/// `D_FADE*LEN_AUTO` readings do not advance `GetProjectStateChangeCount`). Pins: (1) both AUTO
/// fields are written and read back; (2) the gate matches the same payload at once.
#[test]
fn host_edit_auto_fade_round_trips_and_the_receipt_matches_at_once() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit(
            "set_clip_state",
            &json!({
                "clipId": clip.id,
                "autoFadeInSec": 0.2,
                "autoFadeOutSec": 0.25,
            }),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    // (1) Both values were really written on the host.
    assert_eq!(host.item_value("D_FADEINLEN_AUTO"), Some(0.2));
    assert_eq!(host.item_value("D_FADEOUTLEN_AUTO"), Some(0.25));
    // (2) The gate matches the same payload at once: no need to wait for the next geometry refresh.
    let payload = json!({"clips":[{
        "id": clip.id,
        "start_sec": clip.start_sec,
        "length_sec": clip.length_sec,
        "source_start_sec": clip.source_start_sec(),
        "playback_rate": clip.playback_rate(),
        "track_id": clip.track_id,
        "clip_gain": clip.clip_gain,
        "gain": clip.gain(),
        "reversed": clip.reversed(),
        "loop_enabled": clip.loop_enabled(),
        "auto_fade_in_sec": 0.2,
        "auto_fade_out_sec": 0.25,
    }]});
    assert!(
        receipt.matches(&payload),
        "自动淡化的完成门必须一轮内匹配：{receipt:?} vs {payload}"
    );
    // Control: the old value must not pass (else the gate is meaningless for auto fade).
    let mut stale = payload;
    stale["clips"][0]["auto_fade_in_sec"] = json!(0.0);
    assert!(!receipt.matches(&stale), "自动淡化的陈旧回显必须被门拦下");
    document.close();
}

/// Regression: a geometry write must also pin both auto fades, after `D_POSITION`. REAPER writes
/// `*_AUTO` (project auto-crossfade) the moment `D_POSITION` lands; the plugin must restore the
/// model value in the same write so the intermediate state is never read.
#[test]
fn a_move_writes_the_auto_fades_in_the_same_patch() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
    // (1) The host decided on its own first (real shape: REAPER wrote 1.0 by auto-crossfade). The
    // model holds the fixture's cold-seed 0.4, never written by the plugin: exactly the case where a
    // move must pull the host back to the model value together with geometry.
    host.set_value("D_FADEINLEN_AUTO", 1.0);
    host.set_value("D_FADEOUTLEN_AUTO", 1.0);
    host.reset();
    // (2) The plugin changes geometry only: the patch has no auto fields.
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId": clip.id, "startSec": 1.0}),
        )
        .unwrap();
    execute(&owner, plan, || document.is_alive()).unwrap();
    assert_eq!(
        host.item_value("D_FADEINLEN_AUTO"),
        Some(0.4),
        "移动必须把宿主的 auto 拉回**模型**值"
    );
    assert_eq!(host.item_value("D_FADEOUTLEN_AUTO"), Some(0.5));
    let calls = host.calls();
    let position = calls
        .iter()
        .position(|call| call == "write-item:D_POSITION");
    let auto = calls
        .iter()
        .position(|call| call == "write-item:D_FADEINLEN_AUTO");
    assert!(
        position.is_some() && auto.is_some() && position < auto,
        "auto 必须写在 D_POSITION 之后、同一次写入里：{calls:?}"
    );
    document.close();
}
/// A width patch redundantly carrying the original shape needs no delegation; actually changing the
/// shape keeps its explicit responsibility gate.
#[test]
fn host_edit_fade_width_writes_reaper_without_delegation_or_redundant_shape() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
    let plan=editor.plan_host_edit("set_clip_state",&json!({"clipId":clip.id,"fadeInSec":0.00002,"fadeOutSec":0.00003,
            "autoFadeInSec":0.,"autoFadeOutSec":0.,"fadeInShape":clip.fade_in_shape,"fadeOutShape":clip.fade_out_shape,
            "fadeInDir":clip.fade_in_dir,"fadeOutDir":clip.fade_out_dir})).unwrap();
    assert!(plan.edits[0].patch.fade_in_shape.is_none());
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    let calls = host.calls();
    for field in [
        "D_FADEINLEN",
        "D_FADEOUTLEN",
        "D_FADEINLEN_AUTO",
        "D_FADEOUTLEN_AUTO",
    ] {
        assert!(calls.contains(&format!("write-item:{field}")));
    }
    assert!(!calls
        .iter()
        .any(|call| call.starts_with("write-item:D_FADEINDIR")
            || call.starts_with("write-item:C_FADE")));
    // Curvature and S land on the new axes; shape presets are writable too, as a (curvature, S) pair.
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInDir":0.5,"fadeInS":-0.25}),
        )
        .unwrap();
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    let calls = host.calls();
    assert!(calls.contains(&"write-item:D_FADEINDIR_NEW".to_string()));
    assert!(calls.contains(&"write-item:D_FADEINDIR2_NEW".to_string()));
    assert_eq!(host.item_value("D_FADEINDIR_NEW"), Some(0.5));
    assert_eq!(host.item_value("D_FADEINDIR2_NEW"), Some(-0.25));
    // The old axes must not be changed on the side: they are not authoritative.
    assert!(!calls.contains(&"write-item:D_FADEINDIR".to_string()));
    assert!(!calls.contains(&"write-item:C_FADEINSHAPE".to_string()));

    // Shape preset: writing `fadeInShape` writes both new-axis components, values from the measured
    // table (preset 3 "steep convex" = `(curvature 1, S 0)`). A `fadeInDir` in the same patch does
    // not take part: it is HFS's own default dir (another parameterization) and would turn it into
    // preset 4 `(-1, 0)`.
    host.set_value("D_FADEINDIR_NEW", -0.2);
    host.set_value("D_FADEINDIR2_NEW", -0.3);
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInShape":3.,"fadeInDir":-1.}),
        )
        .unwrap();
    assert_eq!(plan.edits[0].patch.fade_in_shape, Some(3.));
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    let calls = host.calls();
    assert!(calls.contains(&"write-item:D_FADEINDIR_NEW".to_string()));
    assert!(calls.contains(&"write-item:D_FADEINDIR2_NEW".to_string()));
    assert_eq!(host.item_value("D_FADEINDIR_NEW"), Some(1.));
    assert_eq!(host.item_value("D_FADEINDIR2_NEW"), Some(0.));
    assert!(!calls.contains(&"write-item:D_FADEINDIR".to_string()));
    assert!(!calls.contains(&"write-item:C_FADEINSHAPE".to_string()));

    // Shape + S sent together: S must not be silently swallowed by the shape branch (it used to be
    // `continue`d). Preset 5 carries S=0.5; an explicit 0.9 in the patch is written as 0.9.
    host.set_value("D_FADEINDIR_NEW", -0.2);
    host.set_value("D_FADEINDIR2_NEW", -0.3);
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInShape":5.,"fadeInS":0.9}),
        )
        .unwrap();
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    assert_eq!(
        host.item_value("D_FADEINDIR2_NEW"),
        Some(0.9),
        "补丁显式给的 S 优先于形状预设自带的 S，不能被吞掉"
    );
    assert_eq!(host.item_value("D_FADEINDIR_NEW"), Some(0.));
    document.close();
}

/// A reverse write-back must flip back into the host mirror domain: `D_STARTOFFS = D - forward end`.
/// `workspace::reversed_forward_window` restores host mirror coordinates into a forward window;
/// without flipping back the host would reinterpret the forward value as a start and shift a reversed
/// take by `D - start - span`.
#[test]
fn reversed_write_back_uses_the_mirrored_host_offset() {
    let mut clip: hifishifter_kernel::state::Clip = serde_json::from_value(json!({
        "id":"c","track_id":"t","name":"n","start_sec":0,"length_sec":1,
        "duration_sec":2.0,
        "reversed":true,
        "takes":[{"id":"k","source_start_sec":0.25,"source_end_sec":1.25,"reversed":true,
                  "duration_sec":2.0}]
    }))
    .unwrap();
    clip.normalize_takes();
    // Forward window [0.25, 1.25], media length 2.0 => host mirror start 2.0 - 1.25 = 0.75.
    assert_eq!(host_start_offset(&clip), Some(0.75));
    // Forward: the forward start itself.
    clip.set_reversed(false);
    assert_eq!(host_start_offset(&clip), Some(0.25));
    // Reverse + looped source also uses the mirror: the old code returned `source_start_sec`
    // (0.25) while the read side gives `(min_bound.min(anchor), anchor)` with the window end as
    // anchor, drifting `soffs` on every write. `soffs = axis - forward end` is one formula.
    clip.set_reversed(true);
    clip.set_loop_enabled(true);
    assert_eq!(host_start_offset(&clip), Some(0.75));
    // Media length unavailable => None (better not to write than to write a wrong start).
    clip.set_loop_enabled(false);
    clip.set_duration_sec(None);
    assert_eq!(host_start_offset(&clip), None);
}

/// The three direction write-back encodings must be exact inverses of the read side. Reverse has no
/// setter: `SOURCE SECTION` plus SOFFS are written and `take_geometry` solves the read-back; one
/// coordinate domain off (absolute vs in-section, forward vs mirror) shifts the clip by half the
/// media, with waveform, length and fades all normal and hard to attribute.
#[test]
fn host_take_direction_matches_the_read_side_encoding() {
    let mut clip: hifishifter_kernel::state::Clip = serde_json::from_value(json!({
        "id":"c","track_id":"t","name":"n","start_sec":0,"length_sec":1,
        "duration_sec":4.0,
        "takes":[{"id":"k","source_start_sec":0.5,"source_end_sec":1.5,"duration_sec":4.0}]
    }))
    .unwrap();
    clip.normalize_takes();

    // Forward: remove the section, SOFFS = forward window start (absolute coordinates).
    let forward = host_take_direction(&clip, Some(4.0)).unwrap();
    assert!(forward.section.is_none(), "正放不该带 SECTION");
    assert_eq!(forward.s_offs, 0.5);

    // Reverse: SECTION = `MODE 3` + `LENGTH = span` + `STARTPOS 0`, SOFFS the mirror start
    // `D - forward end` = 4.0 - 1.5 = 2.5 (the host's own encoding, see the function docs).
    clip.set_reversed(true);
    let reversed = host_take_direction(&clip, Some(4.0)).unwrap();
    let section = reversed.section.expect("倒放必须建段");
    assert_eq!(
        (section.start_sec, section.length_sec),
        (0.0, 1.0),
        "STARTPOS 恒 0、LENGTH 是窗口跨度"
    );
    assert_eq!(
        section.mode,
        super::super::source_direction::SECTION_MODE_REVERSED
    );
    assert_eq!(reversed.s_offs, 2.5, "SOFFS 必须是镜像起点 D − 正向终点");

    // Reverse + loop: the same encoding (host `MODE 3` ignores loop), span `[0, anchor)`, the same
    // formula as the read side's loop branch.
    clip.set_loop_enabled(true);
    let looped = host_take_direction(&clip, Some(4.0)).unwrap();
    let section = looped.section.expect("倒放必须建段");
    assert_eq!((section.start_sec, section.length_sec), (0.0, 1.5));
    assert_eq!(looped.s_offs, 2.5);

    // Unknown media length => reject (better not to write than a structure that cannot be read back).
    assert!(host_take_direction(&clip, None).is_err());
}

/// Reverse must use the structural write-back: replace the SOURCE subtree, write SOFFS and
/// self-check the direction bit afterwards.
#[test]
fn reverse_is_written_back_as_a_source_section() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .expect("倒放补丁必须被接受");
    // The mirror start follows the post-write geometry (the kernel recomputes the consumed window
    // when the patch flips direction); the axis uses the production order (the clip's own ARA source
    // duration first, then the host reading).
    let (_, window_end) = hifishifter_kernel::state::clip_playback_window_sec(&plan.edits[0].after);
    let axis = hifishifter_kernel::state::clip_source_media_duration_sec(&plan.edits[0].after)
        .unwrap_or(2.0);
    let expected_offs = axis - window_end;
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("倒放写回必须成功");

    let calls = host.calls();
    assert!(
        calls.contains(&"set-item-state".to_string()),
        "倒放必须写成结构，而不是某个数值字段：{calls:?}"
    );
    let chunk = host.item_state_chunk.borrow().clone();
    assert!(chunk.contains("<SOURCE SECTION"), "{chunk}");
    assert!(
        chunk.contains("MODE 3"),
        "倒放必须写成宿主自己的 MODE 3（整份媒体 + 反向）：{chunk}"
    );
    assert!(chunk.contains("STARTPOS 0.00000000000000000"), "{chunk}");
    // Mirror start: fixture media length 2.0 s, `SOFFS = D - forward window end`.
    assert!(
        chunk.contains(&format!("SOFFS {expected_offs:.17}")),
        "写回的必须是镜像域起点 {expected_offs}：{chunk}"
    );
    assert!(
        chunk.contains("ara://source"),
        "源本身必须原样保留：{chunk}"
    );
    assert!(host.take_reversed.get(), "写后方向位必须已经变成倒放");
    document.close();
}

/// Direction must enter the completion gate: reverse/loop are patches that change only that bit.
/// The gate once compared only start/length/source_start/rate/gain/fade axes, so a reverse over the
/// whole media made `matches()` true on the pre-edit payload and the user saw three flips
/// (reverse, forward, reverse corrected by the 20 ms geometry refresh).
#[test]
fn a_direction_only_patch_is_not_confirmed_by_the_stale_payload() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let payload = |after: &Clip, reversed: bool, loop_enabled: bool| {
        json!({"clips":[{
            "id": after.id,
            "start_sec": after.start_sec,
            "length_sec": after.length_sec,
            "source_start_sec": after.source_start_sec(),
            "playback_rate": after.playback_rate(),
            "track_id": after.track_id,
            "clip_gain": after.clip_gain,
            "gain": after.gain(),
            "reversed": reversed,
            "loop_enabled": loop_enabled,
        }]})
    };
    // Reverse: no geometry bit moves over the whole media; only `reversed` changes.
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let after = plan.edits[0].after.clone();
    assert!(
        !receipt.matches(&payload(&after, false, after.loop_enabled())),
        "方向还是改动前的回声，完成门必须拦下（否则前端会弹回正放）"
    );
    assert!(
        receipt.matches(&payload(&after, true, after.loop_enabled())),
        "方向已经翻过来的回声才算完成"
    );
    // Same for a looped source: it is the `B_LOOPSRC` bit, present only in the patch.
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"loopEnabled":true}),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let after = plan.edits[0].after.clone();
    assert!(
        !receipt.matches(&payload(&after, after.reversed(), false)),
        "循环源还是旧值时不算完成"
    );
    assert!(receipt.matches(&payload(&after, after.reversed(), true)));
}

/// When an item chunk can never be written under take FX (real-host behavior), reverse goes through
/// the host's own action. `SetItemStateChunk` refuses even an unchanged write-back on an item with an
/// online ARA FX, and that item is the one hosting this plugin; the user got `host clip edit failed
/// ... REAPER rejected the item state` with nothing changed. The host's own toggle writes the same
/// structure as our encoding (compared on a real host).
#[test]
fn a_refused_item_chunk_sends_the_reverse_through_the_host_action() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    // The action path needs item enumeration to get "only the target item is selected" right.
    host.inventory_enabled.set(true);
    host.take_env_enabled.set(true);
    host.item_state_write_refused.set(true);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .expect("倒放补丁必须被接受");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("take FX 下倒放必须走宿主动作");

    let calls = host.calls();
    assert!(host.take_reversed.get(), "方向位必须真的翻过来");
    assert!(
        calls.iter().any(|call| call.starts_with("run-command-ex:")),
        "必须借宿主自己的动作切方向：{calls:?}"
    );
    let chunk = host.item_state_chunk.borrow().clone();
    assert!(
        !chunk.contains("<SOURCE SECTION"),
        "chunk 从未被真正改写（宿主拒绝了它）：{chunk}"
    );
    document.close();
}

/// Invariant: after a successful write-back the editor timeline projects the new host facts at
/// once (the sample time is cleared and `refresh_host_transport` runs synchronously), because the
/// take-level facts come only from the manifest `ui_tracks`, held back by an early exit.
#[test]
fn a_successful_direction_write_projects_host_facts_into_the_editor_timeline_immediately() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.inventory_enabled.set(true);
    host.take_env_enabled.set(true);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .expect("倒放补丁必须被接受");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("倒放写回必须成功");
    assert!(host.take_reversed.get(), "方向位必须已经翻过来");

    // The reply pump re-enters through `get_timeline_state` -> `ensure_loaded`. In the real chain
    // `refresh_host_transport` already re-sampled and published the manifest on the write-back thread
    // (the sample time was cleared first), and this round projects the new facts into the timeline,
    // so the gate's direction criterion holds without waiting for the ARA document.
    editor.ensure_loaded(false).expect("写回后的重投必须成功");
    let payload = crate::editor::commands::payload(&editor, false).unwrap();
    // No whole-receipt comparison: the fixture's local clip and the host manifest differ in non-
    // direction fields such as gain. The direction criterion the gate waits for is pinned alone: the
    // direction bit must reach the payload within one re-entry.
    let clip = &payload["clips"][0];
    assert_eq!(
        clip["reversed"],
        serde_json::json!(true),
        "一轮重投内方向位必须到达载荷：{clip}"
    );
    // On a direction-only patch `reversed` is the only blocking criterion (other fields do not move);
    // its arrival lets the gate close. Window coordinates are not asserted: the fixture clip has no ARA
    // source duration, so mirror restoration falls back to keeping host mirror coordinates (pinned by
    // another test).
    document.close();
}

/// A sibling take's per-take direction write-back must also project on the spot (echo via
/// `takes[].reversed`). The sibling's gate expectation lives in `takes[]` while the manifest
/// projection writes clip-level fields; together with the clip-level test it covers both consumers.
#[test]
fn a_sibling_take_direction_write_also_projects_immediately() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    let chunk = "<ITEM
POSITION 0
LENGTH 0.00009070294784580499
SEL 1
         IGUID {11111111-1111-1111-1111-111111111111}
         SOFFS 0
PLAYRATE 1 1 0
GUID {22222222-2222-2222-2222-222222222222}
         <SOURCE WAVE
FILE \"ara://source\"
>
         TAKE
         SOFFS 0.5
PLAYRATE 1 1 0
GUID {55555555-5555-5555-5555-000000000001}
         <SOURCE WAVE
FILE \"ara://source\"
>
>
"
    .to_string();
    host.enable_item_state(&chunk);
    host.enable_takes(1);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 0.5);
    host.set_value("D_PLAYRATE", 1.);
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
    let sibling = clip
        .takes
        .iter()
        .find(|take| take.id.ends_with("{55555555-5555-5555-5555-000000000001}"))
        .expect("清单必须枚举到兄弟 take")
        .id
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostTakeReversed":{"takeId":sibling,"reversed":true}}),
        )
        .expect("逐 take 倒放补丁必须被接受");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("兄弟 take 写回必须成功");

    editor.ensure_loaded(false).expect("写回后的重投必须成功");
    let payload = crate::editor::commands::payload(&editor, false).unwrap();
    // As above, no whole `receipt.matches`: all fixture takes share one source pointer, so after the
    // chunk rewrite `PCM_Source_GetSectionInfo` reports reverse for the active take too (an artifact
    // real hosts do not have). The take-level echo is pinned alone: the sibling's direction must
    // reach the payload within one re-entry.
    let echoed = payload["clips"][0]["takes"]
        .as_array()
        .expect("载荷必须带 takes")
        .iter()
        .find(|take| take["id"] == serde_json::json!(sibling))
        .expect("载荷必须仍枚举到兄弟 take")["reversed"]
        .as_bool();
    assert_eq!(
        echoed,
        Some(true),
        "兄弟 take 的方向回声必须在一轮重投内到达载荷"
    );
    document.close();
}

/// An absent direction bit (a take without a SECTION wrapper) is not an error: unreadable =
/// forward, so the take FX action path no longer fails on "the host did not report the take
/// direction"; after the toggle the bit appears and write/read/compare holds.
#[test]
fn a_take_fx_reverse_succeeds_when_the_host_never_reported_a_direction() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.inventory_enabled.set(true);
    host.take_env_enabled.set(true);
    host.item_state_write_refused.set(true);
    // Precondition: `section_reports` stays false, simulating a never-reversed take without a SECTION
    // wrapper (`PCM_Source_GetSectionInfo` returns false).
    host.section_reports.set(false);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .expect("倒放补丁必须被接受");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("方向位缺席时倒放必须仍走宿主动作成功");

    let calls = host.calls();
    assert!(host.take_reversed.get(), "方向位必须真的翻过来");
    assert!(
        calls.iter().any(|call| call.starts_with("run-command-ex:")),
        "必须借宿主自己的动作切方向：{calls:?}"
    );
    // After the action the host wrote the SECTION wrapper; the direction bit reads back as reverse.
    assert!(
        host.section_reports.get() || host.take_reversed.get(),
        "toggle 动作之后宿主侧必须处于可读的倒放形态"
    );
    document.close();
}

/// A sibling take's direction write-back: the chunk rewrite changes exactly that take by GUID and
/// keeps the other takes byte for byte. The plugin's per-take reverse targets a non-active sibling,
/// and a chunk rewrite is the only way to touch just one take of a multi-take item; the wrong take
/// means project corruption.
#[test]
fn a_sibling_take_direction_write_touches_only_that_take() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    let chunk = "<ITEM
POSITION 0
LENGTH 0.00009070294784580499
SEL 1
         IGUID {11111111-1111-1111-1111-111111111111}
         SOFFS 0
PLAYRATE 1 1 0
GUID {22222222-2222-2222-2222-222222222222}
         <SOURCE WAVE
FILE \"ara://source\"
>
         TAKE
         SOFFS 0.5
PLAYRATE 1 1 0
GUID {55555555-5555-5555-5555-000000000001}
         <SOURCE WAVE
FILE \"ara://source\"
>
>
"
    .to_string();
    host.enable_item_state(&chunk);
    host.enable_takes(1);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 0.5);
    host.set_value("D_PLAYRATE", 1.);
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
    let sibling = clip
        .takes
        .iter()
        .find(|take| take.id.ends_with("{55555555-5555-5555-5555-000000000001}"))
        .expect("清单必须枚举到兄弟 take")
        .id
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostTakeReversed":{"takeId":sibling,"reversed":true}}),
        )
        .expect("逐 take 倒放补丁必须被接受");
    // A sibling take must not fold into the clip-level patch: that would flip the bound take too.
    assert!(
        plan.edits[0].patch.reversed.is_none(),
        "兄弟 take 的方向必须走逐 take 路径"
    );
    assert!(plan.edits[0].take_direction.is_some());
    // The receipt gate must close on this take's echo.
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let stale = json!({"clips":[{"id":clip.id,"takes":[{"id":sibling,"reversed":false}]}]});
    assert!(!receipt.matches(&stale), "回声还是改动前时完成门必须拦下");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("兄弟 take 的倒放写回必须成功");
    let written = host.item_state_chunk.borrow().clone();
    let lines: Vec<&str> = written.lines().collect();
    // The main take is unchanged: the source is still a bare WAVE (no SECTION), SOFFS stays 0.
    let main = super::super::take_chunk::section_with_guid(
        &lines,
        "{22222222-2222-2222-2222-222222222222}",
    )
    .expect("主 take 必须还在 chunk 里");
    let main_source =
        super::super::take_chunk::block(&lines, &main, "SOURCE").expect("主 take 必须有源");
    assert!(
        lines[main_source.start].contains("SOURCE WAVE"),
        "主 take 不得被改写：{}",
        lines[main_source.start]
    );
    // The sibling take: the source is wrapped in a SECTION (MODE 3) and SOFFS folds into the mirror domain.
    let sibling = super::super::take_chunk::section_with_guid(
        &lines,
        "{55555555-5555-5555-5555-000000000001}",
    )
    .expect("兄弟 take 必须还在 chunk 里");
    let sibling_source =
        super::super::take_chunk::block(&lines, &sibling, "SOURCE").expect("兄弟 take 必须有源");
    assert!(
        lines[sibling_source.start].contains("SOURCE SECTION"),
        "兄弟 take 的源必须被 SECTION 包住：{}",
        lines[sibling_source.start]
    );
    let written_lines = written.lines().collect::<Vec<_>>();
    let mode_line = written_lines[sibling_source.start + 2];
    assert_eq!(
        mode_line.trim(),
        "MODE 3",
        "必须是宿主自己的 MODE 3 编码：{written}"
    );
    document.close();
}

/// A sibling take's channel mode: `I_CHANMODE` is a take property, written on the target take's
/// pointer and verified by read-back; the receipt gate closes by `takes[].channel_mode`.
#[test]
fn a_sibling_take_channel_mode_write_lands_on_that_take() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.enable_takes(1);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 0.5);
    host.set_value("D_PLAYRATE", 1.);
    // The write hook updates only existing keys (see the fixture's set_take): register the old value 0.
    host.set_value("I_CHANMODE", 0.);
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
    let sibling = clip
        .takes
        .iter()
        .find(|take| take.id.ends_with("{55555555-5555-5555-5555-000000000001}"))
        .expect("清单必须枚举到兄弟 take")
        .id
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostTakeChannelMode":{"takeId":sibling,"channelMode":2}}),
        )
        .expect("逐 take 声道模式补丁必须被接受");
    assert!(plan.edits[0].patch.channel_mode.is_none());
    assert!(plan.edits[0].take_channel_mode.is_some());
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("兄弟 take 的声道模式写回必须成功");
    assert!(
        host.calls().contains(&"write-take:I_CHANMODE".to_string()),
        "必须按 take 指针写 I_CHANMODE：{:?}",
        host.calls()
    );
    assert_eq!(host.item_value("I_CHANMODE"), Some(2.0));
    document.close();
}

/// The active take's per-take patch folds into the clip-level path: the bound take uses the existing
/// geometry/mirror/gate (`patch.reversed`), not the per-take side fields.
#[test]
fn an_active_take_direction_patch_folds_into_the_clip_level_path() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    // The manifest must be enabled: the take id namespace prefix comes from the manifest projection
    // (ARA-only keeps raw take ids, see `namespace_takes` in session.rs) and this path serves the
    // native host only.
    host.enable_takes(0);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 0.5);
    host.set_value("D_PLAYRATE", 1.);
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
    let active_take = clip
        .active_take_id
        .clone()
        .expect("夹具 clip 必须有 active take");
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostTakeReversed":{"takeId":active_take,"reversed":true}}),
        )
        .expect("active take 的逐 take 补丁必须被接受");
    assert_eq!(plan.edits[0].patch.reversed, Some(true));
    assert!(plan.edits[0].take_direction.is_none());
    document.close();
}

/// Group -> host `I_GROUPID`: patch parsing, setter and completion gate tested together. Three
/// separate pieces (patch key `hostGroupId`, write allow-list `I_GROUPID`, gate echo `group_id`):
/// any one rejecting ends as "group click does nothing". The gate compares the string echo
/// ("host-group-N" from the manifest read-back) and is not complete before the echo carries the group id.
#[test]
fn a_group_patch_writes_host_group_ids_and_waits_for_the_echo() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
    let group = 123_456_789_i32;
    let plan = editor
        .plan_host_edit(
            "set_clips_state_bulk",
            &json!({"updates":[{"clipId":clip.id,"hostGroupId":group}],"checkpoint":true}),
        )
        .expect("编组补丁必须被接受");
    let before = plan.edits[0].before.clone();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let echo = |group_id: serde_json::Value| {
        json!({"clips":[{
            "id": before.id,
            "start_sec": before.start_sec,
            "length_sec": before.length_sec,
            "source_start_sec": before.source_start_sec(),
            "playback_rate": before.playback_rate(),
            "track_id": before.track_id,
            "clip_gain": before.clip_gain,
            "gain": before.gain(),
            "reversed": before.reversed(),
            "loop_enabled": before.loop_enabled(),
            "group_id": group_id,
        }]})
    };
    assert!(
        !receipt.matches(&echo(json!(""))),
        "回声没有编组 id 时完成门必须拦下"
    );
    assert!(
        receipt.matches(&echo(json!(format!("host-group-{group}")))),
        "回声带上编组 id 才算完成"
    );
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("编组写回必须成功");
    assert_eq!(
        host.item_value("I_GROUPID"),
        Some(group as f64),
        "编组必须按 I_GROUPID 写到宿主 item 上"
    );
    // Ungroup: the expected echo is an absent group_id (Null); a leftover group id is not complete.
    let plan = editor
        .plan_host_edit(
            "set_clips_state_bulk",
            &json!({"updates":[{"clipId":clip.id,"hostGroupId":0}],"checkpoint":true}),
        )
        .expect("解组补丁必须被接受");
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    assert!(receipt.matches(&echo(serde_json::Value::Null)));
    assert!(!receipt.matches(&echo(json!("host-group-1"))));
    document.close();
}

/// Shape / curvature must enter the completion gate: otherwise a curvature-only patch always matches
/// and the response returns the pre-edit dir, so the curve snaps back. Meaningful only in the plugin:
/// the stand-alone app edits its own model with no host readback step.
#[test]
fn fade_axis_edits_are_part_of_the_completion_receipt() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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

    // The receipt field table is now a triple (key / expected / written by this patch); this case
    // only cares which fields entered the gate, so the third element is stripped.
    let fields_of = |receipt: &super::HostEditReceipt| -> Vec<(&'static str, Value)> {
        receipt.clips[0]
            .fields
            .iter()
            .map(|(name, value, _)| (*name, value.clone()))
            .collect()
    };
    let key_value = |fields: &[(&'static str, Value)], key: &str| -> Option<Value> {
        fields
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.clone())
    };

    // (1) Pure curvature drag: the patch has no length field.
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"fadeInDir":0.5}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let fields = fields_of(&receipt);
    assert_eq!(
        key_value(&fields, "fade_in_dir").and_then(|value| value.as_f64()),
        Some(0.5),
        "曲率必须在完成门里，否则响应会带着改动前的值回来、曲线弹回"
    );
    assert!(
        key_value(&fields, "fade_in_sec").is_none(),
        "长度没改就不该等长度：门只等本次真正请求的字段"
    );

    // (2) Shape preset (continuous axes): the preset's own curvature is written, not the dir carried
    // by the same patch.
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInShape":3.,"fadeInDir":-1.}),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, Some(true));
    let fields = fields_of(&receipt);
    // Preset 3 "steep convex" = (curvature 1, S 0); copying dir(-1) would turn into preset 4.
    assert_eq!(
        key_value(&fields, "fade_in_dir").and_then(|value| value.as_f64()),
        Some(1.),
        "连续轴上形状的期望值取自实测表，不是补丁里同带的 HFS dir"
    );
    assert!(
        key_value(&fields, "fade_in_shape").is_none(),
        "连续轴上形状号是派生读数（可能是 -1），不能当判据"
    );

    // (3) Old axes: the shape number itself is writable and enters the gate as usual.
    let receipt = plan.receipt(&editor.namespace, Some(false));
    let fields = fields_of(&receipt);
    assert_eq!(
        key_value(&fields, "fade_in_shape").and_then(|value| value.as_f64()),
        Some(3.)
    );

    // (4) S only: S must enter the gate and the gate must really close (the payload carries a
    //     top-level `fade_in_s`); otherwise an S-only patch always matches and the curve snaps back.
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"fadeInS":0.5}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, Some(true));
    let fields = fields_of(&receipt);
    assert_eq!(
        key_value(&fields, "fade_in_s").and_then(|value| value.as_f64()),
        Some(0.5),
        "S 必须进完成门"
    );
    assert!(
        !receipt.matches(&crate::editor::commands::payload(&editor, false).unwrap()),
        "写回前宿主读数还是旧 S ⇒ 门不成立"
    );
    execute(&owner, plan, || document.is_alive()).unwrap();
    owner.refresh_host_transport();
    let payload = crate::editor::commands::payload(&editor, false).unwrap();
    assert!(
        receipt.matches(&payload),
        "写回后宿主读数必须让 S 的门闭合（载荷顶层带 `fade_in_s`）"
    );
    document.close();
}

/// A snap offset flows back through the real typed setter and UI metadata; after writing it must
/// not wait forever for the default zero.
#[test]
fn host_edit_snap_offset_receipt_uses_current_host_metadata() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"snapOffsetSec":2./44100.}),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    assert!(!receipt.matches(&crate::editor::commands::payload(&editor, false).unwrap()));
    execute(&owner, plan, || document.is_alive()).unwrap();
    owner.refresh_host_transport();
    assert_eq!(
        owner.host_geometry_metadata().unwrap()[0]
            .geometry
            .snap_offset_sec,
        2. / 44100.
    );
    let payload = crate::editor::commands::payload(&editor, false).unwrap();
    assert!(receipt.matches(&payload));
    // The official docs only state the seconds domain; an existing negative offset must not
    // invalidate the host geometry, the GUI draws by the original convention.
    host.set_value("D_SNAPOFFSET", -1. / 44100.);
    owner.refresh_host_transport();
    assert_eq!(
        owner.host_geometry_metadata().unwrap()[0]
            .geometry
            .snap_offset_sec,
        -1. / 44100.
    );
    document.close();
}
/// When start/length are unchanged but the host changed the source window, the trim pre-check must
/// reject before Undo / the write API.
#[test]
fn host_edit_source_trim_rejects_stale_source_offset_before_any_write() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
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
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"sourceStartSec":1./44100.}),
        )
        .unwrap();
    host.set_value("D_STARTOFFS", 2. / 44100.);
    host.reset();
    assert!(execute(&owner, plan, || document.is_alive())
        .unwrap_err()
        .contains("source window/rate changed"));
    assert!(!host
        .calls()
        .iter()
        .any(|call| call == "undo-begin" || call.starts_with("write-")));
    document.close();
}
