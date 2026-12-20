//! Pure-function regression tests for multi-region geometry matching.

use hifishifter_plugin_core::sync::{self, MutexExt};
use std::sync::Arc;

/// Adjusts a region to a window compatible with the fixture item
/// (`D_POSITION=1 / D_LENGTH=4 / D_STARTOFFS=0 / D_PLAYRATE=0.5`).
fn align_with_fixture_item(region: &mut hifishifter_ara::mapping::AraPlaybackRegion) {
    region.start_in_playback_time = 1.;
    region.duration_in_playback_time = 4.;
    region.start_in_modification_time = 0.;
    region.duration_in_modification_time = 2.;
}

fn fixture_host() -> &'static crate::host::MockHost {
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    host
}

/// Regions in a group that match are bound; the rest stay unbound (no guessing, no fallback).
#[test]
fn only_the_regions_matching_a_host_item_are_bound() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    let second = (&*ids[1] as *const u8) as u64;
    // The fixture has one item: make it compatible with `first`; `second` stays put (no match).
    {
        let mut regions = document.regions.lock_or_recover();
        align_with_fixture_item(regions.get_mut(&first).unwrap());
    }
    // Assign the second region to the same owner too: one instance managing a region group.
    let raw = owner.binding.lock_or_recover().as_ref().unwrap().as_raw();
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            second as *mut _,
        );
    }
    let host = fixture_host();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    let bound = owner.host_geometries().expect("至少一条 region 必须绑定");
    assert_eq!(bound.len(), 1, "对不上的 region 不得被绑定");
    assert_eq!(bound[0].region_key, first);
    assert!(bound[0].geometry.item_id.starts_with('{'));
    document.close();
}

/// Two regions inside the same item => **both bind**. The old contract allowed one region per
/// item and the writer deduplicated (`bound.retain(seen.insert(item_id))`), but REAPER gives
/// one region per loop section for a loop-extended item; deduplication kept only the first, so
/// the extra Clips could not be dragged and stayed silent after reopening. An item now owns N
/// regions, all registered in `region_items`; uniqueness comes from the binding criterion
/// itself (`unique_geometry_for_region`: smallest span, ambiguity dropped).
#[test]
fn two_regions_inside_one_item_both_bind() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    let second = (&*ids[1] as *const u8) as u64;
    {
        let mut regions = document.regions.lock_or_recover();
        align_with_fixture_item(regions.get_mut(&first).unwrap());
        align_with_fixture_item(regions.get_mut(&second).unwrap());
    }
    let raw = owner.binding.lock_or_recover().as_ref().unwrap().as_raw();
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            second as *mut _,
        );
    }
    let host = fixture_host();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    let bound = owner
        .host_geometries()
        .expect("同一个 item 的两条 region 必须都能绑定");
    assert_eq!(bound.len(), 2, "循环 item 合法地拥有多条 region");
    let keys: Vec<u64> = bound.iter().map(|entry| entry.region_key).collect();
    assert!(keys.contains(&first) && keys.contains(&second));
    let items: std::collections::BTreeSet<&str> = bound
        .iter()
        .map(|entry| entry.geometry.item_id.as_str())
        .collect();
    assert_eq!(items.len(), 1, "两条 region 指向的是同一个宿主 item");
    document.close();
}

/// **Invariant: the geometry readout describes only "this solve".** After split-then-undo the
/// user saw a never-clearing region mismatch because the verdict read `binding_report`, a
/// fingerprint for log deduplication refreshed only on the multi-region path; undo then
/// invalidated the geometry cache and zeroed `claimed_items`, leaving "old failure + zero
/// claims" permanently true. The readout now shares its source with the entries: never solved
/// => `None`, so callers can only fall back to "still waiting", never assert "no match".
#[test]
fn the_geometry_readout_describes_this_solve_only() {
    use std::sync::atomic::Ordering;

    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    let second = (&*ids[1] as *const u8) as u64;
    // Never solved: no verdict at all (especially not "1 assigned, 0 bound").
    assert_eq!(
        owner.host_geometry_readout(&document),
        None,
        "没有求解过的实例不得报告任何 region 计数"
    );
    {
        let mut regions = document.regions.lock_or_recover();
        align_with_fixture_item(regions.get_mut(&first).unwrap());
    }
    let raw = owner.binding.lock_or_recover().as_ref().unwrap().as_raw();
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            second as *mut _,
        );
    }
    let host = fixture_host();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_geometry();
    assert_eq!(
        owner.host_geometry_readout(&document),
        Some((2, 1)),
        "两条 region 只有一条能按几何唯一匹配：读数必须如实分开这两个数"
    );
    // Cache expired (undo / new region / host project change): back to `None`, not "all 2
    // unmatched".
    document.scope_revision.fetch_add(1, Ordering::AcqRel);
    assert_eq!(
        owner.host_geometry_readout(&document),
        None,
        "缓存过期时必须退回\"没有求解\"，绝不能变成\"全都对不上\""
    );
    document.close();
}

// ── Binding readout dedup and backoff (regression for the 2026-10-12 log spam) ──
//
// Reported: REAPER in the background for 35 minutes logged `multi-region owner` /
// `no unique host item` 16,769 times, filling three 8 MB rotated files. Both lines were
// unconditional, and "2 regions vs 1 candidate item" on a folder parent track is a structural
// mismatch that does not self-heal within 100 ms. Dedup stops the log half of the path,
// backoff stops the full host-project enumeration on the same cadence (about 22,000 times in
// 35 minutes).

/// Builds a "assigned but none bound" readout.
fn unbound_report(candidates: usize) -> super::BindingReport {
    super::BindingReport {
        assigned: vec![1, 2],
        bound: Vec::new(),
        unmatched: vec![1, 2],
        dropped: 0,
        candidates,
    }
}

/// **Invariant: the same binding readout is logged once.** The reverse assertion (a changed
/// candidate count must pass through) matters equally: dedup most often fails by swallowing
/// real changes.
#[test]
fn a_repeated_binding_reading_is_not_reported_twice() {
    let owner = super::ExtensionOwner::default();
    let report = unbound_report(1);
    assert!(owner.binding_report_is_new(&report), "第一次必须输出");
    for _ in 0..20 {
        assert!(
            !owner.binding_report_is_new(&report),
            "同一读数不得重复输出 —— 这正是刷屏的成因"
        );
    }
    let changed = unbound_report(2);
    assert!(
        owner.binding_report_is_new(&changed),
        "候选数变了就是新读数，去重不得吞掉真实变化"
    );
}

/// **Invariant: failure -> recovery -> the same failure logs a second line.** Dedup state not
/// cleared on recovery would hide later regressions, harder to diagnose than spam.
#[test]
fn a_recurring_failure_after_recovery_is_reported_again() {
    let owner = super::ExtensionOwner::default();
    let failure = unbound_report(1);
    assert!(owner.binding_report_is_new(&failure));
    let recovered = super::BindingReport {
        assigned: vec![1, 2],
        bound: vec![1, 2],
        unmatched: Vec::new(),
        dropped: 0,
        candidates: 2,
    };
    assert!(
        !owner.binding_report_is_new(&recovered),
        "全部绑上不是需要报告的读数"
    );
    assert!(
        owner.binding_report_is_new(&failure),
        "恢复后再次失败必须重新报告"
    );
}

/// **Invariant: duplicate claims (dropped>0) are also a readout worth reporting.**
#[test]
fn a_dropped_claim_is_reported_even_without_unmatched_regions() {
    let owner = super::ExtensionOwner::default();
    let dropped = super::BindingReport {
        assigned: vec![1, 2],
        bound: vec![1],
        unmatched: Vec::new(),
        dropped: 1,
        candidates: 1,
    };
    assert!(owner.binding_report_is_new(&dropped));
    assert!(!owner.binding_report_is_new(&dropped));
}

/// **Invariant: structural failures back off and are capped.** The cap is mandatory: without
/// it 10 Hz becomes "never enumerate", and the plug-in could not notice the host fixing the
/// mismatch itself (e.g. an item dragged into place without advancing the generation).
#[test]
fn structural_binding_failures_back_off_and_cap() {
    let owner = super::ExtensionOwner::default();
    assert_eq!(
        owner.enumeration_interval(),
        super::HOST_ENUMERATION_INTERVAL,
        "无失败时保持 100ms"
    );
    let failure: Result<Vec<crate::host::geometry::BoundHostGeometry>, super::GeometryFailure> =
        Err(super::GeometryFailure::Structural(
            super::BINDING_NO_UNIQUE_ITEM,
        ));
    // First failure: record the generation, tier stays 0 => the next retry is still 100 ms.
    owner.note_geometry_outcome(&failure, Some(7));
    assert_eq!(
        owner.enumeration_interval(),
        super::HOST_ENUMERATION_INTERVAL
    );
    let mut previous = std::time::Duration::ZERO;
    for _ in 0..20 {
        owner.note_geometry_outcome(&failure, Some(7));
        let delay = owner.enumeration_interval();
        assert!(delay >= previous, "退避不得回退");
        assert!(
            delay <= std::time::Duration::from_secs(4),
            "退避必须封顶，否则宿主自己修好了也发现不了"
        );
        previous = delay;
    }
    assert_eq!(
        previous,
        std::time::Duration::from_secs(4),
        "上限必须是 4 秒"
    );
}

/// **Invariant: a host geometry-generation change returns to full speed at once.** Backoff
/// must not cost responsiveness; without this, users wait 4 s after editing the project.
#[test]
fn a_host_change_resets_the_backoff_immediately() {
    let owner = super::ExtensionOwner::default();
    let failure: Result<Vec<crate::host::geometry::BoundHostGeometry>, super::GeometryFailure> =
        Err(super::GeometryFailure::Structural(
            super::BINDING_NO_UNIQUE_ITEM,
        ));
    for _ in 0..20 {
        owner.note_geometry_outcome(&failure, Some(7));
    }
    assert_eq!(
        owner.enumeration_interval(),
        std::time::Duration::from_secs(4)
    );
    owner.note_geometry_outcome(&failure, Some(8));
    assert_eq!(
        owner.enumeration_interval(),
        super::HOST_ENUMERATION_INTERVAL,
        "工程真变了必须立刻回到 100ms"
    );
}

/// **Invariant: state-change failures do not back off.** Authorization revocation / document
/// close either heal quickly or are already terminal; backing off only slows recovery.
#[test]
fn non_structural_failures_do_not_back_off() {
    let owner = super::ExtensionOwner::default();
    for error in [
        "host geometry authorization revoked",
        "host extension unavailable",
        "host project changed during cached geometry refresh",
    ] {
        let failure: Result<Vec<crate::host::geometry::BoundHostGeometry>, super::GeometryFailure> =
            Err(error.into());
        for _ in 0..10 {
            owner.note_geometry_outcome(&failure, Some(1));
        }
        assert_eq!(
            owner.enumeration_interval(),
            super::HOST_ENUMERATION_INTERVAL,
            "{error} 是状态变化，不是结构性问题"
        );
    }
}

/// **Invariant: one successful solve resets all backoff.**
#[test]
fn a_successful_solve_resets_the_backoff() {
    let owner = super::ExtensionOwner::default();
    let failure: Result<Vec<crate::host::geometry::BoundHostGeometry>, super::GeometryFailure> =
        Err(super::GeometryFailure::Structural(
            super::BINDING_NO_UNIQUE_ITEM,
        ));
    for _ in 0..20 {
        owner.note_geometry_outcome(&failure, Some(1));
    }
    assert!(owner.enumeration_interval() > super::HOST_ENUMERATION_INTERVAL);
    owner.note_geometry_outcome(&Ok(Vec::new()), Some(1));
    assert_eq!(
        owner.enumeration_interval(),
        super::HOST_ENUMERATION_INTERVAL
    );
}

/// **Invariant (WP-9): once a binding holds, another refresh round makes no host calls.** The
/// old code re-ran "enumerate the whole track tree + unique match" per assigned region every
/// round: O(item x region) host calls on the host thread with mostly identical results, which
/// amplified "idle also stutters" under 10 Hz polling. Steady state must be zero host calls;
/// the count comes from the fixture's call record, not an estimate.
#[test]
fn a_verified_binding_costs_no_host_calls() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    {
        let mut regions = document.regions.lock_or_recover();
        align_with_fixture_item(regions.get_mut(&first).unwrap());
    }
    let host = fixture_host();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    // Inventory lands first: verification reads only local facts, so it must really exist.
    owner.refresh_ui_inventory();
    let bound = owner.host_geometries().expect("夹具里的 region 必须绑得上");
    assert_eq!(bound.len(), 1);
    // The binding edge is written by the inventory refresh; record it with the same semantics.
    {
        let mut items = document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems);
        let items = Arc::make_mut(&mut *items);
        for entry in &bound {
            items.insert(entry.region_key, entry.geometry.item_id.clone());
        }
    }
    assert!(
        document.inventory_is_complete(),
        "前提：清单完整，验证才有资格下结论"
    );
    assert!(
        !document.ui_tracks_snapshot().is_empty(),
        "前提：清单里真的有条目，否则这条用例证明不了\"零调用\""
    );
    host.reset();
    let verified = owner
        .host_geometries()
        .expect("验证通过之后必须返回同一份绑定");
    assert_eq!(verified.len(), bound.len());
    assert_eq!(
        verified[0].geometry.item_id, bound[0].geometry.item_id,
        "验证不得换绑到别的 item"
    );
    assert!(
        host.calls().is_empty(),
        "验证路径不得发出任何宿主调用，实际调用了 {:?}",
        host.calls()
    );
    document.close();
}

/// **Invariant: a real deletion enters a bounded wait instead of re-solving forever.**
/// Deletion and jitter look the same in verification (the item is missing from the
/// inventory); but when the inventory is complete, "missing" means deletion: the first failure
/// may retry at once (enumeration may be a beat slower than the delete), backoff starts at the
/// second, and after the fifth it stops until assignments or document facts change.
#[test]
fn a_deleted_item_enters_a_bounded_wait() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    {
        let mut regions = document.regions.lock_or_recover();
        align_with_fixture_item(regions.get_mut(&first).unwrap());
    }
    let host = fixture_host();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_ui_inventory();
    let bound = owner.host_geometries().expect("夹具里的 region 必须绑得上");
    {
        let mut items = document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems);
        let items = Arc::make_mut(&mut *items);
        for entry in &bound {
            items.insert(entry.region_key, entry.geometry.item_id.clone());
        }
    }
    // The host item is really gone (user deleted it) and this round's inventory is a complete
    // empty table.
    //
    // Not via `refresh_ui_inventory`: the inventory layer keeps the previous inventory when a
    // whole round reads no item (an empty table is more likely authorization jitter). This test
    // needs "the inventory really lacks the item", so edit it as a successful complete
    // enumeration would.
    host.inventory_empty.set(true);
    for track in Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .values_mut()
    {
        track.items.clear();
    }
    assert!(
        document.inventory_is_complete(),
        "前提：清单完整，\"缺席\"才是删除证据"
    );
    // Round one: may retry at once; the error is still "no unique item".
    let first_error = owner.host_geometries().expect_err("item 没了就不该再绑上");
    assert_eq!(
        first_error.into_message(),
        super::BINDING_NO_UNIQUE_ITEM,
        "第一次失败不该直接报\"在等宿主\""
    );
    // Round two: enters waiting.
    let second_error = owner.host_geometries().expect_err("仍未绑上");
    assert_eq!(
        second_error.into_message(),
        super::BINDING_AWAITING_HOST_AUDIO,
        "连续两次失败 ⇒ 明确进入有界等待"
    );
    // Round three: no solving inside the backoff window (error still "waiting for the host").
    let third_error = owner.host_geometries().expect_err("退避期间不该重解");
    assert_eq!(
        third_error.into_message(),
        super::BINDING_AWAITING_HOST_AUDIO
    );
    document.close();
}

/// **Invariant (WP-6 / RC-6): solving uses the document's published inventory, not per-owner
/// enumeration.** The live-enumeration path is made to fail (host reports zero items) while
/// the document inventory still holds the item, so a successful solve can only come from the
/// published inventory (53 instances share one enumeration done at document level; binding
/// only matches). The claim edge (`region_items`) is deliberately cleared, or
/// verification-first would hit before the solve path.
#[test]
fn the_solve_matches_against_the_published_inventory() {
    let (model, owners, ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    let first = (&*ids[0] as *const u8) as u64;
    {
        let mut regions = document.regions.lock_or_recover();
        align_with_fixture_item(regions.get_mut(&first).unwrap());
    }
    let host = fixture_host();
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    // The inventory lands but leaves no claim edge.
    owner.refresh_ui_inventory();
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .clear();
    assert!(
        !document.ui_tracks_snapshot().is_empty(),
        "前提：文档清单里必须真的有条目"
    );
    // The live-enumeration path now finds nothing.
    host.inventory_empty.set(true);
    host.reset();
    let bound = owner
        .host_geometries()
        .expect("清单里有那条 item ⇒ 必须能按它匹配出来");
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].region_key, first);
    assert!(
        !host.calls().iter().any(|call| call == "GetTrackMediaItem"),
        "求解不得再枚举 item；实际调用了 {:?}",
        host.calls()
    );
    document.close();
}
