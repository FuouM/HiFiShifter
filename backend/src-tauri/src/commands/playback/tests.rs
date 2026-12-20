use super::{
    bg_render_restart_request_is_stale, clip_work_is_complete, render_priority_key,
    render_request_debounce_remaining_ms, resolve_play_start_sec, should_follow_up_render,
    BG_RENDER_DEBOUNCE_MS, BG_RENDER_RESTART_QUIET_WINDOW_MS,
};

/// 起播点就是引擎位置，且必须被钳成合法秒数。
///
/// 【为什么这条是回归锚点】第一轮把前端 Redux 镜像当作起播点传进来，
/// 于是"引擎在 50s、镜像还在 3s"时播放会从 3s 开始。现在起播点只有一个
/// 来源（引擎），这里只需保证不把 NaN/负数写进帧计数。
#[test]
fn the_play_start_point_comes_from_the_engine_and_is_sanitised() {
    assert_eq!(resolve_play_start_sec(12.5), 12.5);
    assert_eq!(resolve_play_start_sec(0.0), 0.0);
    assert_eq!(resolve_play_start_sec(-4.0), 0.0);
    assert_eq!(resolve_play_start_sec(f64::NAN), 0.0);
    assert_eq!(resolve_play_start_sec(f64::INFINITY), 0.0);
}

/// 过滤决策核心：只有"键已登记 **且** 条目在缓存中"才被剔除。
///
/// 用受控替身覆盖四类边界，其中两个"半成品"状态是最危险的 —— 误剔它们会让
/// 快照解析到空 PCM，等待中的传输层永久冻结。
#[test]
fn completed_clip_ids_only_drops_fully_ready_clips() {
    use hifishifter_kernel::synth_clip_cache::RenderedClipCacheKey;
    use std::collections::HashSet;

    let key = |id: &str, hash: u64| RenderedClipCacheKey {
        clip_id: id.to_string(),
        param_hash: hash,
    };
    let clips = [
        key("done", 1),         // 已登记 + 在缓存 → 剔除
        key("evicted", 2),      // 已登记但条目被 LRU 逐出 → 保留
        key("unregistered", 3), // 在缓存但未登记 → 保留（否则传输层冻结）
        key("stale-key", 4),    // 登记的仍是旧键 → 保留
        key("fresh", 5),        // 全新 → 保留
    ];
    // 登记表：done / evicted 登记的就是当前键；stale-key 登记的是旧键 40。
    let registered: HashSet<String> = ["done", "evicted", "stale-key"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    // 缓存中存在：done / unregistered / stale-key 的旧条目。
    let cached: HashSet<u64> = [1, 3, 40].into_iter().collect();

    let completed = super::completed_clip_ids(
        clips.iter().map(|k| (k.clip_id.as_str(), k)),
        &registered,
        |k| cached.contains(&k.param_hash),
    );

    assert_eq!(completed.len(), 1, "只有完全就绪的 clip 才该被剔除");
    assert!(completed.contains("done"));
    for kept in ["evicted", "unregistered", "stale-key", "fresh"] {
        assert!(!completed.contains(kept), "{kept} 被误剔，会导致漏渲染");
    }
}

/// 汇总上报名额的契约：**每次工程加载至多一次**，且空工程不占用名额。
///
/// 这条不变量直接对应一个用户可见的缺陷：加载完成后任何一轮"零成本 pass"
/// （典型来源是 `invalidate_clip_for_pitch_edit` 刻意保留缓存条目、只解除
/// pending 绑定）都会再次满足收敛条件，于是用户每暂停/播放一次就再看到一遍
/// "本次打开复用"。
#[test]
fn load_summary_slot_is_claimed_once_and_not_by_empty_projects() {
    use super::{claim_load_summary_slot, reset_load_summary_slot};

    reset_load_summary_slot();
    // 空工程：不占用名额，且连续调用都不放行。
    assert!(!claim_load_summary_slot(0));
    assert!(!claim_load_summary_slot(0));
    // 有内容：第一次放行，之后拦下 —— 这正是"用户看到两遍"的修复点。
    assert!(claim_load_summary_slot(43), "加载完成后的首次上报必须放行");
    assert!(!claim_load_summary_slot(43), "同一次加载不得重复上报");
    assert!(!claim_load_summary_slot(43));
    // 工程切换归还名额 → 新工程能再报一次。
    reset_load_summary_slot();
    assert!(claim_load_summary_slot(43), "新工程必须能重新上报");

    reset_load_summary_slot();
}

/// "已无需再处理"必须同时满足"键已登记"与"条目在缓存中"。
///
/// 两个"半成品"状态都必须判定为**需要重渲**，它们各自对应一类真实的静默故障：
/// - 只登记无条目 → 条目被字节预算 LRU 逐出，快照会解析到空 PCM；
/// - 只缓存无登记 → 快照按 `pending_rendered_keys` 解析，会当成未渲染，
///   等待中的传输层永久冻结。
///
/// 这条判据是"后台渲染不做无用功"闸门的核心：判宽了会漏渲染（上面两种故障），
/// 判严了就会退回"每轮空转遍历全部 clip"的刷屏老路。
#[test]
fn clip_work_is_complete_requires_both_registration_and_cache_entry() {
    let key = 0xABCD_u64;
    let other = 0x1234_u64;

    // 两个条件都满足 → 完成。
    assert!(clip_work_is_complete(Some(key), key, true));

    // 只登记、条目已被逐出 → 必须重渲。
    assert!(!clip_work_is_complete(Some(key), key, false));
    // 只缓存、未登记 → 必须重渲（否则传输层永久等待）。
    assert!(!clip_work_is_complete(None, key, true));
    // 参数变过（键失配）→ 必须重渲。
    assert!(!clip_work_is_complete(Some(other), key, true));
    assert!(!clip_work_is_complete(Some(other), key, false));
    // 什么都没有 → 必须渲染。
    assert!(!clip_work_is_complete(None, key, false));
}

/// 去抖窗口：请求刚发出时要等满一个窗口；期间被新请求刷新则重新计时；
/// 静默满窗口后立即可启动。
#[test]
fn render_request_debounce_waits_for_a_quiet_window() {
    let t0 = 10_000;
    // 刚请求：需要等满整个窗口。
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0),
        BG_RENDER_DEBOUNCE_MS
    );
    // 窗口过半。
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0 + BG_RENDER_DEBOUNCE_MS / 2),
        BG_RENDER_DEBOUNCE_MS - BG_RENDER_DEBOUNCE_MS / 2
    );
    // 静默满窗口 → 可以启动。
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0 + BG_RENDER_DEBOUNCE_MS),
        0
    );
    // 超出窗口仍为 0（不得下溢成天文数字）。
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0 + BG_RENDER_DEBOUNCE_MS * 100),
        0
    );
    // 窗口内到达的新请求刷新时间戳 → 重新计满一个窗口（这就是"合流"）。
    let refreshed = t0 + BG_RENDER_DEBOUNCE_MS - 1;
    assert_eq!(
        render_request_debounce_remaining_ms(refreshed, refreshed),
        BG_RENDER_DEBOUNCE_MS
    );
    // 时钟回退（不应出现，但必须不 panic 且不无限等待）。
    assert_eq!(
        render_request_debounce_remaining_ms(t0, t0 - 5_000),
        BG_RENDER_DEBOUNCE_MS
    );
}

/// 渲染优先级：覆盖播放关注点的 clip 最优先，其后是位于关注点之后的
/// clip（按时间线顺序），最后是关注点之前的 clip。前后台渲染共用此逻辑。
#[test]
fn render_priority_favours_clips_at_and_after_the_play_position() {
    // 播放关注点在 30s。
    let anchor = 30.0;

    // 覆盖关注点（20s~40s）。
    let covering = render_priority_key(20.0, 20.0, anchor);
    // 位于关注点之后（35s~45s）。
    let after = render_priority_key(35.0, 10.0, anchor);
    // 位于关注点之前（0s~10s）。
    let before = render_priority_key(0.0, 10.0, anchor);

    assert_eq!(
        covering.0, 0,
        "a clip covering the play position is top priority"
    );
    assert_eq!(after.0, 0, "clips after the play position are relevant");
    assert_eq!(before.0, 1, "clips before the play position are deferred");

    assert!(
        covering < after,
        "the clip being listened to precedes later clips"
    );
    assert!(
        after < before,
        "relevant clips precede already-passed clips"
    );

    // 关注点之后的两个 clip：时间线靠前者优先。
    let near = render_priority_key(31.0, 5.0, anchor);
    let far = render_priority_key(60.0, 5.0, anchor);
    assert!(near < far, "among upcoming clips the nearest one wins");

    // 边界：clip 恰好在关注点处结束（10s~30s）→ 已听过，延后。
    assert_eq!(
        render_priority_key(10.0, 20.0, anchor).0,
        1,
        "a clip ending exactly at the play position is not relevant"
    );
}

#[test]
fn bg_render_follow_up_requires_progress() {
    // 有跳过 + 有进展 → 补一轮。
    assert!(should_follow_up_render(1, 1));
    // 有跳过但本轮没有任何新渲染（全部命中缓存或全部失败）→ 不补轮。
    // 这是防止“永远无法就绪的 clip”造成 100% CPU 无限后台渲染循环的关键。
    assert!(!should_follow_up_render(1, 0));
    // 没有跳过 → 不补轮。
    assert!(!should_follow_up_render(0, 3));
}

#[test]
fn restart_request_not_stale_within_quiet_window() {
    // 请求刚发生（差值 < 窗口）→ 未冷却，不晋升取消。
    assert!(!bg_render_restart_request_is_stale(1_000, 1_000));
    assert!(!bg_render_restart_request_is_stale(
        1_000,
        1_000 + BG_RENDER_RESTART_QUIET_WINDOW_MS - 1
    ));
}

#[test]
fn restart_request_stale_after_quiet_window() {
    // 挂起达到 / 超过窗口 → 已冷却，渲染循环应晋升为取消。
    assert!(bg_render_restart_request_is_stale(
        1_000,
        1_000 + BG_RENDER_RESTART_QUIET_WINDOW_MS
    ));
    assert!(bg_render_restart_request_is_stale(
        1_000,
        1_000 + BG_RENDER_RESTART_QUIET_WINDOW_MS * 10
    ));
}

#[test]
fn restart_request_without_timestamp_defaults_to_stale() {
    // 时间戳为 0（无记录）时按"请求发生在进程启动时刻"计算：
    // 进程运行超过窗口 → 视为已冷却，兜底保持旧的立即取消语义。
    assert!(bg_render_restart_request_is_stale(
        0,
        BG_RENDER_RESTART_QUIET_WINDOW_MS
    ));
    // 进程刚启动、仍在首个窗口内 → 未冷却（窗口语义一致）。
    assert!(!bg_render_restart_request_is_stale(0, 50));
}

#[test]
fn restart_request_clock_regression_never_stale() {
    // 时钟回退（now < last）→ 饱和减法得 0 → 未冷却，不会误触发取消。
    assert!(!bg_render_restart_request_is_stale(5_000, 4_999));
}
