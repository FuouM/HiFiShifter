use super::*;

/// 串行化所有会改写进程级 `applied_key` 的测试（`apply` 与 `record` 都写它）。
///
/// 【为什么必须是模块级的】去重记录是**进程级单例**：一个用例把记录改成
/// `gpu`、另一个用例紧接着断言"同一取值不算变化"时，后者会随机失败。此前只有
/// 一条用例自带一把局部锁 —— 那把锁保护不了后来者。
fn applied_key_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock_or_recover()
}

fn key(ep: &str, device_key: Option<&'static str>) -> AppliedKey {
    AppliedKey {
        ort_ep: ep.to_string(),
        ort_device_key: device_key.map(str::to_string),
        default_stretch_algorithm: UserStretchAlgorithm::default(),
        default_hifigan_mel_stretch: true,
    }
}

/// 首次下发（此前没有任何取值生效）必须报告两项都变了。
#[test]
fn the_first_application_reports_everything_as_changed() {
    let changes = changes_between(None, &key("cpu", None));
    assert_eq!(
        changes,
        AppliedChanges {
            inference_device_changed: true,
            stretch_defaults_changed: true,
        }
    );
}

/// 取值完全相同 → 什么都不算变。
///
/// 【为什么这条最重要】`get_ui_settings` 是读路径且被频繁调用；没有这个去重，
/// 每次读设置都会重建全部 ONNX 会话（CoreML 上单个模型重编译 0.4~1.2 秒）。
#[test]
fn identical_values_report_no_change() {
    let previous = key("gpu", Some("4318:9634"));
    assert_eq!(
        changes_between(Some(&previous), &key("gpu", Some("4318:9634"))),
        AppliedChanges::default()
    );
}

/// 只改设备也必须被识别为变化 —— 只比较 EP 会让"换一张显卡"静默失效。
#[test]
fn changing_only_the_device_id_counts_as_a_change() {
    let previous = key("gpu", Some("4318:9634"));
    let changes = changes_between(Some(&previous), &key("gpu", Some("8086:17958")));
    assert!(changes.inference_device_changed);
    assert!(!changes.stretch_defaults_changed);
}

/// EP 字符串大小写/空白不同视为不同取值：下发侧按原样传给 ORT，
/// 这里做归一化只会掩盖"用户写了个 ORT 不认识的 EP"。
#[test]
fn a_different_ep_string_is_a_change() {
    let previous = key("cpu", None);
    assert!(changes_between(Some(&previous), &key("gpu", None)).inference_device_changed);
}

/// 改拉伸默认值只报告拉伸变化，不该顺带把推理设备也判成变了。
#[test]
fn changing_the_stretch_default_does_not_touch_the_inference_device() {
    let previous = key("gpu", None);
    let mut next = previous.clone();
    next.default_hifigan_mel_stretch = !next.default_hifigan_mel_stretch;

    let changes = changes_between(Some(&previous), &next);
    assert!(changes.stretch_defaults_changed);
    assert!(!changes.inference_device_changed);
}

/// `record` 的去重是跨调用的（进程级记录），不只是同一次比较。
///
/// 这条测试与其它用例共用进程级记录，因此必须串行（[`applied_key_test_guard`]），
/// 否则并行执行时另一次 `apply` / `record` 会改写记录，让断言随机失败。
#[test]
fn recording_the_same_values_twice_dedupes_across_calls() {
    let _guard = applied_key_test_guard();

    let first = record(key("cpu", Some("4318:9634")));
    assert!(first.inference_device_changed, "首次记录应视为变化");

    let second = record(key("cpu", Some("4318:9634")));
    assert_eq!(
        second,
        AppliedChanges::default(),
        "同一取值被重复记录为变化"
    );

    let third = record(key("cpu", Some("8086:17958")));
    assert!(third.inference_device_changed, "设备变化未被识别");
}

/// 下发必须真的落到进程级单元上。
///
/// 【为什么这条值得单独写】插件与独立 App 共用同一份 `app_config.json`，两者都经
/// 本函数下发。漏掉这一行时，"改了配置不生效"只在其中一个形态里出现 —— 而
/// `ui_settings_apply` 存在的全部理由就是消灭这种不对称。
#[test]
fn applying_settings_pushes_the_unvoiced_pitch_policy() {
    let _policy = crate::config::channel_policy_test_guard();
    let _applied = applied_key_test_guard();
    let original = crate::config::unvoiced_pitch_policy();

    let mut settings = UiSettings::default();
    settings.unvoiced_pitch_policy = "dry".to_string();
    apply(&settings);
    assert_eq!(
        crate::config::unvoiced_pitch_policy(),
        crate::pitch_bridge::UnvoicedFill::Dry
    );

    // 非法值回退默认，而不是把上一个值留在单元里。
    settings.unvoiced_pitch_policy = "bogus".to_string();
    apply(&settings);
    assert_eq!(
        crate::config::unvoiced_pitch_policy(),
        crate::pitch_bridge::UnvoicedFill::Bridge
    );

    crate::config::set_unvoiced_pitch_policy(original.as_name());
}
