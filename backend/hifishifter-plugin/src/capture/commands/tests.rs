use super::*;

fn owner() -> Arc<ExtensionOwner> {
    let owner = Arc::new(ExtensionOwner::default());
    owner.set_setup_sample_rate(48_000.0);
    owner
}

/// The command-name prefix is the view layer's only routing criterion.
#[test]
fn only_the_capture_prefix_is_claimed() {
    assert!(is_capture_command("capture_start"));
    assert!(is_capture_command("capture_status"));
    assert!(!is_capture_command("set_transport"));
    assert!(!is_capture_command("get_timeline_state"));
}

/// The record button (`canCapture`) must become true before arming (`saw_context` used to
/// update only after arming, so the button was gray forever). Goes through the path the panel
/// reads (`capture_status`). A declared project rate proves the host runs this instance, earlier
/// than the first audio block.
#[test]
fn the_record_button_unlocks_before_anything_is_recorded() {
    let owner = owner();
    assert_eq!(
        handle(&owner, "capture_status", &json!({})).unwrap()["canCapture"],
        true,
        "宿主声明过工程率 ⇒ 确实在跑本实例 ⇒ 按钮必须可用"
    );
    let samples: &'static [f32] = Box::leak(vec![0.1_f32; 64].into_boxed_slice());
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

/// While the host supplies audio through ARA, Capture must refuse explicitly instead of quietly
/// recording a second source (the entry is visible unconditionally, see `captureEntry`, so the
/// backend is the real gate).
#[test]
fn arming_is_refused_while_the_host_provides_audio_through_ara() {
    let (_model, owner, _id) = crate::test_support::fixture();
    assert!(owner.is_ara_bound(), "这个夹具的宿主是绑定了 ARA 的");
    let error = handle(&owner, "capture_start", &json!({})).unwrap_err();
    assert_eq!(error, "capture_not_applicable_ara");
    assert!(!owner.capture().is_armed(), "拒绝之后不能留下已武装状态");
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["araBound"], true);
}

/// An instance whose host never declared a project rate must truthfully report "cannot record
/// yet". `canCapture` has two pieces of evidence (a declared rate, a seen usable position); with
/// neither, recording would store material without coordinates.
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

/// The option patch is per field: passing one field must not clear the others.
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

/// An unknown command is an explicit error, not a silent success.
#[test]
fn an_unknown_capture_command_is_an_error() {
    let owner = owner();
    assert!(handle(&owner, "capture_frobnicate", &json!({})).is_err());
}

/// Deleting a nonexistent take is an error, not a silent success.
#[test]
fn deleting_an_unknown_take_is_rejected() {
    let owner = owner();
    assert!(handle(&owner, "capture_delete_take", &json!({ "takeId": 99 })).is_err());
}

/// Recording cannot start without a declared project rate, and the error says how to fix it.
#[test]
fn starting_without_a_declared_rate_explains_what_to_do() {
    let owner = Arc::new(ExtensionOwner::default());
    let error = handle(&owner, "capture_start", &json!({})).unwrap_err();
    assert!(
        error.contains("setupProcessing"),
        "错误必须指向可执行的下一步，而不是只说'失败'：{error}"
    );
}

/// A playing block of `frames` frames.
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

/// After arming and before the host plays, the state is "standby", not "recorded 0.0 s"
/// (regression of the user report "pressing record does nothing": the two are different waits).
#[test]
fn arming_before_the_host_plays_reports_standby() {
    let owner = owner();
    handle(&owner, "capture_start", &json!({})).unwrap();
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["state"], "standby", "宿主还没播放 ⇒ 待命");
    assert_eq!(status["standby"], true);
    assert_eq!(status["recording"], Value::Null, "待命期没有任何读数");
    assert_eq!(status["canCapture"], true, "宿主在跑本实例 ⇒ 能录");

    owner.capture().on_block(playing_block(64));
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["state"], "recording");
    assert_eq!(status["standby"], false);
    assert!(status["recording"].is_object(), "录制中必须有读数");
}

/// Both the cap warning and the reason for a self-stop must be reported: otherwise the user sees
/// only "the recording just broke off".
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
    for index in 1..11_i64 {
        owner.capture().on_block(second(index));
    }
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(status["limitWarning"], true, "还剩不到 10 秒必须预警");
    assert_eq!(status["stoppedReason"], Value::Null, "还没停，没有停止原因");
}

/// Material must not be lost at the cap: `service()` promotes it to a take (without promotion
/// "auto stop" would become "auto discard" at the next `capture_start`).
#[test]
fn a_capture_that_stopped_itself_is_promoted_by_the_service_tick() {
    let owner = owner();
    // Cap 1 s (the option floor, `set_options` clamps to 1.0) at 48 kHz = 48000 frames; with
    // 24000 frames per block the second block reaches it.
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
    owner.capture().service();
    let status = handle(&owner, "capture_status", &json!({})).unwrap();
    assert_eq!(
        status["takeCount"], 1,
        "自己停下的捕获必须被 promote，否则素材会随下一次录制一起消失"
    );
    assert_eq!(status["stoppedReason"], "limit_reached");
}
