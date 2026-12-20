use super::*;

fn owner() -> Arc<ExtensionOwner> {
    let owner = Arc::new(ExtensionOwner::default());
    owner.set_setup_sample_rate(48_000.0);
    owner
}

/// 命令名前缀是视图层分流的唯一依据。
#[test]
fn only_the_capture_prefix_is_claimed() {
    assert!(is_capture_command("capture_start"));
    assert!(is_capture_command("capture_status"));
    assert!(!is_capture_command("set_transport"));
    assert!(!is_capture_command("get_timeline_state"));
}

/// 录制按钮（`canCapture`）必须**在武装之前**就能变真。
///
/// 【为什么这条必须有】此前 `saw_context` 只在武装之后更新，而按钮由它门控 ——
/// 于是"必须先录一次才能录"：按钮永远是灰的，Capture 在所有宿主上都用不了。
/// 这条走的是面板真正读的那条路（`capture_status`）。
/// 【为什么第一条断言是 true】宿主**声明过工程率**就说明它确实在跑本实例，
/// 而那是比第一个音频块更早的证据（停播时有些宿主一个块都不送）。
#[test]
fn the_record_button_unlocks_before_anything_is_recorded() {
    let owner = owner();
    assert_eq!(
        handle(&owner, "capture_status", &json!({})).unwrap()["canCapture"],
        true,
        "宿主声明过工程率 ⇒ 确实在跑本实例 ⇒ 按钮必须可用"
    );
    let samples: &'static [f32] = Box::leak(vec![0.1_f32; 64].into_boxed_slice());
    // 注意：**没有** `capture_start` —— 观察必须与武装无关。
    owner
        .capture()
        .observe(&hifishifter_capture::recorder::InputBlock {
            start: 0,
            frames: 64,
            sample_rate: 48_000.0,
            planes: [Some(samples), None],
            playing: false,
        });
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(
        status["canCapture"], true,
        "见过宿主上下文之后按钮必须可用，否则用户没有办法开始"
    );
    assert_eq!(status["hostPlaying"], false, "此刻宿主没在播放，如实报出来");
}

/// 宿主正在通过 ARA 供音时，Capture 必须**明确拒绝**而不是偷偷再录一份。
///
/// 【为什么这条必须有】`capture_start` 此前不检查这件事：在 ARA 宿主里按下录制会
/// 从输入总线再采一份**与界面显示无关**的素材，两条来源互相覆盖，用户听到的东西
/// 与他看到的时间线对不上。入口现在无条件可见（见 `captureEntry`），所以后端必须
/// 是那道真正的门。
#[test]
fn arming_is_refused_while_the_host_provides_audio_through_ara() {
    let (_model, owner, _id) = crate::test_support::fixture();
    assert!(owner.is_ara_bound(), "这个夹具的宿主是绑定了 ARA 的");
    let error = handle(&owner, "capture_start", &json!({})).unwrap_err();
    assert_eq!(error, "capture_not_applicable_ara");
    assert!(!owner.capture().is_armed(), "拒绝之后不能留下已武装状态");
    // 状态里也要如实报出来，面板才能说清"这个宿主不需要 Capture"。
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["araBound"], true);
}

/// **宿主从未声明过工程率**的实例必须如实报“还不能录”，而不是假装可用。
///
/// 【为什么这个夹具不声明率】`canCapture` 的两份证据是“声明过工程率”（宿主在跑
/// 本实例）与“见过可用位置”（能对齐时间轴）。两者都没有时，按下录制只会写进一条
/// 没有坐标的素材 —— 那种情况下按钮必须是灰的。
#[test]
fn an_untouched_instance_reports_that_it_cannot_capture_yet() {
    let owner = Arc::new(ExtensionOwner::default());
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["state"], "empty");
    assert_eq!(status["takeCount"], 0);
    assert_eq!(status["activeTake"], Value::Null);
    assert_eq!(
        status["canCapture"], false,
        "既没声明过工程率、也没见过可用位置 ⇒ 不能声称可以录制"
    );
    assert_eq!(status["recording"], Value::Null);
    assert_eq!(
        status["araBound"], false,
        "没绑定 ARA 的实例就是 Capture 的适用对象"
    );
}

/// 选项补丁是**逐字段**的：只传一个字段不该把其余字段清掉。
#[test]
fn an_options_patch_only_touches_the_fields_it_names() {
    let owner = owner();
    handle(
        &owner,
        "capture_set_options",
        &json!({ "maxDurationSec": 120.0 }),
    )
    .unwrap();
    let options = owner.capture().options();
    assert_eq!(options.max_duration_sec, 120.0);
    assert!(options.monitor, "没提 monitor 就不能改它");
    assert!(options.segment_sec > 0.0);
}

/// 未知命令明确报错，而不是静默成功。
#[test]
fn an_unknown_capture_command_is_an_error() {
    let owner = owner();
    assert!(handle(&owner, "capture_frobnicate", &json!({})).is_err());
}

/// 删除不存在的 take 是错误，而不是静默成功。
#[test]
fn deleting_an_unknown_take_is_rejected() {
    let owner = owner();
    assert!(handle(&owner, "capture_delete_take", &json!({ "takeId": 99 })).is_err());
}

/// 没声明工程率时不能开始录制，且错误要说明**怎么才能行**。
#[test]
fn starting_without_a_declared_rate_explains_what_to_do() {
    let owner = Arc::new(ExtensionOwner::default());
    let error = handle(&owner, "capture_start", &json!({})).unwrap_err();
    assert!(
        error.contains("setupProcessing"),
        "错误必须指向可执行的下一步，而不是只说'失败'：{error}"
    );
}

/// 一个长度为 `frames` 的播放中的块。
fn playing_block(frames: usize) -> hifishifter_capture::recorder::InputBlock<'static> {
    let samples: &'static [f32] = Box::leak(vec![0.2_f32; frames].into_boxed_slice());
    hifishifter_capture::recorder::InputBlock {
        start: 0,
        frames,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    }
}

/// **武装之后、宿主播放之前是"待命"，不是"已录 0.0 秒"。**
///
/// 【为什么这条是用户反馈的回归测试】"点了录制没反应"就是待命被显示成"录制中
/// 但已录 0.0 秒"。两者对用户是不同的等待：一个要他**去按播放**，一个在积累素材。
#[test]
fn arming_before_the_host_plays_reports_standby() {
    let owner = owner();
    handle(&owner, "capture_start", &json!({})).unwrap();
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["state"], "standby", "宿主还没播放 ⇒ 待命");
    assert_eq!(status["standby"], true);
    assert_eq!(status["recording"], Value::Null, "待命期没有任何读数");
    // 宿主声明过工程率 ⇒ 能录（虽然还没见过位置，按钮先可用）。
    assert_eq!(status["canCapture"], true, "宿主在跑本实例 ⇒ 能录");

    // 宿主开始播放 ⇒ 进入录制中。
    owner.capture().on_block(playing_block(64));
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["state"], "recording");
    assert_eq!(status["standby"], false);
    assert!(status["recording"].is_object(), "录制中必须有读数");
}

/// 上限预警与"自己停下的原因"都要如实报出来。
///
/// 【为什么两者都要】上限到点会自己停，而那是用户设的一个数值；不预警 + 不归因，
/// 用户只能看到"录着录着就断了"，且没有任何依据知道该怎么改。
#[test]
fn the_limit_warning_and_the_stop_reason_are_reported() {
    let owner = owner();
    handle(
        &owner,
        "capture_set_options",
        &json!({ "maxDurationSec": 20.0 }),
    )
    .unwrap();
    handle(&owner, "capture_start", &json!({})).unwrap();
    // 一秒一块（48000 帧）。上限 20 秒，录到 1 秒时还剩 19 秒 ⇒ 不该预警。
    let second = |index: i64| hifishifter_capture::recorder::InputBlock {
        start: index * 48_000,
        frames: 48_000,
        sample_rate: 48_000.0,
        planes: [None, None],
        playing: true,
    };
    owner.capture().on_block(second(0));
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["limitWarning"], false, "还剩 19 秒时不该预警");
    // 录到 11 秒 ⇒ 还剩 9 秒 < 预警线 10 秒 ⇒ 必须预警。
    for index in 1..11_i64 {
        owner.capture().on_block(second(index));
    }
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["limitWarning"], true, "还剩不到 10 秒必须预警");
    assert_eq!(status["stoppedReason"], Value::Null, "还没停，没有停止原因");
}

/// **到上限后素材不能丢**：`service()` 把它 promote 成一个 take。
///
/// 【为什么这是"到点自动停"的正面验收】捕获自己停下时没有任何用户动作。若没有
/// 自动 promote，那些段会一直留在捕获里 —— 界面显示"尚未录制"、素材却在内存里，
/// 而下一次 `capture_start` 会把它们覆盖掉："自动停"于是变成"自动丢"。
#[test]
fn a_capture_that_stopped_itself_is_promoted_by_the_service_tick() {
    let owner = owner();
    // 上限 1 秒（选项的下限，`set_options` 会夹到 1.0）@ 48 kHz = 48000 帧；
    // 下面每块 24000 帧（0.5 秒）⇒ 第二块到点。
    handle(
        &owner,
        "capture_set_options",
        &json!({ "maxDurationSec": 1.0 }),
    )
    .unwrap();
    handle(&owner, "capture_start", &json!({})).unwrap();
    for index in 0..4_i64 {
        owner
            .capture()
            .on_block(hifishifter_capture::recorder::InputBlock {
                start: index * 24_000,
                frames: 24_000,
                sample_rate: 48_000.0,
                planes: [None, None],
                playing: true,
            });
    }
    assert!(!owner.capture().is_armed(), "到上限后必须已解除武装");
    // 会话 actor 的心跳：这一轮应当把素材收成一个 take。
    owner.capture().service();
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(
        status["takeCount"], 1,
        "自己停下的捕获必须被 promote，否则素材会随下一次录制一起消失"
    );
    assert_eq!(status["stoppedReason"], "limit_reached");
}
