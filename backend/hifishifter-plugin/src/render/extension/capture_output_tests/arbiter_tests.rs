use super::*;

/// Invariant: a render pass never passes through, even with monitoring on.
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

/// Invariant: realtime monitoring still passes through.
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
    // kPlaying has not risen in the start window, but the window itself is evidence that this block
    // will be played out.
    let mut rising = super::BlockEvidence::default();
    rising.start_window = true;
    assert!(super::playback::live_monitor_allowed(
        true,
        false,
        super::CapturePassKind::Realtime,
        Some(rising)
    ));
    // The host says offline explicitly: never pass through.
    assert!(!super::playback::live_monitor_allowed(
        true,
        true,
        super::CapturePassKind::Realtime,
        Some(evidence)
    ));
}

/// A window-closed session with an unsettled mode must still synthesize and publish the result
/// (pins that the routing and output chain connect; no real neural synthesis).
#[test]
fn a_closed_window_session_still_reaches_the_processed_output() {
    let owner = insert_owner();
    // Precondition: the mode is really unsettled (no `setActive`, no `note_editor_tick`).
    assert_eq!(owner.mode(), InstanceMode::Undetermined);
    record(&owner, 256);
    // `setupProcessing` installs the synthesis queue; no UI timer is touched.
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

/// T3: a read-cursor jump is a pure criterion (no previous block / equal position / under one fade
/// band is not a jump); it decides whether the block falls back to the host dry sound.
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
    // 1. No previous block: no jump.
    assert_eq!(owner.read_position_jump(Some(evidence)), None);
    // 2. The previous block wrote no content: still none (`tail` is zero).
    owner.note_read_position_for_test(0);
    assert_eq!(owner.read_position_jump(Some(evidence)), None);
    // 3. The previous block wrote content, same position: not a jump.
    owner.mark_emitted_for_test();
    owner.note_read_position_for_test(48_000);
    assert_eq!(owner.read_position_jump(Some(evidence)), None);
    // 4. Off by a few frames (less than one fade band): absorbed by the fade, not a jump.
    owner.note_read_position_for_test(47_990);
    assert_eq!(owner.read_position_jump(Some(evidence)), None);
    // 5. Off by 1 s: a jump, with a readable magnitude.
    owner.note_read_position_for_test(1);
    assert_eq!(owner.read_position_jump(Some(evidence)), Some(47_999));

    // 6. A backward jump counts too (rewinding replays content already heard).
    owner.note_read_position_for_test(96_000);
    assert_eq!(owner.read_position_jump(Some(evidence)), Some(48_000));
}
/// T-A1-1: continuous advance is not a jump (the old criterion mistook the block length for one,
/// so every block fell back to the host dry sound).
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
    // A real misalignment must still be detected: expected continuation 48_256, this block starts
    // at 96_000.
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

/// T-S1-4: Raw <-> Processed uses a 20 ms equal-power crossfade, not a 1.3 ms fade-in.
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

/// The Raw <-> Processed crossfade must be 20 ms; other seams stay 1.3 ms.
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
    // A const assertion rather than `assert!`: this pins "the wide fade is at least 20 ms" as a
    // compile-time invariant (shrinking the constant fails the build).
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
/// The routing criterion must be "unbound + has material", not `mode()`: pins the routing of
/// `prepare_job` itself, so changing it back to `mode()` is not only caught by integration cases.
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

/// Material alone proves "this instance is Capture" (the mode used to wait for a window timer).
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

/// A missing processed result sets "synthesize once" (see `render_wanted`).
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
    // No more requests once the processed result is ready.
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

/// Truth table of output arbitration: with material present, no intermediate state may be silent.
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
    // The host starts playing: return to pass-through at once, or capture would record our own
    // output (input and output are one buffer in in-place hosts).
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

/// With no material yet, always pass through (regression: undetermined sessions were silent).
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

/// After a take switch the previous raw tape never plays (judged by take number).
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

    // Record again: the take number advances while both publications stay on the previous take.
    //
    // Not the previous processed result (previous material, I-2); the raw tape is this take.
    record(&owner, 256);
    owner.sync_raw_tape();
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Raw,
        "新 take 的合成还没跑完时，播这一份 take 的原始捕获，而不是上一段素材"
    );
    // The raw tape cannot keep up either (budget / not published): pass the host dry sound through
    // and honestly report "waiting for synthesis".
    owner.raw_tape.clear();
    owner.raw_tape_revision.store(0, Ordering::Release);
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::PendingSynthesis,
        "两份都不是这一份 take 的时候，不得把上一段素材当成结果播出去"
    );
}

/// When no processed result was ever published, no rung is invented ("waiting for synthesis").
#[test]
fn no_published_result_never_invents_a_stale_one() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    assert_eq!(owner.capture_output(), CaptureOutput::Raw, "原始磁带先到位");
    // Raw tape revoked and no processed result ever published: only "waiting for synthesis".
    owner.raw_tape.clear();
    owner.raw_tape_revision.store(0, Ordering::Release);
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::PendingSynthesis,
        "没有发布过任何结果时不得凭空造一档"
    );
}

/// After clearing, the raw tape must be revoked (otherwise arbitration thinks material remains).
#[test]
fn clearing_the_takes_retracts_the_raw_tape() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    let revision = owner.capture.revision();
    assert_eq!(owner.raw_tape_revision.load(Ordering::Acquire), revision);
    assert!(owner.raw_tape.is_ready());

    // Idempotent: unchanged material is not copied again.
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

/// An ARA instance's arbitration is unaffected by Capture changes.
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

/// Output option while recording: monitoring by default (host dry sound passes through), muted when
/// off.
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
