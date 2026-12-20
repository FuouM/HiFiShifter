use super::*;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::{FactoryBuilder, PluginBuilder};
use ara2_bridge::sys::*;

/// **存档合入的退避必须能被"输入变了"打断。**
///
/// 【为什么这是重开工程的回归】退避的理由是"宿主图还没长成"，而那是一条**状态**：
/// 图一落库，上一次失败的理由就消失了。只看时钟的现场形状是"图已经好了，却还在
/// 等下一个窗口" —— 实测重开一份 52 item 的工程，载荷在 07:53:18 被判成"图还没
/// 长成"，而图在 07:53:18.567 就落库了，合入却拖到 07:53:49。那 31 s 里用户看到的
/// 是一条**没有任何编辑**的时间线。
#[test]
fn a_changed_merge_input_breaks_the_archive_retry_backoff() {
    let now = std::time::Instant::now();
    let next = Some(now + std::time::Duration::from_secs(1));
    // 第一次：没有窗口，该试。
    assert!(archive_merge_due(now, None, None, 7));
    // 窗口内、输入没动：等（这就是退避本身）。
    assert!(!archive_merge_due(now, next, Some(7), 7));
    // 窗口内、输入动了：立刻试 —— 这正是那 31 s 的修复。
    assert!(archive_merge_due(now, next, Some(7), 8));
    // 窗口过了：不管输入动没动都该试。
    let later = now + std::time::Duration::from_secs(2);
    assert!(archive_merge_due(later, next, Some(7), 7));
}

/// **每一个 `ready = false` 的写点都必须留下"宿主刚改过内容"的时刻。**
///
/// 【为什么这是重开工程的回归】宿主授权 PCM 走的是
/// `refresh_source_pcm` → `revoke_renderers()` → `revoke_snapshots()`。
/// 那条路径此前**不写** `last_content_change`，于是 `ensure_loaded` 把它当成
/// "宿主声称输入不可用、而我们没有观察到任何变化" —— 直接返回
/// `Conflict: host changed; local curves preserved, host is not ready`，
/// 时间线再也刷不出来（用户看到的就是"所有 Clip 只显示等待宿主音频"）。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(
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

/// 一个只有一条**循环源** clip 的时间线（媒体 10 s、item 10 s、倍率 1.0）。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(timeline);
    document
}

/// 跑一次**完整**的几何事务（与 `reconcile_parameter_geometry` 同一条链路）。
fn reconcile_geometry_once(
    document: &DocumentSession,
) -> hifishifter_kernel::editor::param_geometry::TransformReport {
    let host = document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clone()
        .expect("the fixture installs a timeline");
    let frame = document.geometry_frame(&host, true);
    let mut edits = document
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits);
    document
        .reconcile_parameter_geometry_locked(&frame, &mut edits)
        .expect("a well-formed frame must reconcile")
}

/// **装配的两份输入里，任何一份变了都必须在安全点上重装。**
///
/// 【为什么这条是用户报障的可执行形式】REAPER 复制/粘贴一个 item 时，宿主清单先看到
/// 新 item，而模型收口那一轮的清单刷新可能因为"宿主工程正在变化"被放弃。此前装配
/// 只在模型收口跑，于是新 item 永远进不了装配：它只能以无源占位出现 —— 没有波形、
/// 没有原始音高线、一直显示"正在等待宿主完成音频分配"，直到下一次重新加载。
///
/// 这里钉住三件事：
/// 1. 没有输入变化时，安全点什么都不做（不允许每 20 ms 白跑一次装配）；
/// 2. 标记置位后，安全点必须产出 region → clip 的身份边；
/// 3. clip 集合真的变了就必须推进 model 版本 —— 否则编辑器与渲染都不会重读，
///    装配发生了却等于没发生。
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
    // ① 没有任何输入变化 ⇒ 一个安全点都不该动它。
    document.flush_pending_assembly();
    assert!(
        document.clip_ids.lock_or_recover().is_empty(),
        "no input changed, so nothing may be assembled"
    );
    let revision = document.revision.load(Ordering::Acquire);
    // ② 输入变了（清单发布 / region 表发布）⇒ 下一个安全点必须把装配跑掉。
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
    // ③ clip 集合变了 ⇒ model 版本前进（读者据此重读）。
    assert_eq!(
        document.revision.load(Ordering::Acquire),
        revision + 1,
        "a changed clip set must advance the model revision"
    );
    // ④ 标记已被消费：再冲一次不会重复推进版本。
    document.flush_pending_assembly();
    assert_eq!(
        document.revision.load(Ordering::Acquire),
        revision + 1,
        "the flag is consumed by one flush"
    );
}

/// **回归：正常的"这一轮还没认领"不许记成 WARN。**
///
/// 【现场】20:04:15.431 一轮里 `attached=3 unbound=1`，15.647（213 ms 后）
/// `attached=4 unbound=0`。这是 ARA 分轮认领的正常中间态，却以 WARN 出现，
/// 而且不带"已经持续了多久"这个量 —— 与"把还没轮到写成出错了"是同一个病根。
/// 现在只有连续 [`UNBOUND_WARN_STREAK`] 轮仍未认领才 WARN。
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
    // 前两轮是中间态（DEBUG 档），第三轮才够 WARN。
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
    // 认领上了 ⇒ 账必须清掉；否则"失败 → 成功 → 又失败"会继承旧轮次直接报 WARN。
    assert!(document
        .track_unbound_streaks(&Assembly::default(), &rows, false)
        .is_empty());
    assert!(document.unbound_streaks.lock_or_recover().is_empty());
    assert_eq!(
        document.track_unbound_streaks(&assembly, &rows, false)[0].1,
        1,
        "清账之后重新从第一轮数起"
    );
    // 推迟的那一轮没有真的判定过：不计数，也不清账。
    assert!(document
        .track_unbound_streaks(&assembly, &rows, true)
        .is_empty());
    assert_eq!(document.unbound_streaks.lock_or_recover()[&7].0, 1);
}

/// **`unbound` 什么时候该推迟发布、什么时候就是结论。**
///
/// 【为什么这条判据值得单测】它决定"一条本来有源的 clip 会不会被写成永久无源"。
/// 判错的方向有两个，代价完全不同：
///   * 该推迟而不推迟 ⇒ 一次 100 ms 的竞态被写成终局（用户看到"一直在等宿主音频"，
///     重开工程才好）；
///   * 不该推迟而推迟 ⇒ 界面晚一帧（20 ms），且预算封住上界。
///
/// 所以只有"输入确实动过"这一种情形才推迟，其余一律发布。
#[test]
fn assembly_defers_only_while_the_two_inputs_are_moving() {
    let now = std::time::Instant::now();
    let previous = Some((3_u64, 4_u64));
    // 输入动过 + 有 unbound ⇒ 推迟（这是"item 挪了、region 表还没跟上"的形状）。
    assert!(should_defer_assembly(1, previous, (4, 4), None, now));
    assert!(should_defer_assembly(1, previous, (3, 5), None, now));
    // 没有 unbound ⇒ 这一轮就是答案。
    assert!(!should_defer_assembly(0, previous, (4, 5), None, now));
    // 输入与上一次尝试逐位相同 ⇒ 再试一百次也是同一个结论。
    assert!(!should_defer_assembly(1, previous, (3, 4), None, now));
    // 还没有过上一次尝试 ⇒ 无从判断，先把这一轮发布出去（冷启动不能永远空白）。
    assert!(!should_defer_assembly(1, None, (0, 0), None, now));
}

/// 拖动 item 期间清单每一代都在变：预算必须封住上界，不能饿死界面。
#[test]
fn assembly_publishes_after_the_retry_budget() {
    let now = std::time::Instant::now();
    let started = now - ASSEMBLY_RETRY_BUDGET - std::time::Duration::from_millis(1);
    // 预算内：继续推迟。
    assert!(should_defer_assembly(
        2,
        Some((1, 1)),
        (2, 2),
        Some(now - std::time::Duration::from_millis(10)),
        now
    ));
    // 预算耗尽：照常发布（`unbound` 会连同两个代次进 WARN）。
    assert!(!should_defer_assembly(
        2,
        Some((1, 1)),
        (2, 2),
        Some(started),
        now
    ));
}

/// 文档级的旁通结论是**派生**的：没有实例 ⇒ 未知；实例的读数怎么合成由
/// `fx_state::combine` 负责（它的用例钉住"只有全部确定被旁通才算旁通"）。
///
/// 【为什么这里不再存一格】`DocumentSession` 是**每个 ARA 文档（工程）一份**，
/// 而旁通是**每个 FX** 的事实。存一格等于让不同轨道的结论互相覆盖 —— 那会让读数
/// 每轮在 `active` / `bypassed` 之间跳，每次跳都让渲染输入失效 ⇒ 每 100 ms 重算
/// 一整次神经合成（"无限渲染"），而且一条轨被旁通会把另一条轨一起静音。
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

/// **一条轨被旁通，不许把另一条轨一起静音。**
///
/// 【为什么这是本轮最重要的一条回归】`DocumentSession` 每**文档**一份，而旁通是每
/// **FX** 的事实。把结论存进文档那一格，等于让两条轨道的读数互相覆盖：
///   * 谁最后采样谁说了算 ⇒ 轨 2 会在轨 1 被旁通时一起静音（用户听到"整轨没声音"）；
///   * 两个结论每 100 ms 互相覆盖一次 ⇒ 每次覆盖都让渲染输入失效 ⇒ 每个实例每
///     tick 重算一整次神经合成（用户看到"无限渲染"）。
///
/// 所以结论必须**派生**：只有全部播放实例都确定被旁通，才算这份工程不会出声。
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
    // 全部旁通才是"这份工程不会出声"。
    other.set_host_bypass_for_tests(FxBypass::Bypassed);
    assert_eq!(document.host_bypass(), FxBypass::Bypassed);
    // 【没有读数 = 弃权，不是否决】REAPER 的播放实例是宿主按 item 现建的：它既没有
    // 视图定时器也没有模型收口，用户按下旁通的那一刻它很可能一次都没被采样过。
    // 把它当否决票，门就永远关着 —— 用户报的"旁通了还在渲染"。
    other.set_host_bypass_for_tests(FxBypass::Unknown);
    assert_eq!(
        document.host_bypass(),
        FxBypass::Bypassed,
        "从没读到过读数的实例不得否决别人已经确定的旁通结论"
    );
}

/// **播放实例从没报过读数时，编辑实例的那一票必须算数（REAPER 的真实形态）。**
///
/// 【现场证据】2026-11-19 13:14 的 REAPER 会话里，用户按下旁通之后日志只有一行
/// `writer 1 host bypass: active -> bypassed` —— 那是**编辑**实例（视图定时器每
/// 100 ms 采一次）。播放实例（同一文档、同一 FX，由宿主按需现建）从头到尾**一行
/// 都没有**：它没有视图定时器，而模型收口只在宿主改模型时发生。
///
/// 【为什么会变成"旁通了还在渲染"】上一版的门只让 `renders_playback()` 的实例投票，
/// 而唯一的播放实例读数永远是初始的 `Unknown` ⇒ 文档结论永远是 `Unknown` ⇒ 门
/// 永远开着。这条用例把那个形态原样钉住。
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
    // 让"编辑实例是 editor-only、播放实例才是渲染者"这件事成立（与宿主一致）。
    document.report_playback_ownership();
    assert!(!editor.renders_playback(), "编辑实例不应被当作渲染者");
    assert!(playback.renders_playback(), "播放实例才是渲染者");
    // 编辑实例读到了旁通；播放实例一次都没被采样过（缓存仍是初始的 `Unknown`）。
    editor.set_host_bypass_for_tests(FxBypass::Bypassed);
    assert_eq!(playback.host_bypass(), FxBypass::Unknown);
    assert_eq!(
        document.host_bypass(),
        FxBypass::Bypassed,
        "唯一能说话的那一票必须算数，否则门永远关不上"
    );
    // 播放实例真的读到 `active` 时，仍然必须照常渲染。
    playback.set_host_bypass_for_tests(FxBypass::Active);
    assert_eq!(document.host_bypass(), FxBypass::Active);
}

/// **过期读数不得再投票。**
///
/// 【为什么这条与上一条不矛盾】"没有读数"与"读数过期"都必须回到"照常渲染"：
/// 过期读数若继续阻止渲染，用户解除旁通之后就没有声音；若要它继续**允许**渲染，
/// 就是"旁通了还在渲染"。所以它一律弃权 —— 而弃权在门上的表现就是 `Unknown`。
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
    // 做旧到远超有效期：这一票作废，门回到"照常渲染"。
    owner.age_host_bypass_for_tests(std::time::Duration::from_secs(60));
    assert_eq!(
        document.host_bypass(),
        FxBypass::Unknown,
        "过期读数必须弃权（`Unknown` = 照常渲染），而不是继续挡住渲染"
    );
    // 重新采到 ⇒ 立刻恢复投票权。
    owner.set_host_bypass_for_tests(FxBypass::Bypassed);
    assert_eq!(document.host_bypass(), FxBypass::Bypassed);
}

/// **分割一个循环源 item，参数线一根都不许动（插件侧粘合层）。**
///
/// 【为什么内核已有分类用例，这里还要一条】分类器只回答"这一帧算什么"；用户
/// 看到的是"事务跑完之后权威里还剩什么"。这条把 `geometry_frame` →
/// `reconcile_parameter_geometry_locked` → `apply_geometry_transaction` 串起来，
/// 钉住"分割前后参数权威逐字节相等"——用户报的正是这条链断在最后一步：
/// 分割被当成拉伸，整条曲线被压进半段。
///
/// 【为什么 fixture 必须是循环源】REAPER 新建 item 默认 `B_LOOPSRC=1`，源窗口是
/// `[锚点, 媒体末)` 而不是 `[锚点, 锚点+长度×倍率)`。少了这个前提，用例就绕开
/// 了真正的缺陷（非循环源的分割本来就分类正确）。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .authority
        .content_hash();
    assert!(
        reconcile_geometry_once(&document).is_empty(),
        "首次事务只记账（日志为空 ⇒ 没有 delta）"
    );
    // 宿主在 5 s 处分割：item 变短，循环源的源窗口不变（仍是 [0, 10)）。
    document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .as_mut()
        .unwrap()
        .clips[0]
        .length_sec = 5.0;
    let report = reconcile_geometry_once(&document);
    assert!(report.is_empty(), "分割不是拉伸：{report:?}");
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits)
            .authority
            .content_hash(),
        before,
        "锁定参数线开启时，分割前后参数权威必须逐字节相等"
    );
}

/// **锁定关闭 ⇒ 宿主怎么改，参数线都一个字节不动。**
///
/// 【为什么三种编辑一起打】用户的原话是"对 Clip 的编辑操作前后，参数线需要保持
/// 完全不变"。移动、拉伸、分割在分类器里走的是三条不同的分支，逐条测只能证明
/// "某一条没动"；只有同一帧里同时出现三种变化，才证明**整条判定被短路**了 ——
/// 而这正是关锁该有的形状：不是"每个 delta 都不生效"，是"根本不算 delta"。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .authority
        .content_hash();
    assert!(reconcile_geometry_once(&document).is_empty());
    {
        let mut slot = document
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip = &mut slot.as_mut().unwrap().clips[0];
        clip.start_sec = 3.0; // 移动
        clip.length_sec = 5.0; // 分割 / 裁剪
        clip.playback_rate = 0.5; // 拉伸
    }
    let report = reconcile_geometry_once(&document);
    assert!(
        report.is_empty(),
        "锁关闭时任何几何变化都不搬参数：{report:?}"
    );
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits)
            .authority
            .content_hash(),
        before,
        "锁关闭时，宿主编辑前后参数权威必须逐字节相等"
    );
    // 恢复默认值，避免同进程的其他用例读到关锁状态。
    let _ = crate::settings_store::save_settings_patch(&serde_json::json!({
        "lockParamLines": true
    }));
}

/// **锁定开启 ⇒ 移动片段必须把该片段范围内的参数线整段搬走。**
///
/// 【为什么这条与内核的 `move_only_changes_placement` 不重复】内核那条证明的是
/// "给定 delta，事务会搬"；这条证明的是"宿主真的动了一个 item 之后，插件算出了
/// 那条 delta 并落到权威上"。中间隔着 `geometry_frame` 与日志配对 —— 用户报的
/// "锁开了线却没动"就死在这一段。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .authority
        .frame_period_ms;
    let frames_per_second = (1000.0 / period_ms).round() as u32;
    assert!(reconcile_geometry_once(&document).is_empty());
    document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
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

/// **【第三轮 P1】clip 之外的参数线必须能被擦掉。**
///
/// 【为什么这是用户报的"右键拖拽回弹"】旧实现把重置区间夹到
/// `target_param_frames`（= 最后一个 clip 的终点）。整条轨没有 clip 时它就是 0，
/// 于是"在空白处画的线"永远 `count == 0` —— 返回 `ok:true` 却什么都没改，
/// 前端下一次取数就把线取回来。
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

/// **【第三轮 P2】越界到"工程尾之后"的区间同样是合法擦除域。**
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
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .authority
        .is_pristine());
}

/// **【第三轮 P4】重复擦除必须报 `changed == false`，且不推进 revision。**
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

/// **T7/T8：源暂时不可读不得删掉已发布的编辑侧 PCM。**
///
/// 【为什么这是"后台切回前台之后 Clip 一直等音频"的回归】旧实现无论什么原因都先
/// 把 PCM 删掉、再"若可读则重读"。宿主收回一次样本访问（后台、undo 历史、宿主
/// 自己整理缓存）就等于永久丢掉音频，而恢复只依赖"宿主记得再发一次 enable" ——
/// 那条回调丢了就再也不会来。
///
/// 钉住三件事：① 收回时**渲染权威表**撤掉（不能继续播旧采样）、**编辑侧副本**保留
/// （波形不消失）；② 状态记为 `Revoked`（界面据此说"暂时收回"而不是"还在分配"）；
/// ③ 重新授权后状态回到 `Published`。
/// **B0：诊断行必须指名断在哪一环，且同样的读数只打一次。**
///
/// 【为什么钉这两件事】19 轮排查没有拿到过真机日志，一半原因是读数不成形、
/// 另一半是日志被同一条重复行刷满。这一行是"下一份报告可读"的全部基础。
#[test]
fn the_diag_line_names_the_ring_that_broke_and_prints_once() {
    let document = Arc::new(DocumentSession::new(41));
    // 宿主交付了 item，但授权表是空的 —— 重开工程最典型的断点形状。
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(crate::sync::LockRank::RegionItems),
    )
    .insert(7, "item-a".to_owned());
    let line = document.diag_line();
    assert!(line.starts_with("[hfs] diag v1"), "{line}");
    assert!(line.contains("items=1"), "{line}");
    assert!(line.contains("authorized=0"), "{line}");
    assert!(line.contains("pcm=0"), "{line}");
    assert!(line.contains("clips_src=0"), "{line}");
    // 授权表补上之后，读数必须跟着变（否则它回答不了"是不是授权没写"）。
    document
        .authorized_takes
        .lock_or_recover()
        .insert(7, "take-a".to_owned());
    assert!(document.diag_line().contains("authorized=1"));
    // 同样的读数不重复打印。
    document.log_diag_if_changed();
    let first = document
        .last_diag
        .lock_or_recover()
        .as_ref()
        .map(|(line, _)| line.clone());
    assert!(first.is_some());
    document.log_diag_if_changed();
    // 同一行在 10 s 内不重复打印（时刻也不变）。
    assert_eq!(
        document
            .last_diag
            .lock_or_recover()
            .as_ref()
            .map(|(line, _)| line.clone()),
        first
    );
}

/// **I3-1：解不开的存档也必须原样交回宿主。**
///
/// 【为什么这是"参数全丢"的最后一环】解码失败时 `restore_archive_with_remap` 只
/// 记一行日志就 `Ok(())` —— 宿主以为恢复成功。此后宿主任何一次保存都会问
/// `store_document`，而旧实现用空 `edits` 重编码并**覆盖** `archive_cache`：
/// 磁盘上从此只剩默认值，没有任何一步报错。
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

/// **I3-2：载荷还没合入时，存档必须交回它，而不是用内存态覆盖。**
///
/// 【为什么连续保存三次】第一次覆盖之后用户数据就不在磁盘上了；只测一次会漏掉
/// "第一次侥幸还留着、第二次被固化"的那种退化。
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
    // 宿主收回访问：渲染权威表撤掉，编辑侧副本保留。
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

/// **T23：宿主不再收口时，插件侧必须能把这件事变成一次可执行的请求。**
///
/// 【为什么这是"删掉插件再加就好"的回归】`ready` 回到真只依赖宿主发起的四个
/// 入口（`endEditing`、`notifyModelUpdates`、样本访问变更、存档恢复）。宿主一旦
/// `beginEditing` 之后再也不收口，四个入口**一个都不会来** —— 插件永久停在未就绪，
/// 而用户唯一能做的就是重装插件。
///
/// 这里钉住三件事：① 会话开始的时刻被记下；② 超过宽限期后请求被置位；
/// ③ 请求**取走即清**（否则每次回调都会重跑一次全量重映射）。
#[test]
fn an_overdue_edit_session_becomes_a_settle_request() {
    let document = Arc::new(DocumentSession::new(11));
    assert!(document.editing_elapsed().is_none(), "初始不在会话中");
    document.note_editing_started();
    assert!(document.editing_session.load(Ordering::Acquire));
    // 刚开始：还没到宽限期，不该请求。
    document.request_settle_if_overdue();
    assert!(!document.forced_edit_close.load(Ordering::Acquire));
    // 把起点推到宽限期之外（模拟"宿主再也不发 endEditing"）。
    document.backdate_settle();
    document.request_settle_if_overdue();
    assert!(
        document.forced_edit_close.load(Ordering::Acquire),
        "超过宽限期的会话必须变成一次可执行的收口请求"
    );
    // 取走即清：同一次请求只消费一次。
    assert!(document.forced_edit_close.swap(false, Ordering::AcqRel));
    assert!(!document.forced_edit_close.swap(false, Ordering::AcqRel));
    // 收口之后截止期归零，不再反复请求。
    document.note_editing_finished();
    document.request_settle_if_overdue();
    assert!(!document.forced_edit_close.load(Ordering::Acquire));
    document.close();
}

/// **T23：积压的模型变化同样有截止期。**
///
/// 【为什么要单独一条】它与"会话没关"是两件不同的事：宿主可能根本不开编辑会话，
/// 却在后台重建了图。那时唯一的 flush 入口是 `notifyModelUpdates`，宿主不调用就
/// 永远不 flush —— 界面停在旧时间线上，而 `ready` 可能是真的（更隐蔽）。
#[test]
fn an_overdue_model_change_becomes_a_flush_request() {
    let document = Arc::new(DocumentSession::new(12));
    assert!(document.model_dirty_elapsed().is_none());
    document.note_model_dirty();
    document.note_model_dirty(); // 重复置脏不得推迟截止期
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
    // 消费掉这一次请求，再看"干净之后不再请求"。
    assert!(document.forced_model_flush.swap(false, Ordering::AcqRel));
    document.note_model_clean();
    document.request_settle_if_overdue();
    assert!(
        !document.forced_model_flush.load(Ordering::Acquire),
        "已发布的模型不得再触发 flush 请求"
    );
    document.close();
}

/// **持着 `transaction` 刷新文档不得自锁。**
///
/// 【为什么必须有这条】用户报的"重新打开含本插件的 ARA 工程，宿主直接未响应"
/// 就是一次同线程自锁：`prepare_renderers` 持着 `transaction` 调了
/// `adopt_archive_restore` → `refresh_document`，后者又要取同一把不可重入的锁。
/// 这里把契约钉在 `refresh_document_locked` 上：它**不得**再取 `transaction`。
///
/// 【为什么用线程 + 超时而不是直接调用】自锁的失败形态是"永远不返回"，直接调用
/// 会把测试套件一起挂死；有超时才是一个可判定的断言。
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
                .lock_or_recover_named(DOCUMENT_TRANSACTION, crate::sync::LockRank::Transaction);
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

/// 真正的工厂必须在把控制器交给宿主前登记身份，空文档也必须可绑定。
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
    // SAFETY: factory、fixture、host 和属性在控制器整个生命周期内存活。
    let raw = unsafe {
        (factory
            .raw_copy()
            .createDocumentControllerWithDocument
            .unwrap())(&host, &properties)
    };
    assert!(!raw.is_null());
    // SAFETY: 工厂成功返回稳定 controller instance。
    let instance = unsafe { raw.read_unaligned() };
    assert!(DocumentSession::lookup(instance.documentControllerRef as usize).is_some());
    // SAFETY: 唯一终止回调；之后不再访问控制器。
    unsafe {
        ((*instance.documentControllerInterface)
            .destroyDocumentController
            .unwrap())(instance.documentControllerRef)
    };
    assert!(DocumentSession::lookup(instance.documentControllerRef as usize).is_none());
    factory.entry().uninitialize().unwrap();
}

/// **一批内容变化只收敛成一次失效**（第五轮 P3）。
///
/// 【回归对象】`create/update/destroy_playback_region` 原本各自同步调一次
/// `clear_renderers()`。一次粘贴 52 个 item 就是 52 次全局失效 + 52 次 `revision`
/// 推进，而任何在途的宿主枚举**必然**在中途作废并退避到 2 s —— 它作废的正是
/// "新 item 该绑到哪"那份清单。用户看到的是"宿主卡住好久"。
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
    // 空批次不得再失效：否则收口点每拍都会白白推进一次代次。
    document.flush_content_invalidation();
    assert_eq!(document.revision.load(Ordering::Acquire), before + 1);
    document.close();
}

/// **宿主原生撤销必须真的回退参数权威**（第五轮 P2）。
///
/// 【回归对象】`restore_state` 无条件把载荷标成 `from_archive`，而回放判据只认
/// "在编辑会话里"或"插件自己的撤销按钮按下了"。REAPER 的原生 Ctrl+Z 两者都不
/// 满足 ⇒ 载荷被降级成"只补缺" ⇒ 用户画过的 root 在线状态已经有了 ⇒ 整条跳过。
/// 用户按 Ctrl+Z，参数线纹丝不动。
///
/// 【为什么覆盖必须整份替换】"撤销掉这一根轨上的第一笔"的目标状态里那条 root
/// 根本不存在；逐根插入只能加不能减，于是曲线原样留着。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(timeline.clone());
    // 用户画了一笔。
    {
        let mut edits = document
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits);
        edits
            .authority
            .write_range("track", "pitch", 0, &[61.0; 8], &[true; 8], 0.0)
            .unwrap();
    }
    assert!(!document
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .authority
        .is_pristine());

    // 宿主回放"画之前"的状态（Ctrl+Z）。
    let mut payload = crate::state_channel::EditState::default();
    payload.from_archive = true;
    payload.arrived_in_host_replay = true;
    // 【作用域由调用方声明】组件状态是**按实例裁剪**的，所以"这份载荷负责哪几条
    // 轨"只能由调用方给（见 `merge_restore_locked` 的 `bindings`）。撤销回"什么
    // 都没画"的载荷里一条根都没有，作用域却必须仍然包含那条轨 —— 否则"删掉这
    // 条根的权威"永远表达不出来。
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
            .lock_or_recover_ranked(crate::sync::LockRank::Edits)
            .authority
            .is_pristine(),
        "宿主回放的载荷必须覆盖在线权威，否则撤销等于没发生"
    );
    document.close();
}

/// 反证：**不是**回放的载荷仍然只补缺（切屏 / 重载 take 带回来的是更旧的值）。
///
/// 【为什么这条必须与上一条成对存在】把"覆盖"放开得太多就是历史上那次参数回退：
/// 宿主交回一份旧载荷，在线状态被它盖掉。判据必须能同时说"是"和"不是"。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(timeline.clone());
    {
        let mut edits = document
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits);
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
            .lock_or_recover_ranked(crate::sync::LockRank::Edits)
            .authority
            .is_pristine(),
        "非回放的旧载荷不得抹掉在线权威"
    );
    document.close();
}

/// **静态轨道参数必须活着穿过每一次显示合成**（第五轮 P1）。
///
/// 【回归对象】`compose_param_view_with` 把 `compose_root_view` 的结果整份当成
/// 显示数组写回时间线，而 `RootBaseline::display()` 用 `..Default::default()`
/// 把 `extra_params` 留成空表 —— 于是"气声分离"这类开关每提交一次就被抹掉一次，
/// `gate_hifigan_effect_curves` 随即把气声 / 张力 / 怒音三条曲线一起剥离。
/// 这里走的是**真正会写回时间线**的那一步（`materialize_views_locked`），
/// 而不是只测纯函数。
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

    // 第二轮：输入已经是派生视图，同样不许退化。
    document.materialize_views_locked(&mut edits, &mut timeline);
    assert_eq!(
        timeline.params_by_root_track["track"]
            .extra_params
            .get("breath_enabled"),
        Some(&1.0)
    );
    document.close();
}
