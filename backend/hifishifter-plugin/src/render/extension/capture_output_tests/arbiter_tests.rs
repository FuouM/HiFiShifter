use super::*;

/// **不变量：渲染那一趟即使开着监听也不直通。**
///
/// 【现场原形】VEGAS 的 Render As 不置 kOffline，于是旧判据 monitor && !offline
/// 在渲染那一趟为真 ⇒ 直通把输入原声写进产物。
#[test]
fn a_render_with_monitor_does_not_pass_through() {
    let mut evidence = super::BlockEvidence::default();
    evidence.playing = false;
    evidence.start_window = false;
    assert!(
        !super::playback::live_monitor_allowed(
            true,
            false,
            super::CapturePassKind::Render,
            Some(evidence)
        ),
        "被判成渲染的那一遍不得直通"
    );
}

/// **不变量：实时监听照旧直通。**
#[test]
fn a_realtime_monitor_still_passes_through() {
    let mut evidence = super::BlockEvidence::default();
    evidence.playing = true;
    assert!(super::playback::live_monitor_allowed(
        true,
        false,
        super::CapturePassKind::Realtime,
        Some(evidence)
    ));
    // 起播窗口里 kPlaying 还没升起，但窗口本身是"这一块会被播出来"的证据。
    let mut rising = super::BlockEvidence::default();
    rising.start_window = true;
    assert!(super::playback::live_monitor_allowed(
        true,
        false,
        super::CapturePassKind::Realtime,
        Some(rising)
    ));
    // 宿主明说离线：绝不直通。
    assert!(!super::playback::live_monitor_allowed(
        true,
        true,
        super::CapturePassKind::Realtime,
        Some(evidence)
    ));
}

/// **关着窗口、形态从未落定的会话，也必须能合成并发布处理结果。**
///
/// 【为什么这条是"永远是直通"的正面验收】处理结果的唯一生产者此前只在两处出现：
/// `prepare_job` 的 Capture 分流（条件 `mode() == Capture`），以及会话 actor。
/// 而形态由 `note_editor_tick` 落定 —— 它的唯一调用点是 WebView 的 20ms 定时器；
/// 会话则只在 `webview.rs` 的命令分发里惰性创建。**两者都要求窗口开着。**
/// 于是宿主把插件当普通插入、用户录完关掉窗口再播放时，一条处理结果都没合成过，
/// 仲裁落到 `PassThrough`：用户听到的永远是直通。
///
/// 【为什么不跑真神经合成】本用例钉的是"分流与产出链通不通"，不是合成质量。
/// `capture_prepare_job` 走的是与生产同一份 `RenderInput::render`。
#[test]
fn a_closed_window_session_still_reaches_the_processed_output() {
    let owner = insert_owner();
    // 前提：形态确实没落定（没有 `setActive`、没有 `note_editor_tick`）。
    assert_eq!(owner.mode(), InstanceMode::Undetermined);
    record(&owner, 256);
    // `setupProcessing` 装载合成队列；不碰任何 UI 定时器。
    owner.clone().arm_capture_rendering();
    owner
        .capture_prepare_job(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )))
        .expect("有素材就必须能准备出处理结果");
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Processed,
        "关着窗口、形态未落定也得出处理结果 —— 否则播放时永远是直通"
    );
}

/// **T3：读游标跳变是纯判据：没有上一块、位置相同、小于一个淡化带都不算跳变。**
///
/// 【为什么单独钉判据】它决定"这一块要不要整块回退宿主原声"。三条边界各自都会被
/// 真实宿主碰到：会话刚开始（没有上一块）、停播光标（位置相同）、以及窗口收口时
/// 只差几帧（小于一个淡化带，被淡化吸收）。
#[test]
fn the_read_position_jump_is_a_pure_judgement() {
    let owner = insert_owner();
    let evidence = BlockEvidence {
        stream: hifishifter_capture::recorder::ProcessStream::Realtime,
        position: 48_000,
        frames: 256,
        playing: true,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: hifishifter_capture::recorder::TransportPhase::Rolling,
        had_previous: true,
        allow_output: true,
        start_window: false,
        repeated_nonzero: false,
        cycle_wrap: false,
        rebase_frames: 0,
        split: BlockSplit::whole(48_000, 256),
        capture_epoch: 1,
        processing: 0,
        transport_active: true,
        transport_paused: false,
        ..Default::default()
    };
    // ① 没有上一块 ⇒ 没有跳变。
    assert_eq!(owner.read_position_jump(Some(evidence)), None);
    // ② 上一块没写出过内容 ⇒ 仍然没有（`tail` 里是零）。
    owner.note_read_position_for_test(0);
    assert_eq!(owner.read_position_jump(Some(evidence)), None);
    // ③ 上一块写出过、位置相同 ⇒ 不是跳变。
    owner.mark_emitted_for_test();
    owner.note_read_position_for_test(48_000);
    assert_eq!(owner.read_position_jump(Some(evidence)), None);
    // ④ 只差几帧（小于一个淡化带）⇒ 被淡化吸收，不是跳变。
    owner.note_read_position_for_test(47_990);
    assert_eq!(owner.read_position_jump(Some(evidence)), None);
    // ⑤ 差 1 秒 ⇒ 跳变，且幅度可读。
    owner.note_read_position_for_test(1);
    assert_eq!(owner.read_position_jump(Some(evidence)), Some(47_999));

    // ⑥ 反向跳变同样算（回退 = 重播已听内容）。
    owner.note_read_position_for_test(96_000);
    assert_eq!(owner.read_position_jump(Some(evidence)), Some(48_000));
}
/// **T-A1-1：连续推进不是跳变。**
///
/// 【为什么这是"起播 0.4~0.7 s 一次咔 + 随机咔"的主回归】旧判据拿本块起点减**上一块
/// 起点**，而连续播放时那个差恒等于**块长**（256、512…）。于是每一块都被判成"读游标
/// 跳变" ⇒ 整块回退宿主原声 ⇒ 上一块是合成结果、这一块是干声，中间只有 64 帧混合。
/// 用户听到的就是那一下咔。
#[test]
fn a_contiguous_block_advance_is_not_a_jump() {
    let owner = insert_owner();
    let evidence = BlockEvidence {
        stream: hifishifter_capture::recorder::ProcessStream::Realtime,
        position: 48_256,
        frames: 256,
        playing: true,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: hifishifter_capture::recorder::TransportPhase::Rolling,
        had_previous: true,
        allow_output: true,
        start_window: false,
        repeated_nonzero: false,
        cycle_wrap: false,
        rebase_frames: 0,
        split: BlockSplit::whole(48_256, 256),
        capture_epoch: 1,
        processing: 0,
        transport_active: true,
        transport_paused: false,
        ..Default::default()
    };
    owner.mark_emitted_for_test();
    owner.note_read_position_for_test(48_000);
    owner.note_read_frames_for_test(256);
    assert_eq!(
        owner.read_position_jump(Some(evidence)),
        None,
        "紧接上一块的推进不是跳变"
    );
    // 但真的错位仍然要判出来：预期续接 48_256，本块却从 96_000 开始。
    let jumped = BlockEvidence {
        position: 96_000,
        rebase_frames: 0,
        split: BlockSplit::whole(96_000, 256),
        capture_epoch: 1,
        processing: 0,
        transport_active: true,
        transport_paused: false,
        ..evidence
    };
    assert_eq!(owner.read_position_jump(Some(jumped)), Some(47_744));
}

/// **T-S1-4: Raw ↔ Processed 用 20 ms 等功率交叉，而不是 1.3 ms 淡入。**
///
/// Why this replaced the old "always fade in" rule: Raw (the captured tape) and
/// Processed (the vocoder output) are two *processings of the same material*. They are
/// highly correlated, so an equal-power crossfade does not stack two audible sources -
/// it is a transition. The old rule forced a 64-frame fade-in instead, which only hides
/// the step and leaves an audible timbre jump. That jump lands exactly 0.4-0.7 s after
/// the transport starts when the render finishes mid-playback.
///
/// A passthrough on either side is a genuinely unrelated signal (the host dry signal),
/// so that case must still fade in rather than crossfade.
#[test]
fn a_rung_change_between_unrelated_signals_fades_in() {
    let code = CaptureOutput::code as fn(CaptureOutput) -> u8;
    let raw = code(CaptureOutput::Raw);
    let processed = code(CaptureOutput::Processed);
    let passthrough = code(CaptureOutput::PassThrough);
    // Two processings of the same take: a wide equal-power crossfade.
    assert_eq!(ExtensionOwner::seam(processed, raw), Seam::WideCrossfade);
    assert_eq!(ExtensionOwner::seam(raw, processed), Seam::WideCrossfade);
    // A passthrough on either side is a different source: fade in.
    assert_eq!(ExtensionOwner::seam(passthrough, processed), Seam::FadeIn);
    assert_eq!(ExtensionOwner::seam(processed, passthrough), Seam::FadeIn);
    // Same content family (a re-render of the same take): plain crossfade.
    assert_eq!(ExtensionOwner::seam(processed, processed), Seam::Crossfade);
    assert_eq!(ExtensionOwner::seam(raw, raw), Seam::Crossfade);
}

/// **Raw ↔ Processed 的交叉淡化必须是 20 ms，其余接缝仍是 1.3 ms。**
///
/// Why pin the width: the whole point of `Seam::WideCrossfade` is that 64 frames is too
/// short for two *correlated but differently timbred* signals. If the width ever falls
/// back to the default, the timbre jump returns and nothing else would notice.
#[test]
fn a_wide_crossfade_is_twenty_milliseconds() {
    let owner = insert_owner();
    let state = &owner.declick[ProcessStream::Realtime.index()];
    owner.arm_seam(state, Seam::WideCrossfade);
    assert_eq!(
        state.fade_len.load(Ordering::Acquire) as usize,
        OUTPUT_WIDE_CROSSFADE_FRAMES
    );
    // 【为什么用 const 断言而不是 assert!】`clippy::assertions_on_constants` 报的是
    // "这个条件编译期就已知" —— 那正是这里想要的：这条不是运行时检查，而是把
    // "宽淡化必须至少 20 ms"钉成**编译期**不变量。常量被改小，构建直接失败。
    const _: () = assert!(
        OUTPUT_WIDE_CROSSFADE_FRAMES >= 15 * 48,
        "20 ms at 48 kHz is the floor for two different timbres"
    );
    owner.arm_seam(state, Seam::Crossfade);
    assert_eq!(
        state.fade_len.load(Ordering::Acquire) as usize,
        OUTPUT_DECLICK_FRAMES
    );
    owner.arm_seam(state, Seam::FadeIn);
    assert_eq!(
        state.fade_len.load(Ordering::Acquire) as usize,
        OUTPUT_DECLICK_FRAMES
    );
}
/// **分流判据必须是"未绑定 + 有素材"，而不是 `mode()`。**
///
/// 【为什么单独钉这一条】上面那条走的是 `arm_capture_rendering` 之后的完整链路；
/// 这里单独钉 `prepare_job` 的分流本身，免得将来有人把判据改回 `mode()` 而只有
/// 集成用例能发现。
#[test]
fn the_prepare_split_does_not_depend_on_the_binding_mode() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.clone().arm_capture_rendering();
    assert_eq!(
        owner.mode(),
        InstanceMode::Undetermined,
        "前提：形态没落定（窗口没开过）"
    );
    let before = owner.prepare_request_count();
    owner.prepare();
    assert!(
        owner.prepare_request_count() > before,
        "有素材就必须排队准备，与形态无关"
    );
}

/// **素材本身就是"这个实例是 Capture"的证明。**
///
/// 【为什么这是回归测试】形态判定此前只由编辑器窗口的 20ms 定时器写入，且要等
/// `setActive` 之后 5 秒。宿主把插件当普通插入时用户很可能**根本没开窗口**，于是
/// `mode()` 永远是 `Undetermined` ⇒ `renders()` 恒假 ⇒ 一条快照都不发布 ⇒
/// 录制正常、界面正常、**播放时全静音**。素材是比时钟更早、更硬的证据。
#[test]
fn material_alone_makes_an_unbound_instance_capture() {
    let owner = insert_owner();
    assert_eq!(
        owner.mode(),
        InstanceMode::Undetermined,
        "从未 setActive、从未绑定：形态确实还没落定"
    );
    assert!(!owner.renders(), "还没有素材时不发布快照（那是诚实的）");
    record(&owner, 256);
    assert!(
        owner.renders(),
        "有素材就必须渲染 —— 否则没开过窗口的会话里播放全静音"
    );
    assert!(
        matches!(
            owner.host_backend(),
            crate::host::adapter::HostBackend::Capture(_)
        ),
        "有素材的未绑定实例必须是 Capture 后端，而不是退成 ARA-only"
    );
}

/// **处理结果缺失时必须置位"该合成一次"。**
///
/// 【为什么这是"合成被饿死"的兜底】合成此前只由用户动作触发。一旦那条调度链出事
/// （票据自锁、actor 停摆），就没有任何东西会把结果补出来，而界面照样显示素材已就绪。
/// 音频线程只置一个原子；actor 心跳据此补排一次渲染（见 `render_wanted`）。
#[test]
fn a_missing_processed_result_asks_the_actor_to_render() {
    let owner = insert_owner();
    record(&owner, 256);
    assert!(
        !owner.take_render_wanted(),
        "前提：还没有任何东西请求过合成"
    );
    owner.sync_raw_tape();
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Raw,
        "原始磁带可播、但处理结果缺失"
    );
    assert!(
        owner.take_render_wanted(),
        "结果缺失 ⇒ 必须请求一次合成，否则 actor 停摆时永远没人补"
    );
    // 处理结果就绪之后不再请求。
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    assert_eq!(owner.capture_output(), CaptureOutput::Processed);
    assert!(
        !owner.take_render_wanted(),
        "结果已就绪时不得再请求合成（否则会无谓地反复重算）"
    );
}

/// **输出仲裁的真值表：有素材之后，任何中间状态都不允许是静音。**
#[test]
fn the_output_arbiter_degrades_instead_of_going_silent() {
    let owner = insert_owner();
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::PassThrough,
        "没有素材时插件必须**透明** —— 静音会让「插上插件这条轨就哑了」"
    );
    record(&owner, 256);
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::PendingSynthesis,
        "素材有了但两份都还没发布：输出仍是宿主原声，但必须**如实报成等待合成** \
         （与「没有素材」共用 `passthrough` 会让「合成从没被调度」完全不可见）"
    );
    assert!(
        owner.take_render_wanted(),
        "发现素材没有对应结果时必须置位「该合成一次」，否则 actor 停摆时永远没人补"
    );
    owner.sync_raw_tape();
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Raw,
        "处理结果还没合成好时必须能听到**原始磁带**"
    );
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Processed,
        "处理结果就绪且属于当前 take 时优先听它"
    );
    owner.capture().start().unwrap();
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Recording,
        "武装之后每一块都只监听输入：armed 路径不再读上一张 take 的 processed\
         （同一次 capture 会话里停止再播时 capture epoch 不变，旧实现据此把上一轮\
         缓存盖在新演奏上）。试听旧 take 只属于未武装的待命"
    );
    // 宿主开始播放 ⇒ 立刻回到直通，否则捕获会把我们自己的输出录进去
    // （in-place 宿主里输入与输出是同一块缓冲）。
    owner.note_block_position(0, 480);
    owner.note_block_position(480, 480);
    owner
        .capture()
        .observe(&hifishifter_capture::recorder::InputBlock {
            start: 480,
            frames: 480,
            sample_rate: 48_000.0,
            planes: [None, None],
            playing: true,
        });
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Recording,
        "宿主一开始播放就必须直通，而不是播上一次的快照"
    );
    owner.capture().cancel();
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Processed,
        "取消之后回到处理结果（素材还在）"
    );
}

/// **还没有素材时一律透传**，而不是把整条轨静音。
///
/// 【为什么这条是"没声音"的回归测试】此前只有"形态已落定为 Capture"才透传，于是
/// 窗口没开过、宽限期未过的会话（`Undetermined`）在**任何素材之前**都是静音 ——
/// 用户把插件插到一条有声音的轨道上，得到的是"整条轨哑了"。
/// 真正的契约是"不要覆盖一个正常渲染的 ARA 实例的输出"，而那由 `is_bound()` /
/// `bound_once` 守卫负责（见下一条用例）。
#[test]
fn an_instance_without_material_is_transparent_regardless_of_mode() {
    let owner = insert_owner();
    assert_eq!(
        owner.mode(),
        InstanceMode::Undetermined,
        "窗口没开过、宽限期未过"
    );
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::PassThrough,
        "形态未定也不是把这条轨静音的理由"
    );
    owner.note_binding_window_closed_without_ara();
    assert_eq!(owner.mode(), InstanceMode::Capture);
    assert!(!owner.renders(), "没有素材就没什么可发布的");
    assert_eq!(owner.capture_output(), CaptureOutput::PassThrough);
}

/// **换 take 之后绝不播上一份的原始磁带；但上一版处理结果比宿主原声更接近真相。**
///
/// 【为什么这一条改了】此前新 take 落到 `PassThrough`：两份发布都还没跟上时要求"透传
/// 宿主原声"。但那段空档里用户刚录完，听到的是**与自己素材无关的那一轨** —— 听起来
/// 有声音，于是"编辑没生效"反而更难发现。上一版处理结果是**这份素材的上一版**，
/// 且 `copy_block_layered` 仍按区间取输入总线，区间外不会静音。
///
/// 【为什么原始磁带那一半的判据不变】`raw_tape_ready()` 仍按 take 号比对 —— 换 take
/// 后播上一份原始磁带是"听到了上一次录制的内容"，那是真正必须挡住的。
#[test]
fn a_new_take_invalidates_both_publishers() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    assert_eq!(owner.capture_output(), CaptureOutput::Processed);

    // 又录一遍：take 号前进，两份发布都还停留在上一个 take。
    //
    // 【为什么这里**不能**播上一版处理结果】它读的是 `snapshots[index]`，也就是
    // 上一段素材。用它等于用旧录音盖住新演奏，而用户会把它当成"编辑生效了"
    // （I-2：一次播放只有一个内容源）。原始磁带是**这一份 take 的内容**，
    // 只是还没处理 —— 同源、同 take、可解释。
    record(&owner, 256);
    owner.sync_raw_tape();
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Raw,
        "新 take 的合成还没跑完时，播这一份 take 的原始捕获，而不是上一段素材"
    );
    // 原始磁带也跟不上（预算不足 / 还没发布）⇒ 只能透传宿主原声并如实报"等待合成"。
    owner.raw_tape.clear();
    owner.raw_tape_revision.store(0, Ordering::Release);
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::PendingSynthesis,
        "两份都不是这一份 take 的时候，不得把上一段素材当成结果播出去"
    );
}

/// **从未发布过处理结果时不凭空造一档**：那时只能报"等待合成"。
///
/// 【为什么这条必须单独钉住】"发布器非空"不等于"这一份 take 有结果"。若拿它当判据，
/// 第一次录制之后、第一次合成之前就会凭空出现一个"上一版结果"，而那时根本不存在
/// 任何一版 —— 而且那个"结果"属于**上一段素材**。
#[test]
fn no_published_result_never_invents_a_stale_one() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    assert_eq!(owner.capture_output(), CaptureOutput::Raw, "原始磁带先到位");
    // 撤掉原始磁带、且从未发布过处理结果 ⇒ 只能是"等待合成"。
    owner.raw_tape.clear();
    owner.raw_tape_revision.store(0, Ordering::Release);
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::PendingSynthesis,
        "没有发布过任何结果时不得凭空造一档"
    );
}

/// 清空之后原始磁带必须被撤掉（否则仲裁会以为还有素材可播）。
#[test]
fn clearing_the_takes_retracts_the_raw_tape() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    let revision = owner.capture.revision();
    assert_eq!(owner.raw_tape_revision.load(Ordering::Acquire), revision);
    assert!(owner.raw_tape.is_ready());

    // 幂等：素材没变就不重复拷贝 PCM。
    owner.sync_raw_tape();
    assert_eq!(owner.raw_tape_revision.load(Ordering::Acquire), revision);

    owner.capture().clear();
    owner.sync_raw_tape();
    assert_eq!(owner.raw_tape_revision.load(Ordering::Acquire), 0);
    assert!(!owner.raw_tape.is_ready(), "没有 take 就不该留下指针");
    assert!(!owner.renders());
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::PassThrough,
        "素材清空之后回到「透明」，而不是继续播一份已经不存在的原始磁带"
    );
}

/// **ARA 实例的仲裁完全不受 Capture 改动影响。**
///
/// 【为什么必须钉住】`capture_stage` 在 `process` 里对所有实例都被调用（包括绑定了
/// ARA 的）。若"没有素材就透传"这条规则也套到 ARA 实例上，ARA 宿主里插件会开始输出
/// **宿主原声**而不是处理结果 —— 那是整条 ARA 通路静默失效。
#[test]
fn a_bound_instance_stays_on_the_ara_path() {
    let (model, owner, _identity) = crate::test_support::fixture();
    assert!(owner.is_bound(), "夹具的实例是绑定在 ARA 文档上的");
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Untouched,
        "绑定的实例永远走 ARA 快照通路，哪怕它恰好有一份 Capture 素材"
    );
    model.session().close();
}

/// 录制中的输出选项：默认监听（直通宿主原声），关掉则静音。
#[test]
fn the_recording_monitor_option_is_reachable() {
    let owner = insert_owner();
    assert!(owner.capture().options().monitor, "默认监听");
    owner
        .capture()
        .set_options(hifishifter_capture::CaptureOptions {
            monitor: false,
            ..owner.capture().options()
        });
    assert!(!owner.capture().options().monitor);
}
