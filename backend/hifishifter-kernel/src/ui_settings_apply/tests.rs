use super::*;

/// Serializes all tests that rewrite the process-wide `applied_key` (`apply` and `record`).
/// Module-level because the dedup record is a process singleton and a local lock cannot protect
/// later tests.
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

/// The first apply (nothing in effect before) must report both items changed.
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

/// Identical values => nothing changed. Most important: `get_ui_settings` is a frequently
/// called read path; without this dedup every read would rebuild all ONNX sessions.
#[test]
fn identical_values_report_no_change() {
    let previous = key("gpu", Some("4318:9634"));
    assert_eq!(
        changes_between(Some(&previous), &key("gpu", Some("4318:9634"))),
        AppliedChanges::default()
    );
}

/// A device-only change must be detected too (comparing only the EP would ignore a GPU switch).
#[test]
fn changing_only_the_device_id_counts_as_a_change() {
    let previous = key("gpu", Some("4318:9634"));
    let changes = changes_between(Some(&previous), &key("gpu", Some("8086:17958")));
    assert!(changes.inference_device_changed);
    assert!(!changes.stretch_defaults_changed);
}

/// EP strings differing in case/whitespace are different values: they are passed to ORT as is,
/// and normalizing would hide an EP that ORT does not recognize.
#[test]
fn a_different_ep_string_is_a_change() {
    let previous = key("cpu", None);
    assert!(changes_between(Some(&previous), &key("gpu", None)).inference_device_changed);
}

/// Changing the stretch default reports only the stretch change, not the inference device.
#[test]
fn changing_the_stretch_default_does_not_touch_the_inference_device() {
    let previous = key("gpu", None);
    let mut next = previous.clone();
    next.default_hifigan_mel_stretch = !next.default_hifigan_mel_stretch;

    let changes = changes_between(Some(&previous), &next);
    assert!(changes.stretch_defaults_changed);
    assert!(!changes.inference_device_changed);
}

/// `record` deduplicates across calls (process-wide record). Must run serialized
/// ([`applied_key_test_guard`]), or a parallel `apply` / `record` rewrites the record.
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

/// Applying must really reach the process-wide units. The plugin and the standalone app share
/// `app_config.json` and both apply through this function; a missing line would make "config has
/// no effect" appear in only one form.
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

    // An invalid value falls back to the default instead of keeping the previous one.
    settings.unvoiced_pitch_policy = "bogus".to_string();
    apply(&settings);
    assert_eq!(
        crate::config::unvoiced_pitch_policy(),
        crate::pitch_bridge::UnvoicedFill::Bridge
    );

    crate::config::set_unvoiced_pitch_policy(original.as_name());
}
