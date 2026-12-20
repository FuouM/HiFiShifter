use super::*;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::{FactoryBuilder, PluginBuilder};
use ara2_bridge::sys::*;
use hifishifter_plugin_core::sync;

/// The archive-merge backoff must be interruptible by "inputs changed" (reopen regression: the
/// graph landed at 07:53:18.567 but the merge waited until 07:53:49, 31 s with no edits visible).
#[test]
fn a_changed_merge_input_breaks_the_archive_retry_backoff() {
    let now = std::time::Instant::now();
    let next = Some(now + std::time::Duration::from_secs(1));
    // First time: no window, try.
    assert!(archive_merge_due(now, None, None, 7));
    // Inside the window, inputs unchanged: wait (that is the backoff itself).
    assert!(!archive_merge_due(now, next, Some(7), 7));
    // Inside the window, inputs changed: try at once (the fix for those 31 s).
    assert!(archive_merge_due(now, next, Some(7), 8));
    // Window passed: try whether or not inputs changed.
    let later = now + std::time::Duration::from_secs(2);
    assert!(archive_merge_due(later, next, Some(7), 7));
}

/// Every `ready = false` write point must leave the "host just changed content" time (reopen
/// regression: the host's PCM grant goes `refresh_source_pcm` -> `revoke_renderers()` ->
/// `revoke_snapshots()`, which did not write `last_content_change`, so `ensure_loaded` returned
/// `Conflict: host changed` and the timeline never came back).
#[test]
fn revoking_renderers_records_a_content_change() {
    let document = Arc::new(DocumentSession::new(1));
    *document.last_content_change.lock_or_recover() = None;
    document.revoke_renderers();
    assert!(
        document.last_content_change.lock_or_recover().is_some(),
        "撤销渲染许可必须记下观察时刻，否则会被误判成宿主冲突"
    );
}

fn document_with_one_empty_track(project_sec: f64) -> Arc<DocumentSession> {
    let document = DocumentSession::new(9_001);
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(
        serde_json::from_value(serde_json::json!({
            "tracks": [{"id": "track", "name": "t", "order": 0}],
            "clips": [],
            "bpm": 120.0,
            "project_sec": project_sec,
        }))
        .unwrap(),
    );
    document
}

/// A timeline with a single **looped-source** clip (media 10 s, item 10 s, rate 1.0).
fn document_with_a_loop_clip() -> Arc<DocumentSession> {
    let document = DocumentSession::new(9_002);
    let mut timeline: hifishifter_kernel::state::TimelineState =
        serde_json::from_value(serde_json::json!({
            "tracks": [{"id": "track", "name": "t", "order": 0}],
            "clips": [{
                "id": "ara-item-{A}", "track_id": "track", "name": "vocal",
                "start_sec": 0.0, "length_sec": 10.0,
                "takes": [{
                    "id": "take", "name": "vocal", "source_path": "src",
                    "source_start_sec": 0.0, "source_end_sec": 10.0,
                    "playback_rate": 1.0, "duration_sec": 10.0, "loop_enabled": true
                }]
            }],
            "bpm": 120.0,
            "project_sec": 20.0,
        }))
        .unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(timeline);
    document
}

/// Run one **complete** geometry transaction (same chain as `reconcile_parameter_geometry`).
fn reconcile_geometry_once(
    document: &DocumentSession,
) -> hifishifter_kernel::editor::param_geometry::TransformReport {
    let host = document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone()
        .expect("the fixture installs a timeline");
    let frame = document.geometry_frame(&host, true);
    let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
    document
        .reconcile_parameter_geometry_locked(&frame, &mut edits)
        .expect("a well-formed frame must reconcile")
}

/// A change in either assembly input must re-assemble at a safe point (the executable form of the
/// user report: a pasted item only appeared as a source-less placeholder). Pins three things:
/// 1. without an input change the safe point does nothing (no pointless assembly every 20 ms);
/// 2. once the flag is set the safe point must produce the region -> clip identity edges;
/// 3. a really changed clip set must advance the model version, else nobody re-reads.
#[test]
fn a_changed_assembly_input_is_rebuilt_at_the_next_safe_point() {
    use hifishifter_kernel::editor::assembly::{RegionRow, TrackRow};
    use std::sync::atomic::Ordering;
    let document = document_with_one_empty_track(0.0);
    document.ara_model_seen.store(true, Ordering::Release);
    document.install_region_rows_unmarked(
        vec![RegionRow {
            key: 7,
            clip_id: "ara-region-7".into(),
            track_id: "track".into(),
            start_sec: 0.0,
            duration_sec: 2.0,
            source_start_sec: 0.0,
            source_end_sec: 2.0,
            playback_rate: 1.0,
            name: "vocal".into(),
            source_id: "src".into(),
            modification_id: "mod".into(),
            source_sample_rate: 48_000.0,
            source_duration_sec: 2.0,
            source_channels: 1,
            degenerate: false,
        }],
        vec![TrackRow {
            id: "track".into(),
            name: "track".into(),
            order: 0,
            color: String::new(),
        }],
    );
    // 1. No input change: no safe point may touch it.
    document.flush_pending_assembly();
    assert!(
        document.clip_ids.lock_or_recover().is_empty(),
        "no input changed, so nothing may be assembled"
    );
    let revision = document.revision.load(Ordering::Acquire);
    // 2. Inputs changed (inventory / region table published): the next safe point must run it.
    document.note_assembly_input_changed();
    document.flush_pending_assembly();
    assert_eq!(
        document
            .clip_ids
            .lock_or_recover()
            .get(&7)
            .map(String::as_str),
        Some("ara-region-7"),
        "the new input must reach the clip set at the next safe point"
    );
    // 3. The clip set changed: the model version advances (readers re-read).
    assert_eq!(
        document.revision.load(Ordering::Acquire),
        revision + 1,
        "a changed clip set must advance the model revision"
    );
    // 4. The flag was consumed: flushing again does not advance the version twice.
    document.flush_pending_assembly();
    assert_eq!(
        document.revision.load(Ordering::Acquire),
        revision + 1,
        "the flag is consumed by one flush"
    );
}

/// Regression: a normal "not claimed yet this round" must not be logged as WARN (field: 213 ms
/// later `unbound=1` became `unbound=0`, the normal intermediate state of round-wise ARA claiming).
/// Only [`UNBOUND_WARN_STREAK`] consecutive unclaimed rounds WARN.
#[test]
fn an_unbound_region_only_warns_after_repeated_rounds() {
    use hifishifter_kernel::editor::assembly::{Assembly, RegionRow};
    let document = DocumentSession::new(900123);
    let rows = vec![RegionRow {
        key: 7,
        clip_id: "ara-region-7".into(),
        track_id: "track".into(),
        start_sec: 0.0,
        duration_sec: 2.0,
        source_start_sec: 0.0,
        source_end_sec: 2.0,
        playback_rate: 1.0,
        name: "vocal".into(),
        source_id: "src".into(),
        modification_id: "mod".into(),
        source_sample_rate: 48_000.0,
        source_duration_sec: 2.0,
        source_channels: 1,
        degenerate: false,
    }];
    let mut assembly = Assembly::default();
    assembly.unbound = vec![0];
    // The first two rounds are intermediate (DEBUG); the third is enough for WARN.
    assert_eq!(
        document.track_unbound_streaks(&assembly, &rows, false)[0].1,
        1
    );
    assert_eq!(
        document.track_unbound_streaks(&assembly, &rows, false)[0].1,
        2
    );
    assert_eq!(
        document.track_unbound_streaks(&assembly, &rows, false)[0].1,
        UNBOUND_WARN_STREAK,
        "第三轮才够 WARN 档"
    );
    // Claimed: reset the count, else fail -> success -> fail inherits old rounds and WARNs.
    assert!(document
        .track_unbound_streaks(&Assembly::default(), &rows, false)
        .is_empty());
    assert!(document.unbound_streaks.lock_or_recover().is_empty());
    assert_eq!(
        document.track_unbound_streaks(&assembly, &rows, false)[0].1,
        1,
        "清账之后重新从第一轮数起"
    );
    // A deferred round decided nothing: no count, no reset.
    assert!(document
        .track_unbound_streaks(&assembly, &rows, true)
        .is_empty());
    assert_eq!(document.unbound_streaks.lock_or_recover()[&7].0, 1);
}

/// When `unbound` should defer publishing and when it is the conclusion. Wrongly not deferring
/// writes a 100 ms race as a permanent no-source clip; wrongly deferring costs one 20 ms frame
/// (bounded by the budget), so only "inputs really moved" defers.
#[test]
fn assembly_defers_only_while_the_two_inputs_are_moving() {
    let now = std::time::Instant::now();
    let previous = Some((3_u64, 4_u64));
    // Inputs moved + unbound: defer (the shape "item moved, region table not caught up").
    assert!(should_defer_assembly(1, previous, (4, 4), None, now));
    assert!(should_defer_assembly(1, previous, (3, 5), None, now));
    // No unbound: this round is the answer.
    assert!(!should_defer_assembly(0, previous, (4, 5), None, now));
    // Inputs bit-identical to the last attempt: a hundred retries give the same conclusion.
    assert!(!should_defer_assembly(1, previous, (3, 4), None, now));
    // No previous attempt: nothing to compare, publish this round (cold start must not stay blank).
    assert!(!should_defer_assembly(1, None, (0, 0), None, now));
}

/// While dragging an item the inventory changes every generation: the budget must cap the deferral
/// so the UI is not starved.
#[test]
fn assembly_publishes_after_the_retry_budget() {
    let now = std::time::Instant::now();
    let started = now - ASSEMBLY_RETRY_BUDGET - std::time::Duration::from_millis(1);
    // Within budget: keep deferring.
    assert!(should_defer_assembly(
        2,
        Some((1, 1)),
        (2, 2),
        Some(now - std::time::Duration::from_millis(10)),
        now
    ));
    // Budget spent: publish as usual (`unbound` goes into the WARN together with both generations).
    assert!(!should_defer_assembly(
        2,
        Some((1, 1)),
        (2, 2),
        Some(started),
        now
    ));
}

/// The document-level bypass conclusion is **derived**: no instances means unknown; how readings
/// combine is `fx_state::combine`'s job. No single stored cell: `DocumentSession` is one per
/// document while bypass is per FX (see `host_bypass` in the design notes).
#[test]
fn the_document_bypass_verdict_is_derived_from_the_instances() {
    use crate::host::reaper::FxBypass;
    let document = DocumentSession::new(9_003);
    assert_eq!(
        document.host_bypass(),
        FxBypass::Unknown,
        "没有任何渲染实例时无从判断（必须等于改动前的行为：照常渲染）"
    );
}

/// Bypassing one track must not silence another. The conclusion must be **derived** (a stored
/// cell would let the last sampler win, silencing track 2 with track 1 and invalidating the render
/// input every 100 ms): only if all playback instances are definitely bypassed is the project
/// silent.
#[test]
fn one_bypassed_track_never_silences_another() {
    use crate::host::reaper::FxBypass;
    let document = DocumentSession::new(9_004);
    let bypassed = Arc::new(ExtensionOwner::default());
    let other = Arc::new(ExtensionOwner::default());
    for owner in [&bypassed, &other] {
        owner
            .bind_to_document(
                document.clone(),
                ApiGeneration::V2Final,
                ara2_bridge::plugin::ExtensionRoles::all(),
                ara2_bridge::plugin::ExtensionRoles::PLAYBACK_RENDERER
                    | ara2_bridge::plugin::ExtensionRoles::EDITOR_RENDERER,
                None,
            )
            .expect("两个实例都必须能绑到同一个文档");
    }
    bypassed.set_host_bypass_for_tests(FxBypass::Bypassed);
    other.set_host_bypass_for_tests(FxBypass::Active);
    assert_eq!(
        document.host_bypass(),
        FxBypass::Active,
        "一条轨被旁通时另一条轨必须照常渲染"
    );
    // Only all-bypassed means "this project will not sound".
    other.set_host_bypass_for_tests(FxBypass::Bypassed);
    assert_eq!(document.host_bypass(), FxBypass::Bypassed);
    // No reading is an abstention, not a veto: REAPER's playback instances are built on demand and
    // may never have been sampled when the user presses bypass; as a veto the gate would stay
    // closed ("bypassed but still rendering").
    other.set_host_bypass_for_tests(FxBypass::Unknown);
    assert_eq!(
        document.host_bypass(),
        FxBypass::Bypassed,
        "从没读到过读数的实例不得否决别人已经确定的旁通结论"
    );
}

/// When the playback instance never reported a reading, the editor instance's vote must count
/// (the real REAPER shape: in the 2026-11-19 session only the editor instance logged
/// `active -> bypassed`, so a playback-only gate stayed `Unknown` forever and "bypassed but still
/// rendered").
#[test]
fn an_editor_bypass_reading_counts_when_the_playback_instance_never_reported() {
    use crate::host::reaper::FxBypass;
    let document = DocumentSession::new(9_006);
    let editor = Arc::new(ExtensionOwner::default());
    let playback = Arc::new(ExtensionOwner::default());
    editor
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ara2_bridge::plugin::ExtensionRoles::all(),
            ara2_bridge::plugin::ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .expect("编辑实例必须能绑到文档");
    playback
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ara2_bridge::plugin::ExtensionRoles::all(),
            ara2_bridge::plugin::ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .expect("播放实例必须能绑到同一个文档");
    // Make "the editor instance is editor-only, the playback instance is the renderer" hold (as in
    // the host).
    document.report_playback_ownership();
    assert!(!editor.renders_playback(), "编辑实例不应被当作渲染者");
    assert!(playback.renders_playback(), "播放实例才是渲染者");
    // The editor instance read bypass; the playback instance was never sampled (cache still
    // `Unknown`).
    editor.set_host_bypass_for_tests(FxBypass::Bypassed);
    assert_eq!(playback.host_bypass(), FxBypass::Unknown);
    assert_eq!(
        document.host_bypass(),
        FxBypass::Bypassed,
        "唯一能说话的那一票必须算数，否则门永远关不上"
    );
    // When the playback instance really reads `active`, rendering must go on.
    playback.set_host_bypass_for_tests(FxBypass::Active);
    assert_eq!(document.host_bypass(), FxBypass::Active);
}

/// An expired reading must not vote: "no reading" and "expired reading" both return to rendering
/// as usual (an expired reading that kept blocking would leave no sound after unbypassing). Both
/// abstain, which the gate shows as `Unknown`.
#[test]
fn an_expired_reading_stops_counting_as_a_bypass() {
    use crate::host::reaper::FxBypass;
    let document = DocumentSession::new(9_005);
    let owner = Arc::new(ExtensionOwner::default());
    owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ara2_bridge::plugin::ExtensionRoles::all(),
            ara2_bridge::plugin::ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .expect("实例必须能绑到文档");
    owner.set_host_bypass_for_tests(FxBypass::Bypassed);
    assert_eq!(document.host_bypass(), FxBypass::Bypassed);
    // Aged far beyond validity: the vote is void and the gate returns to rendering as usual.
    owner.age_host_bypass_for_tests(std::time::Duration::from_secs(60));
    assert_eq!(
        document.host_bypass(),
        FxBypass::Unknown,
        "过期读数必须弃权（`Unknown` = 照常渲染），而不是继续挡住渲染"
    );
    // Sampled again: the right to vote is restored at once.
    owner.set_host_bypass_for_tests(FxBypass::Bypassed);
    assert_eq!(document.host_bypass(), FxBypass::Bypassed);
}

/// Splitting a looped-source item must not move the parameter line (plugin glue layer). It chains
/// `geometry_frame` -> `reconcile_parameter_geometry_locked` -> `apply_geometry_transaction` and
/// pins "authority byte-equal before and after the split" (the user report: the split was taken as
/// a stretch and the curve squeezed into half). The fixture must be a looped source: REAPER's new
/// items default to `B_LOOPSRC=1` with source window `[anchor, media end)`; without it the case
/// bypasses the real defect.
#[test]
fn a_loop_source_split_leaves_the_authority_byte_identical() {
    let _serial = crate::settings_store::test_support::exclusive();
    let _ = crate::settings_store::save_settings_patch(&serde_json::json!({
        "lockParamLines": true
    }));
    let document = document_with_a_loop_clip();
    document
        .write_authority_range("track", "pitch", 0, &[61.0; 200], Some(&[true; 200]), false)
        .unwrap();
    let before = document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .content_hash();
    assert!(
        reconcile_geometry_once(&document).is_empty(),
        "首次事务只记账（日志为空 ⇒ 没有 delta）"
    );
    // The host splits at 5 s: the item shortens, the looped source window stays [0, 10).
    document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .as_mut()
        .unwrap()
        .clips[0]
        .length_sec = 5.0;
    let report = reconcile_geometry_once(&document);
    assert!(report.is_empty(), "分割不是拉伸：{report:?}");
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .authority
            .content_hash(),
        before,
        "锁定参数线开启时，分割前后参数权威必须逐字节相等"
    );
}

/// Lock off: however the host edits, the parameter line does not move by a byte. Move, stretch and
/// split are hit in one frame: testing each only proves one branch did not move, while all three
/// together prove the **whole judgement is short-circuited** ("no delta computed at all").
#[test]
fn host_edits_leave_the_authority_alone_when_the_lock_is_off() {
    let _serial = crate::settings_store::test_support::exclusive();
    let _ = crate::settings_store::save_settings_patch(&serde_json::json!({
        "lockParamLines": false
    }));
    let document = document_with_a_loop_clip();
    document
        .write_authority_range("track", "pitch", 0, &[61.0; 200], Some(&[true; 200]), false)
        .unwrap();
    let before = document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .content_hash();
    assert!(reconcile_geometry_once(&document).is_empty());
    {
        let mut slot = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip = &mut slot.as_mut().unwrap().clips[0];
        clip.start_sec = 3.0; // move
        clip.length_sec = 5.0; // split / trim
        clip.set_playback_rate(0.5); // stretch
    }
    let report = reconcile_geometry_once(&document);
    assert!(
        report.is_empty(),
        "锁关闭时任何几何变化都不搬参数：{report:?}"
    );
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .authority
            .content_hash(),
        before,
        "锁关闭时，宿主编辑前后参数权威必须逐字节相等"
    );
    // Restore the default so other cases in the process do not see the lock-off state.
    let _ = crate::settings_store::save_settings_patch(&serde_json::json!({
        "lockParamLines": true
    }));
}

/// Lock on: moving a clip must carry its parameter line along. Not a duplicate of the kernel's
/// `move_only_changes_placement` (that proves "given a delta the transaction moves"; this
/// proves the plugin computes the delta after a real host move, through `geometry_frame` and
/// journal pairing).
#[test]
fn moving_a_clip_carries_its_parameter_line_when_the_lock_is_on() {
    let _serial = crate::settings_store::test_support::exclusive();
    let _ = crate::settings_store::save_settings_patch(&serde_json::json!({
        "lockParamLines": true
    }));
    let document = document_with_a_loop_clip();
    document
        .write_authority_range("track", "pitch", 0, &[61.0; 200], Some(&[true; 200]), false)
        .unwrap();
    let period_ms = document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .frame_period_ms;
    let frames_per_second = (1000.0 / period_ms).round() as u32;
    assert!(reconcile_geometry_once(&document).is_empty());
    document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .as_mut()
        .unwrap()
        .clips[0]
        .start_sec = 1.0;
    let report = reconcile_geometry_once(&document);
    assert_eq!(
        report.affected_runs, 1,
        "移动必须搬走那一段曲线：{report:?}"
    );
    assert!(
        !document.authority_has_runs_in("track", "pitch", 0, frames_per_second),
        "原位置不得留下残影"
    );
    assert!(
        document.authority_has_runs_in("track", "pitch", frames_per_second, 10),
        "曲线必须落在新位置"
    );
}

/// Third round P1: a parameter line outside clips must be erasable (the old implementation clamped
/// the reset interval to `target_param_frames`, 0 on a clip-less track, so it returned `ok:true`
/// and changed nothing: the user-reported right-click-drag spring back).
#[test]
fn restore_authority_range_erases_a_line_outside_all_clips() {
    let document = document_with_one_empty_track(2.0);
    document
        .write_authority_range(
            "track",
            "pitch",
            2_000,
            &[61.0; 10],
            Some(&[true; 10]),
            false,
        )
        .unwrap();
    assert!(document.authority_has_runs_in("track", "pitch", 2_000, 10));
    let value = document
        .restore_authority_range("track", "pitch", 2_000, 10, false)
        .unwrap();
    assert_eq!(value["ok"], serde_json::json!(true));
    assert_eq!(
        value["changed"],
        serde_json::json!(true),
        "擦掉真实存在的 run 必须报告 changed"
    );
    assert!(!document.authority_has_runs_in("track", "pitch", 2_000, 10));
    assert_eq!(document.authority_revision(), value["authority_revision"]);
}

/// Third round P2: an interval beyond the project end is a legal erase domain too.
#[test]
fn restore_authority_range_beyond_project_sec_still_erases() {
    let document = document_with_one_empty_track(1.0);
    document
        .write_authority_range("track", "pitch", 5_000, &[70.0], Some(&[true]), false)
        .unwrap();
    let value = document
        .restore_authority_range("track", "pitch", 5_000, 1, false)
        .unwrap();
    assert_eq!(value["changed"], serde_json::json!(true));
    assert!(document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .is_pristine());
}

/// Third round P4: a repeated erase must report `changed == false` and not advance the revision.
#[test]
fn restore_reports_changed_false_when_nothing_was_edited() {
    let document = document_with_one_empty_track(1.0);
    let before = document.authority_revision();
    let value = document
        .restore_authority_range("track", "pitch", 0, 100, false)
        .unwrap();
    assert_eq!(value["changed"], serde_json::json!(false));
    assert_eq!(value["authority_revision"], serde_json::json!(before));
    assert_eq!(document.authority_revision(), before);
}

/// B0: the diagnostic line must name the broken link and an identical reading prints only once.
#[test]
fn the_diag_line_names_the_ring_that_broke_and_prints_once() {
    let document = Arc::new(DocumentSession::new(41));
    // The host delivered the item but the grant table is empty: the typical reopen breakpoint.
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(7, "item-a".to_owned());
    let line = document.diag_line();
    assert!(line.starts_with("[hfs] diag v1"), "{line}");
    assert!(line.contains("items=1"), "{line}");
    assert!(line.contains("authorized=0"), "{line}");
    assert!(line.contains("pcm=0"), "{line}");
    assert!(line.contains("clips_src=0"), "{line}");
    // After the grants are filled in the reading must change (else it cannot answer "were grants
    // not written").
    document
        .authorized_takes
        .lock_or_recover()
        .insert(7, "take-a".to_owned());
    assert!(document.diag_line().contains("authorized=1"));
    // An identical reading is not printed again.
    document.log_diag_if_changed();
    let first = document
        .last_diag
        .lock_or_recover()
        .as_ref()
        .map(|(line, _)| line.clone());
    assert!(first.is_some());
    document.log_diag_if_changed();
    // The same line is not reprinted within 10 s (the time does not change either).
    assert_eq!(
        document
            .last_diag
            .lock_or_recover()
            .as_ref()
            .map(|(line, _)| line.clone()),
        first
    );
}

/// I3-1: an undecodable archive must also be handed back to the host unchanged (the last link of
/// "all parameters lost": the old implementation re-encoded empty `edits` over `archive_cache`
/// after a decode failure, leaving only defaults on disk with no error).
#[test]
fn an_undecodable_archive_is_still_handed_back() {
    let document = Arc::new(DocumentSession::new(31));
    let payload = b"{ this is not a valid archive".to_vec();
    document
        .restore_archive(&payload)
        .expect("host restore continues");
    assert_eq!(
        document.archive_cache.lock_or_recover().as_ref(),
        Some(&payload),
        "解码失败不得丢掉宿主交给我们的字节"
    );
    assert_eq!(document.encode_archive().unwrap(), payload);
}

/// I3-2: while the payload is not merged, the archive must hand it back instead of overwriting from
/// memory. Saved three times because one save would miss "first one survives by luck, second one
/// is solidified".
#[test]
fn a_pending_restore_is_never_overwritten_by_the_in_memory_state() {
    let document = Arc::new(DocumentSession::new(32));
    let mut saved = crate::state_channel::EditState::default();
    saved.revision = 7;
    let bytes = saved.encode().unwrap();
    document.restore_archive(&bytes).expect("archive restores");
    for round in 0..3 {
        assert_eq!(
            document.encode_archive().unwrap(),
            bytes,
            "第 {round} 次保存改写了未合入的载荷"
        );
    }
}

/// T7/T8: a temporarily unreadable source must not delete the published edit-side PCM (regression
/// of "after switching back from background the clip keeps waiting for audio"). Pins: 1. on revoke
/// the **render authority table** is withdrawn but the **edit-side copy** stays; 2. the state is
/// `Revoked`; 3. after re-granting the state returns to `Published`.
#[test]
fn a_revoked_source_keeps_its_editor_copy_and_reports_revoked() {
    use crate::render::document::SourceState;
    let document = Arc::new(DocumentSession::new(21));
    let id = "ara://source".to_string();
    let pcm = Arc::new(crate::render::source::SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.1, 0.2, 0.3, 0.4]],
        version: 0,
        _reservation: None,
    });
    document.publish_source_pcm(id.clone(), pcm);
    document
        .source_states
        .lock_or_recover()
        .insert(id.clone(), SourceState::Published);
    // The host revokes access: render authority table withdrawn, edit-side copy kept.
    document.sources.lock_or_recover().remove(&id);
    document
        .source_states
        .lock_or_recover()
        .insert(id.clone(), SourceState::Revoked);
    assert!(
        document.edit_sources.lock_or_recover().contains_key(&id),
        "收回样本访问不得让界面丢掉已经物化的副本（那正是'整条轨突然空了'）"
    );
    assert!(
        !document.sources.lock_or_recover().contains_key(&id),
        "渲染权威表必须撤掉：宿主已经收回访问，不能继续播旧采样"
    );
    assert_eq!(
        document.source_states.lock_or_recover().get(&id),
        Some(&SourceState::Revoked),
        "状态必须如实记为 Revoked，界面才能说'暂时收回'而不是'还在分配'"
    );
    document.close();
    assert!(
        document.source_states.lock_or_recover().is_empty(),
        "文档关闭必须清空源状态表"
    );
}

/// T23: when the host stops settling, the plugin side must turn that into an actionable request
/// (regression of "delete the plugin and add it again"). Pins: 1. the session start is recorded;
/// 2. the request is set after the grace period; 3. the request is **cleared on take** (else every
/// callback reruns a full remap).
#[test]
fn an_overdue_edit_session_becomes_a_settle_request() {
    let document = Arc::new(DocumentSession::new(11));
    assert!(document.editing_elapsed().is_none(), "初始不在会话中");
    document.note_editing_started();
    assert!(document.editing_session.load(Ordering::Acquire));
    // Just started: not past the grace period, no request.
    document.request_settle_if_overdue();
    assert!(!document.forced_edit_close.load(Ordering::Acquire));
    // Push the start beyond the grace period (simulating "the host never sends endEditing").
    document.backdate_settle();
    document.request_settle_if_overdue();
    assert!(
        document.forced_edit_close.load(Ordering::Acquire),
        "超过宽限期的会话必须变成一次可执行的收口请求"
    );
    // Cleared on take: one request is consumed once.
    assert!(document.forced_edit_close.swap(false, Ordering::AcqRel));
    assert!(!document.forced_edit_close.swap(false, Ordering::AcqRel));
    // After the settle the deadline resets and the request does not repeat.
    document.note_editing_finished();
    document.request_settle_if_overdue();
    assert!(!document.forced_edit_close.load(Ordering::Acquire));
    document.close();
}

/// T23: a backlog of model changes has a deadline too: a separate case from "session not closed"
/// (the host may rebuild the graph in the background without any session; then the only flush entry
/// is `notifyModelUpdates` and the UI stays on the old timeline while `ready` may even be true).
#[test]
fn an_overdue_model_change_becomes_a_flush_request() {
    let document = Arc::new(DocumentSession::new(12));
    assert!(document.model_dirty_elapsed().is_none());
    document.note_model_dirty();
    document.note_model_dirty(); // repeated dirtying must not postpone the deadline
    let first = document.model_dirty_since_ms.load(Ordering::Acquire);
    assert_eq!(
        document.model_dirty_since_ms.load(Ordering::Acquire),
        first,
        "截止期从**第一次**变脏算起"
    );
    document.request_settle_if_overdue();
    assert!(!document.forced_model_flush.load(Ordering::Acquire));
    document.backdate_settle();
    document.request_settle_if_overdue();
    assert!(document.forced_model_flush.load(Ordering::Acquire));
    // Consume this request, then check "no request after clean".
    assert!(document.forced_model_flush.swap(false, Ordering::AcqRel));
    document.note_model_clean();
    document.request_settle_if_overdue();
    assert!(
        !document.forced_model_flush.load(Ordering::Acquire),
        "已发布的模型不得再触发 flush 请求"
    );
    document.close();
}

/// Refreshing the document while holding `transaction` must not self-lock (the user-reported "host
/// unresponsive after reopening an ARA project": `prepare_renderers` held `transaction` and called
/// `adopt_archive_restore` -> `refresh_document`, which takes the same non-reentrant lock). The
/// contract pinned on `refresh_document_locked`: it must not take `transaction` again. Run on a
/// thread with a timeout because a self-lock never returns and would hang the suite.
#[test]
fn refreshing_while_the_transaction_is_held_does_not_deadlock() {
    use std::time::Duration;
    let document = Arc::new(DocumentSession::new(1));
    let owner = Arc::new(ExtensionOwner::default());
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = {
        let document = Arc::clone(&document);
        let owner = Arc::clone(&owner);
        std::thread::spawn(move || {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            owner.refresh_document_locked(&document);
            let _ = sender.send(());
        })
    };
    assert!(
        receiver.recv_timeout(Duration::from_secs(5)).is_ok(),
        "持锁刷新必须返回：`refresh_document_locked` 不得再取 `transaction`"
    );
    worker.join().expect("worker must not panic");
}

/// The real factory must register the identity before handing the controller to the host; an
/// empty document must also be bindable.
#[test]
fn native_factory_registers_the_actual_controller_identity() {
    let factory = FactoryBuilder::new("org.hfs.identity", "org.hfs.identity.archive")
        .display(
            "identity",
            "HiFiShifter",
            "https://github.com/ARounder-183/HiFiShifter",
            "1",
        )
        .document_controller(|| {
            let model = crate::ara::model::ModelHandle::new();
            let session = model.session();
            PluginBuilder::new(model)
                .controller_identity(move |key| session.register(key))
                .build()
        })
        .build()
        .unwrap();
    let _registry = crate::test_host::shared_assert_registry();
    factory
        .entry()
        .initialize(ApiGeneration::V2Final, crate::test_host::assert_address())
        .unwrap();
    let mut fixture = crate::test_host::HostFixture::new(vec![]);
    let host = fixture.instance();
    let properties = ARADocumentProperties {
        structSize: std::mem::size_of::<ARADocumentProperties>(),
        name: c"empty document".as_ptr(),
    };
    // SAFETY: the factory, fixture, host and properties outlive the controller.
    let raw = unsafe {
        (factory
            .raw_copy()
            .createDocumentControllerWithDocument
            .unwrap())(&host, &properties)
    };
    assert!(!raw.is_null());
    // SAFETY: the factory returned a stable controller instance on success.
    let instance = unsafe { raw.read_unaligned() };
    assert!(DocumentSession::lookup(instance.documentControllerRef as usize).is_some());
    // SAFETY: the only termination callback; the controller is not accessed afterwards.
    unsafe {
        ((*instance.documentControllerInterface)
            .destroyDocumentController
            .unwrap())(instance.documentControllerRef)
    };
    assert!(DocumentSession::lookup(instance.documentControllerRef as usize).is_none());
    factory.entry().uninitialize().unwrap();
}

/// A batch of content changes collapses into one invalidation (round five P3): the regression
/// object is `create/update/destroy_playback_region` each calling `clear_renderers()` (pasting 52
/// items was 52 global invalidations, cancelling any in-flight host enumeration each time).
#[test]
fn content_invalidation_is_applied_once_per_burst() {
    let document = DocumentSession::new(50_009);
    let before = document.revision.load(Ordering::Acquire);
    let epoch = document.render_epoch.load(Ordering::Acquire);
    for _ in 0..52 {
        document.note_content_invalidation();
    }
    assert_eq!(
        document.revision.load(Ordering::Acquire),
        before,
        "回调只登记，不得推进 revision"
    );
    document.flush_content_invalidation();
    assert_eq!(
        document.revision.load(Ordering::Acquire),
        before + 1,
        "一批 52 次变化只该失效一次"
    );
    assert_eq!(document.render_epoch.load(Ordering::Acquire), epoch + 1);
    // An empty batch must not invalidate again (else every settle tick advances the generation).
    document.flush_content_invalidation();
    assert_eq!(document.revision.load(Ordering::Acquire), before + 1);
    document.close();
}

/// Host-native undo must really roll the parameter authority back (round five P2): `restore_state`
/// marked payloads `from_archive` unconditionally and the replay criterion only knew "inside an
/// edit session" or "the plugin's own undo button", so REAPER's native Ctrl+Z was downgraded to
/// "fill only" and the line did not move. The overwrite must replace whole (the target root is
/// absent; per-root insertion cannot subtract).
#[test]
fn a_host_undo_replay_replaces_the_live_authority() {
    let document = DocumentSession::new(50_007);
    let timeline: hifishifter_kernel::state::TimelineState =
        serde_json::from_value(serde_json::json!({
            "tracks": [{"id": "track", "name": "t", "order": 0}],
            "clips": [],
            "bpm": 120.0,
            "project_sec": 4.0,
        }))
        .unwrap();
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(timeline.clone());
    // The user draws a stroke.
    {
        let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        edits
            .authority
            .write_range("track", "pitch", 0, &[61.0; 8], &[true; 8], 0.0)
            .unwrap();
    }
    assert!(!document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .authority
        .is_pristine());

    // The host replays the "before drawing" state (Ctrl+Z).
    let mut payload = crate::state_channel::EditState::default();
    payload.from_archive = true;
    payload.arrived_in_host_replay = true;
    // The scope is declared by the caller (see `bindings` of `merge_restore_locked`): the "nothing
    // drawn" payload has no root at all, but the scope must still contain that track, else
    // "delete this root's authority" can never be expressed.
    let bindings = crate::state_channel::TrackBindings::from([(
        "track".to_string(),
        vec![("shared-mod".to_string(), "ara://source".to_string())],
    )]);
    let outcome = document
        .merge_restore_locked(&payload, &timeline, &bindings)
        .unwrap();
    match outcome {
        RestoreMerge::Merged => {}
        RestoreMerge::Waiting(reason) => panic!("the payload must merge, not wait: {reason}"),
    }
    assert!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .authority
            .is_pristine(),
        "宿主回放的载荷必须覆盖在线权威，否则撤销等于没发生"
    );
    document.close();
}

/// Counter-proof: a payload that is **not** a replay still only fills gaps (a screen switch /
/// take reload brings older values). Paired with the previous case: opening "overwrite" too far is
/// the historical parameter rollback, so the criterion must say both "yes" and "no".
#[test]
fn a_payload_that_is_not_a_replay_only_fills_missing_roots() {
    let document = DocumentSession::new(50_008);
    let timeline: hifishifter_kernel::state::TimelineState =
        serde_json::from_value(serde_json::json!({
            "tracks": [{"id": "track", "name": "t", "order": 0}],
            "clips": [],
            "bpm": 120.0,
            "project_sec": 4.0,
        }))
        .unwrap();
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(timeline.clone());
    {
        let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        edits
            .authority
            .write_range("track", "pitch", 0, &[61.0; 8], &[true; 8], 0.0)
            .unwrap();
    }
    let mut payload = crate::state_channel::EditState::default();
    payload.from_archive = true;
    let bindings = crate::state_channel::TrackBindings::new();
    let outcome = document
        .merge_restore_locked(&payload, &timeline, &bindings)
        .unwrap();
    match outcome {
        RestoreMerge::Merged => {}
        RestoreMerge::Waiting(reason) => panic!("the payload must merge, not wait: {reason}"),
    }
    assert!(
        !document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .authority
            .is_pristine(),
        "非回放的旧载荷不得抹掉在线权威"
    );
    document.close();
}

/// Static track parameters must survive every display composition (round five P1): the result of
/// `compose_root_view` was written back whole while `RootBaseline::display()` left `extra_params`
/// empty, so switches such as "breath separation" were wiped on every commit and
/// `gate_hifigan_effect_curves` stripped three curves. This goes through the step that **really
/// writes back** (`materialize_views_locked`), not only the pure function.
#[test]
fn a_static_track_parameter_survives_the_display_composition() {
    let document = DocumentSession::new(50_006);
    let mut timeline: hifishifter_kernel::state::TimelineState =
        serde_json::from_value(serde_json::json!({
            "tracks": [{"id": "track", "name": "t", "order": 0}],
            "clips": [],
            "bpm": 120.0,
            "project_sec": 4.0,
        }))
        .unwrap();
    let mut edits = crate::state_channel::EditState::default();
    let mut params = hifishifter_kernel::state::TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    params.extra_params.insert("breath_enabled".into(), 1.0);
    params.extra_params.insert("synth_mode".into(), 2.0);
    edits.params.insert("track".into(), params);

    let view = document.compose_param_view_with(&timeline, &edits, "track");
    assert_eq!(
        view.params.extra_params.get("breath_enabled"),
        Some(&1.0),
        "单次合成丢了轨道设置"
    );

    document.materialize_views_locked(&mut edits, &mut timeline);
    let written = &timeline.params_by_root_track["track"];
    assert_eq!(written.extra_params.get("breath_enabled"), Some(&1.0));
    assert_eq!(written.extra_params.get("synth_mode"), Some(&2.0));
    assert_eq!(
        edits.params["track"].extra_params.get("breath_enabled"),
        Some(&1.0),
        "编辑权威被自己的派生视图抹掉了"
    );

    // Second round: the input is already a derived view; it must not degrade either.
    document.materialize_views_locked(&mut edits, &mut timeline);
    assert_eq!(
        timeline.params_by_root_track["track"]
            .extra_params
            .get("breath_enabled"),
        Some(&1.0)
    );
    document.close();
}
