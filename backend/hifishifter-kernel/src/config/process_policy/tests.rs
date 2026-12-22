#[test]
fn process_level_policy_round_trips_and_normalizes() {
    let _guard = super::channel_policy_test_guard();
    let original = super::channel_import_policy();
    super::set_channel_import_policy(&super::ChannelImportPolicy {
        mode: "off".into(),
        window_sec: 12345.0,
        ..Default::default()
    });
    let read = super::channel_import_policy();
    assert_eq!(read.mode, "off");
    assert!(read.window_sec <= 5.0, "写入时即规范化");
    super::set_channel_import_policy(&original);
}
