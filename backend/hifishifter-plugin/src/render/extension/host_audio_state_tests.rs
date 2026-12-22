//! Pure-function regression tests for host audio classification.

use super::*;
use hifishifter_plugin_core::sync::{self, DOCUMENT_TRANSACTION};

/// Builds a fact set. Named construction instead of positional arguments, so adding a
/// criterion cannot silently shift every case. Defaults describe the common steady state:
/// instances all arrived, solved, and the solved count equals `bound`; only cases pinning
/// "still arriving" or "not solved yet" override those two fields.
fn facts(
    folder_parent: bool,
    items: usize,
    midi_items: usize,
    claimed: usize,
    assigned: usize,
    bound: usize,
) -> HostAudioFacts {
    HostAudioFacts {
        assigned,
        bound,
        items,
        midi_items,
        claimed,
        instances: assigned,
        solve: Some((assigned, bound)),
        folder_depth: if folder_parent { Some(1) } else { None },
    }
}

#[test]
fn a_claimed_item_means_ready() {
    let status = classify_host_audio(&facts(false, 3, 0, 1, 0, 0));
    assert_eq!(status.state, HostAudioState::Ready);
    assert_eq!(status.waiting_items, 0);
}

#[test]
fn an_empty_project_is_not_a_fault() {
    let status = classify_host_audio(&facts(false, 0, 0, 0, 0, 0));
    assert_eq!(status.state, HostAudioState::Ready);
    assert_eq!(status.waiting_items, 0);
}

#[test]
fn items_without_regions_on_a_plain_track_are_awaiting() {
    let status = classify_host_audio(&facts(false, 2, 0, 0, 0, 0));
    assert_eq!(status.state, HostAudioState::AwaitingRegions);
    assert_eq!(status.waiting_items, 2);
}

#[test]
fn items_without_regions_on_a_folder_parent_are_named_precisely() {
    let status = classify_host_audio(&facts(true, 2, 0, 0, 0, 0));
    assert_eq!(status.state, HostAudioState::FolderParentWithoutRegions);
    assert_eq!(status.waiting_items, 2);
}

/// A claim count above the inventory count (inconsistent diagnostic counting) must not
/// underflow into a huge number.
#[test]
fn an_over_counted_claim_does_not_underflow() {
    let status = classify_host_audio(&facts(false, 1, 0, 5, 0, 0));
    assert_eq!(status.state, HostAudioState::Ready);
    assert_eq!(status.waiting_items, 0);
}

/// **"Got regions but none bind" must be reported apart from "nothing received yet".**
/// Reported scenario: FX on a folder parent track, host assigned a whole region group
/// (2 observed) but only 1 candidate item, so geometric unique matching binds none. This
/// readout used to exist only in the spammy log (see `BindingReport`); degrading to
/// "waiting" would again leave users with an empty timeline and no explanation.
#[test]
fn assigned_but_unbound_regions_are_reported_as_such() {
    // Solved, covered every current assignment, result 0: that is "no match".
    let status = classify_host_audio(&facts(false, 1, 0, 0, 2, 0));
    assert_eq!(status.state, HostAudioState::UnmatchedRegions);
    assert_eq!(status.waiting_items, 1);
    // Takes precedence over the folder verdict: it is more specific.
    let status = classify_host_audio(&facts(true, 1, 0, 0, 2, 0));
    assert_eq!(
        status.state,
        HostAudioState::UnmatchedRegions,
        "已分配但未绑定比 folder 父轨更具体，必须优先报出"
    );
}

/// **"Not solved yet" and "solved, no match" must stay separate.** The old readout folded
/// both into `(0, 0)` (`unwrap_or((0, 0))`), so the normal 3.6 s load window after reopening a
/// project was reported as a region mismatch; users edited the project when they should wait.
#[test]
fn an_unsolved_assignment_is_not_a_mismatch() {
    // Instances and regions all arrived but not solved yet => defer.
    let mut pending = facts(false, 1, 0, 0, 2, 0);
    pending.solve = None;
    let status = classify_host_audio(&pending);
    assert_eq!(status.state, HostAudioState::AwaitingBinding);
    assert_eq!(status.waiting_items, 1);

    // Solve covered only 1 (a new region has not had its turn) => still not "no match".
    let mut stale = facts(false, 2, 0, 0, 2, 0);
    stale.solve = Some((1, 0));
    assert_eq!(
        classify_host_audio(&stale).state,
        HostAudioState::AwaitingBinding,
        "求解覆盖不到当前分配时，「对不上」这个结论不成立"
    );
}

/// **Instances still arriving mean "attaching", not a fault.** REAPER creates one instance
/// per playback region (52 in the reference project); during load the UI should show
/// "attaching k/n", which used to look like a region mismatch.
#[test]
fn instances_still_arriving_are_connecting() {
    let mut arriving = facts(false, 52, 0, 0, 52, 0);
    arriving.instances = 7;
    arriving.solve = None;
    let status = classify_host_audio(&arriving);
    assert_eq!(status.state, HostAudioState::Connecting);
    assert_eq!(status.waiting_items, 52);
}

/// **Hosts without a host item inventory (ARA-only) must not be misjudged.** Studio One /
/// Cubase / Logic provide no native item inventory, so `items == 0` while the region count
/// is above 0; continuing would show a false fault banner on every ARA-only project.
#[test]
fn a_host_without_an_item_inventory_stays_ready() {
    let mut ara_only = facts(false, 0, 0, 0, 52, 0);
    ara_only.solve = None;
    let status = classify_host_audio(&ara_only);
    assert_eq!(status.state, HostAudioState::Ready);
    assert_eq!(status.waiting_items, 0);
}

/// Partial binding (1/2) is not this state: some regions display, so it is not the
/// "regions vanished" symptom. The state means none bound at all.
#[test]
fn partial_binding_is_not_reported_as_unmatched() {
    let status = classify_host_audio(&facts(false, 2, 0, 1, 2, 1));
    assert_eq!(status.state, HostAudioState::Ready);
}

/// **MIDI items do not count as "waiting for host audio".** ARA 2.0 has no MIDI region, so a
/// MIDI item is never claimed; the old `item_count - claimed_items` judged "1 MIDI item, 0
/// regions" as `AwaitingRegions`, and one MIDI item could lock the whole document and end in
/// a red error after 10 s.
#[test]
fn classify_ignores_midi_items() {
    // 1 MIDI, 0 audio => Ready, nothing awaited.
    let status = classify_host_audio(&facts(false, 1, 1, 0, 0, 0));
    assert_eq!(status.state, HostAudioState::Ready);
    assert_eq!(status.waiting_items, 0);

    // 1 MIDI + 1 audio, audio claimed => Ready.
    let status = classify_host_audio(&facts(false, 2, 1, 1, 0, 0));
    assert_eq!(status.state, HostAudioState::Ready);
    assert_eq!(status.waiting_items, 0);

    // 1 unclaimed audio => Awaiting, awaited count 1 (not 2).
    let status = classify_host_audio(&facts(false, 2, 1, 0, 0, 0));
    assert_eq!(status.state, HostAudioState::AwaitingRegions);
    assert_eq!(status.waiting_items, 1);

    // All MIDI => Ready.
    let status = classify_host_audio(&facts(true, 3, 3, 0, 0, 0));
    assert_eq!(status.state, HostAudioState::Ready);
}

/// An unreadable folder structure (`None`) falls back to "waiting"; never invent a folder
/// parent track.
#[test]
fn an_unknown_folder_structure_falls_back_to_the_previous_classification() {
    let status = classify_host_audio(&facts(false, 2, 0, 0, 0, 0));
    assert_eq!(status.state, HostAudioState::AwaitingRegions);
    let status = classify_host_audio(&facts(true, 2, 0, 0, 0, 0));
    assert_eq!(status.state, HostAudioState::FolderParentWithoutRegions);
}

/// `process` must pick the snapshot by the authoritative `setupProcessing` rate, not reject
/// by the host context rate (it once used `ProcessContext::sample_rate`, accepted only
/// 44.1/48k and returned `kResultFalse` otherwise, while `setupProcessing` accepts
/// 44.1..192k; a 96k host got continuous error codes, silence, even removal from the chain).
#[test]
fn the_snapshot_index_follows_the_declared_setup_rate() {
    let owner = ExtensionOwner::default();
    // Undeclared => nearest by the passed rate.
    assert_eq!(owner.snapshot_index_for_rate(44100.0), 0);
    assert_eq!(owner.snapshot_index_for_rate(48000.0), 1);
    // Non-native rates: integer multiples first (88.2k->44.1k, 176.4k->44.1k), 96k/192k->48k.
    assert_eq!(owner.snapshot_index_for_rate(88200.0), 0);
    assert_eq!(owner.snapshot_index_for_rate(176400.0), 0);
    assert_eq!(owner.snapshot_index_for_rate(96000.0), 1);
    assert_eq!(owner.snapshot_index_for_rate(192000.0), 1);
    // Non-integer multiples (outside odd multiples of 44.1k) go to the nearest native rate.
    assert_eq!(owner.snapshot_index_for_rate(50000.0), 1);
    assert_eq!(owner.snapshot_index_for_rate(44101.0), 0);
    // The `setupProcessing` declaration wins: in a 96k project pick 96k even if the context
    // reports 44.1.
    owner.set_setup_sample_rate(96000.0);
    assert_eq!(owner.setup_sample_rate(), 96000.0);
    assert_eq!(owner.snapshot_index_for_rate(44100.0), 1);
    // An invalid declaration is ignored (the last valid value is kept).
    owner.set_setup_sample_rate(f64::NAN);
    assert_eq!(owner.setup_sample_rate(), 96000.0);
    owner.set_setup_sample_rate(0.0);
    assert_eq!(owner.setup_sample_rate(), 96000.0);
}

/// Class names are the frontend's catalog keys: renaming breaks the copy, so pin them. The
/// host-support hints ("host not supported yet" / "this host only provides ARA") were
/// removed: the first never had a producer and the second is false for every host that can
/// open the editor (ARA-only hosts work; only geometry write-back is read-only, gated by
/// capability bits).
#[test]
fn classification_names_are_stable_catalog_keys() {
    assert_eq!(HostAudioState::Ready.as_str(), "ready");
    assert_eq!(HostAudioState::AwaitingRegions.as_str(), "awaiting_regions");
    assert_eq!(
        HostAudioState::FolderParentWithoutRegions.as_str(),
        "folder_parent_without_regions"
    );
    // The only class name for "got regions but none bind"; merging it with
    // `folder_parent_without_regions` would blur "assigned but unmatched" and "not assigned".
    assert_eq!(
        HostAudioState::UnmatchedRegions.as_str(),
        "unmatched_regions"
    );
    assert_ne!(
        HostAudioState::UnmatchedRegions.as_str(),
        HostAudioState::FolderParentWithoutRegions.as_str(),
        "「分配了但绑不上」不是「没拿到 region」"
    );
    // "Plug-in rejected the region" looks like "still waiting" but needs the opposite
    // handling; one shared name would make users wait forever for something that never comes.
    assert_eq!(HostAudioState::RegionRejected.as_str(), "region_rejected");
    assert_ne!(
        HostAudioState::RegionRejected.as_str(),
        HostAudioState::AwaitingRegions.as_str(),
        "「插件拒收」不是「宿主还没交付」"
    );
}

/// **Invariant: render-input invalidation notifies ALL owners of the document, not only the
/// instance that noticed the change.** REAPER keeps timers and inventory sampling on the
/// editor/view instance (`role == 2`) while the snapshot lives on the playback instance
/// (`role == 1`). `self.prepare()` returns early on the editor instance, so the playback
/// instance was never notified (reported: reversing a take updated the waveform but not the
/// sound until another edit). The test triggers from the editor and asserts the playback
/// instance is notified; a single-instance fixture cannot tell the difference.
#[test]
fn render_input_invalidation_reaches_the_playback_instance() {
    let (model, owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let playback = owners[0].clone();
    assert!(
        playback.renders_playback(),
        "夹具第一个实例必须是播放渲染器"
    );
    let editor = Arc::new(ExtensionOwner::default());
    let _raw = editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    assert!(
        editor.is_editor_only(),
        "本夹具的第二个实例必须是编辑器实例"
    );
    // The editor's own prepare() is a legal no-op (no snapshot); the playback instance must
    // be notified.
    let before = playback.prepare_requests.load(Ordering::Acquire);
    let epoch_before = document.render_epoch.load(Ordering::Acquire);
    // Call under the transaction: `prepare_job` blocks on it, so the background never renders
    // the synthetic fixture (same trick as the `vst3.rs` offline setup case).
    // `invalidate_render_input` deliberately does not take the transaction: no self-deadlock.
    let held = document
        .transaction
        .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
    document.invalidate_render_input();
    assert!(
        document.render_epoch.load(Ordering::Acquire) > epoch_before,
        "渲染输入失效必须推进 render_epoch（PreparedVersion 才会失配）"
    );
    assert_eq!(
        playback.prepare_requests.load(Ordering::Acquire),
        before + 1,
        "播放实例必须被通知重排，而不是只通知发现变化的实例"
    );
    drop(held);
    // After release, wait for the background to drain so no task outlives the case.
    for owner in [&playback, &owners[1]] {
        if let Some(worker) = owner.preparation() {
            let _ = worker
                .wait_idle_until(std::time::Instant::now() + std::time::Duration::from_secs(3));
        }
    }
}

/// **ARA-only render facts must advance `render_epoch`.** `refresh_ui_inventory` used to
/// `return` when the native extension was absent, so facts never updated and the host's
/// time-stretch / content-fade changes were ignored (silent correctness bug). The case binds
/// no native host and only flips `is_timestretch_enabled` of an ARA region.
#[test]
fn ara_only_backend_still_advances_the_render_epoch() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    assert!(
        owner.native_host().is_none(),
        "夹具必须是没有原生扩展的 ARA-only 后端"
    );
    // Round one: time-stretch off => facts go from empty to one region => epoch advances.
    owner.refresh_ui_inventory();
    let epoch = document.render_epoch.load(Ordering::Acquire);
    let facts = document.render_facts.lock_or_recover().clone();
    assert_eq!(facts.items.len(), 1, "ARA region 必须进渲染事实");
    assert!(
        facts.items.values().all(|f| !f.timestretch),
        "时间拉伸关时事实为假"
    );
    // Facts unchanged => idempotent, epoch must not advance (idle projects would redraw).
    owner.refresh_ui_inventory();
    assert_eq!(
        document.render_epoch.load(Ordering::Acquire),
        epoch,
        "事实未变不得推进 render_epoch"
    );
    // Host enables time-stretch on the ARA side => must invalidate rendering again.
    for region in document.regions.lock_or_recover().values_mut() {
        region.is_timestretch_enabled = true;
    }
    owner.refresh_ui_inventory();
    assert!(
        document.render_epoch.load(Ordering::Acquire) > epoch,
        "ARA 侧时间拉伸变化必须推进 render_epoch"
    );
}

/// **Routing: use the host undo stack when present, else the local one.** `webview.rs`
/// routes `history_step` / `history_seek` on `history_authority().backend() == "host"`; the
/// discriminant once drifted (`"host"` written as `"reaper"`), making `history_jump*`
/// unreachable on REAPER. Both routes are pinned here.
#[test]
fn history_routing_follows_the_authority_backend() {
    // No native extension => local authoritative stack.
    let (model, owner, _identity) = crate::test_support::fixture();
    assert_eq!(
        owner.history_authority().backend(),
        "local",
        "没有宿主撤销栈时必须走本地队列"
    );
    model.session().close();

    // Native host bound (Undo_* and write APIs) => host authoritative stack.
    let (model, owner, _identity) = crate::test_support::fixture();
    let host = crate::host::MockHost::new();
    host.enable_writer();
    // SAFETY: the fixture and owner live for the whole case.
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    assert!(owner.native_host().is_some(), "绑定后必须拿到原生适配器");
    assert_eq!(
        owner.history_authority().backend(),
        "host",
        "有宿主撤销栈时必须走宿主异步路径"
    );
    model.session().close();
}

/// **Invariant: take-level fact changes (reverse / channel mode) are not blocked by the
/// `change count` early return.** Direction is a take-level property and the host may not
/// advance the project change count for it; the token early return alone would skip sampling,
/// leaving the waveform changed and the sound not. The fixture pins the change count, flips
/// only `take_reversed`, and asserts facts are still sampled and rendering invalidated (a
/// forced resample when `FACTS_REFRESH_INTERVAL` expires).
#[test]
fn a_take_level_fact_change_survives_the_change_count_early_return() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_takes(0);
    host.enable_media();
    host.clear_markers();
    // SAFETY: the fixture and owner live for the whole case.
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    // Round one, full sampling: forward direction.
    owner.refresh_host_transport();
    assert!(
        document
            .render_facts
            .lock_or_recover()
            .items
            .values()
            .all(|item| !item.reversed),
        "首轮必须采到正放，否则这条测试对缺陷不敏感"
    );
    let epoch_before = document.render_epoch.load(Ordering::Acquire);
    let change = host.change_count();

    // Host reverses the take but does NOT advance the change count (the case to cover).
    host.section_reports.set(true);
    host.take_reversed.set(true);
    assert_eq!(
        host.change_count(),
        change,
        "夹具必须把 change count 钉住不动，否则测不到兜底路径"
    );
    // Arm the forced-resample fallback: move the last sample time back past the interval.
    *document.ui_inventory_sampled_at.lock_or_recover() = Some(
        std::time::Instant::now() - FACTS_REFRESH_INTERVAL - std::time::Duration::from_secs(1),
    );

    owner.refresh_ui_inventory();

    assert!(
        document
            .render_facts
            .lock_or_recover()
            .items
            .values()
            .all(|item| item.reversed),
        "take 级方向变化必须穿透 change-count 早退被采到"
    );
    assert!(
        document.render_epoch.load(Ordering::Acquire) > epoch_before,
        "方向变化必须失效渲染输入，否则波形变了、声音不变"
    );
    document.close();
}

/// **Invariant: refreshing the inventory repeatedly on an idle project must not advance
/// `render_epoch`.** In the field an untouched project ran 1,420 mixdowns and wrote 15,742 log
/// lines in 136 s: the two writers of `render_facts` used different key spaces (host item
/// identity vs `ara-region-*`) and alternately replaced the whole table, flipping content
/// between truth and defaults, so `facts_changed` was true every round and
/// `invalidate_render_input()` bumped `render_epoch` and fanned out `prepare()`. Criterion:
/// after 10 forced resamples (sample time moved back past `FACTS_REFRESH_INTERVAL`),
/// `render_epoch` has not moved and `render_facts` is byte-identical.
#[test]
fn idle_inventory_refresh_does_not_advance_render_epoch() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_takes(0);
    host.enable_media();
    host.clear_markers();
    // SAFETY: the fixture and owner live for the whole case.
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    // Round one establishes the baseline.
    owner.refresh_host_transport();
    let epoch_before = document.render_epoch.load(Ordering::Acquire);
    let facts_before = document.render_facts.lock_or_recover().clone();
    for round in 0..10 {
        // Forced resample: the only path still running on an idle project (token fixed,
        // fallback interval expired).
        *document.ui_inventory_sampled_at.lock_or_recover() = Some(
            std::time::Instant::now() - FACTS_REFRESH_INTERVAL - std::time::Duration::from_secs(1),
        );
        owner.refresh_ui_inventory();
        assert_eq!(
            document.render_epoch.load(Ordering::Acquire),
            epoch_before,
            "第 {round} 轮空闲刷新推进了 render_epoch：渲染事实每轮都在「变」"
        );
        assert_eq!(
            &*document.render_facts.lock_or_recover(),
            &facts_before,
            "第 {round} 轮空闲刷新改写了 render_facts"
        );
    }
    document.close();
}

/// **Invariant: a pure geometry change (inventory token changes, render facts do not) must
/// re-queue automatic rendering.** The pure-geometry branch of `refresh_ui_inventory` only
/// advanced `render_epoch`, assuming the 20 ms timer would re-run `prepare`, but nothing in
/// the code base calls `prepare()` periodically (the 20 ms tick only does clock sampling,
/// inventory enumeration and assembly flush; playback instances have no view timer). So
/// lengthening a loop-source item drew the loop in the waveform while the audio snapshot
/// stayed old. The branch now re-queues rendering via `rearm_render` (same path as bypass
/// recovery) and the snapshot publishes in the next actor round.
#[test]
fn a_geometry_only_inventory_change_rearms_the_auto_render() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_takes(0);
    host.enable_media();
    host.clear_markers();
    // SAFETY: the fixture and owner live for the whole case.
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    // Round one, full sampling: baseline "facts published" (unchanged render facts are the
    // premise of this case).
    owner.refresh_host_transport();
    let epoch_before = document.render_epoch.load(Ordering::Acquire);
    let facts_before = document.render_facts.lock_or_recover().clone();
    // Baseline of the rearm count: fixture setup may rearm itself, so look at the delta only.
    let editor = owner.editor_session().expect("编辑会话必须能够创建");
    let rearm_before = editor.rearm_requests();
    // Premise: no render in flight (else the token_changed branch rightly skips rescheduling).
    assert!(!editor.render_pending(), "夹具不得带着在途渲染进入本用例");

    // Host changes only geometry: lengthen the item (creates loop sections) => inventory token
    // changes, facts do not. `set_value` advances the change count itself, like a real item edit.
    host.set_value("D_LENGTH", 8. / 44100.);

    owner.refresh_ui_inventory();

    assert!(
        document.render_epoch.load(Ordering::Acquire) > epoch_before,
        "纯几何变化仍必须推进 render_epoch（快照版本失配）"
    );
    assert_eq!(
        &*document.render_facts.lock_or_recover(),
        &facts_before,
        "前提：渲染事实未变（本用例测的是 token_changed 分支）"
    );
    // Core of the fix: a pure geometry change must re-queue rendering, else nothing re-runs
    // prepare and the snapshot stays old. Judge by the cumulative count: the actor may consume
    // the render (`render_requested` back to false) before the assertion.
    assert!(
        editor.rearm_requests() > rearm_before,
        "纯几何变化必须 rearm 自动渲染，否则循环节延长后音频停在旧版本"
    );
    document.close();
}

/// The GUI payload carries the document-level readout, written by `publish_host_audio` every
/// tick. It used to hang on the instance, so the GUI could read a stale copy (enumeration
/// returns early when content is unchanged). With one writer and one location the reader
/// always gets the latest (`age_ms` makes a stall readable).
#[test]
fn the_payload_carries_the_document_reading_and_its_age() {
    let (model, _owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let editor = Arc::new(ExtensionOwner::default());
    let _raw = editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER | ExtensionRoles::EDITOR_VIEW,
            None,
        )
        .unwrap();
    assert!(
        editor.is_editor_only(),
        "本夹具的第二个实例必须是编辑器实例"
    );
    *document.host_audio.lock_or_recover() = HostAudioReading {
        status: HostAudioStatus {
            state: HostAudioState::FolderParentWithoutRegions,
            waiting_items: 2,
        },
        facts: HostAudioFacts {
            folder_depth: Some(1),
            ..Default::default()
        },
        at: std::time::Instant::now(),
    };
    let mut payload = serde_json::json!({"ok":true});
    document.decorate_host_audio(&mut payload);
    assert_eq!(
        payload["host_audio"]["state"],
        "folder_parent_without_regions"
    );
    assert_eq!(payload["host_audio"]["waiting_clips"], 2);
    // A stall must be visible: just written => age near 0; the field must exist.
    assert!(
        payload["host_audio"]["age_ms"].as_u64().is_some(),
        "载荷必须带上读数的年龄，否则\"读数停摆\"与\"宿主还没给\"在界面上同形"
    );
    document.close();
}

/// With renderers but none serving this document, the readout must still speak: silence would
/// make the frontend keep the last value forever. It reports `not_bound` with a reason code so
/// the UI can say "no usable editor instance" actionably.
#[test]
fn a_document_without_an_editor_instance_still_reports() {
    let (model, _owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let mut payload = serde_json::json!({"ok":true});
    document.decorate_host_audio(&mut payload);
    assert_eq!(
        payload["host_audio"]["state"], "not_bound",
        "没有编辑器实例时必须如实报出，而不是沉默"
    );
    assert_eq!(payload["host_audio"]["reason"], "no-editor-instance");
    assert_eq!(payload["ara_binding"]["reason"], "no-editor-instance");
    document.close();
}

/// **With no publishable snapshot, the sole editor instance must not take over rendering
/// (host audio passes through).** This contract used to be the opposite ("must take over, or
/// edits are never heard"), but taking over costs more on real hardware: the editor's
/// `prepare()` returns early when `!renders_playback()`, so its snapshot is empty and taking
/// over publishes zeros.
///
/// Field log (REAPER, 2026-12-01 01:39:59):
///
/// ```text
/// [ara] writer 1 takes over rendering: no instance ... holds the playback role (roles=0x6)
/// [ara] snapshot readout: misses=3074 past_end=0 fallback_blocks=3074
/// ```
///
/// The host assigned playback to a second instance only 40 s later: users heard nothing right
/// after installing the plug-in. Trade-off now: passing host audio through beats publishing
/// zeros; once a playback instance appears or one finishes a prepare,
/// `report_playback_ownership` runs again and takes over correctly.
#[test]
fn a_sole_editor_instance_without_a_snapshot_waits_for_the_host() {
    let model = crate::ara::model::ModelHandle::new();
    let document = model.session();
    let editor = Arc::new(ExtensionOwner::default());
    let _raw = editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER | ExtensionRoles::EDITOR_VIEW,
            None,
        )
        .unwrap();
    assert!(
        !editor.has_playback_role(),
        "本用例的实例没有拿到宿主分配的 playback 角色"
    );
    assert!(
        editor.is_editor_only(),
        "没有可发布快照时不得接管渲染：接管只会把宿主原声换成零"
    );
    assert!(
        !editor.renders_playback(),
        "没有 playback 实例也没有快照 ⇒ 等宿主创建播放实例，而不是发布零"
    );
    document.close();
}

/// **With a playback sibling, the editor instance still passes through** (REAPER's normal
/// shape). The takeover criterion is document-level: "no instance holds playback", not "this
/// instance is not playback"; widening it makes the editor instance race to render at
/// playback start and wipe audio the host already processed.
#[test]
fn an_editor_instance_with_a_playback_sibling_stays_passthrough() {
    let (model, owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    assert!(
        owners.iter().any(|owner| owner.has_playback_role()),
        "夹具必须有一个宿主分配的 playback 实例"
    );
    let editor = Arc::new(ExtensionOwner::default());
    let _raw = editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER | ExtensionRoles::EDITOR_VIEW,
            None,
        )
        .unwrap();
    assert!(
        !editor.renders_playback(),
        "另有 playback 实例时，编辑实例不得抢渲染"
    );
    assert!(
        editor.is_editor_only(),
        "editor-only 必须透传，否则会清掉宿主已经处理好的音频"
    );
    // Coverage is a document-level fact: the playback instance must also report "rendered by
    // itself".
    assert!(owners[0].renders_playback());
    document.close();
}

/// **After the playback instances exit, the remaining editor instance keeps passing through**
/// (instead of publishing zeros): takeover requires a publishable snapshot, and without one it
/// would swap host audio for zeros. `report_playback_ownership` runs again after some instance
/// completes a prepare (or the host reassigns playback).
#[test]
fn losing_the_playback_instance_keeps_passthrough_until_a_snapshot_exists() {
    let (model, owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let editor = Arc::new(ExtensionOwner::default());
    let _raw = editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    assert!(editor.is_editor_only(), "此时仍有 playback 兄弟");

    // All playback instances exit (the host tears down their components). Both fixture owners
    // carry the playback role.
    for owner in &owners {
        owner.document_closed();
    }
    assert!(
        editor.is_editor_only(),
        "没有可发布快照时不得接管：透传宿主原声优于发布零"
    );
    assert!(!editor.renders_playback());
    document.close();
}
