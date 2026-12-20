use super::*;

fn identity(id: &str, name: &str, rate: u32) -> OutputDeviceIdentity {
    OutputDeviceIdentity {
        id: id.to_string(),
        name: name.to_string(),
        sample_rate: rate,
        channels: 2,
        sample_format: "F32".to_string(),
    }
}

#[test]
fn debounce_notifies_once_per_real_change() {
    let mut d = DeviceDebounce::new(Some(identity("a", "A", 44100)));
    // 同一设备重复观测：永不通知。
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);

    // 新设备：第一次观测只是 pending，第二次才通知（去抖）。
    assert_eq!(d.observe(Some(identity("b", "B", 48000))), None);
    assert_eq!(
        d.observe(Some(identity("b", "B", 48000))),
        Some(identity("b", "B", 48000))
    );
    // 通知之后基线已推进，再观测不重复通知。
    assert_eq!(d.observe(Some(identity("b", "B", 48000))), None);
}

/// 采样率变化也必须算"变化"：它决定快照要不要按新 sr 重建。
#[test]
fn debounce_treats_a_sample_rate_change_as_a_change() {
    let mut d = DeviceDebounce::new(Some(identity("a", "A", 44100)));
    assert_eq!(d.observe(Some(identity("a", "A", 48000))), None);
    assert_eq!(
        d.observe(Some(identity("a", "A", 48000))),
        Some(identity("a", "A", 48000))
    );
}

/// 设备消失 → 重新出现（同一台）：必须再通知一次。
///
/// 【为什么】USB 拔出再插回是同一个 id/name/format；若基线在消失期间不
/// 复位，重插那次会被判成"没变"，用户看到的是"插回去了但还是没声"。
#[test]
fn debounce_notifies_when_the_same_device_comes_back() {
    let mut d = DeviceDebounce::new(Some(identity("a", "A", 44100)));
    assert_eq!(d.observe(None), None);
    assert_eq!(d.observe(None), None);
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);
    assert_eq!(
        d.observe(Some(identity("a", "A", 44100))),
        Some(identity("a", "A", 44100))
    );
}

/// 没有初始基线（worker 还没建流）时，首轮观测只建立基线。
#[test]
fn debounce_uses_the_first_observation_as_the_baseline() {
    let mut d = DeviceDebounce::new(None);
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);
}

/// 位置帧换算：设备切换时按新旧采样率折算，保证"听感位置不跳"。
#[test]
fn rescale_position_frames_follows_the_new_sample_rate() {
    // 44.1k 的 44100 帧 = 1s → 48k 的 48000 帧。
    assert_eq!(
        rescale_position_frames(0, 44_100, 44_100, 48_000),
        (0, 48_000)
    );
    // 0 位置恒为 0。
    assert_eq!(rescale_position_frames(0, 0, 44_100, 48_000), (0, 0));
    // 1 采样率的退化输入不得除零。
    assert_eq!(rescale_position_frames(0, 10, 0, 0), (0, 10));
    // 溢出钳制而不是回绕。
    assert_eq!(
        rescale_position_frames(u64::MAX, 0, 1, u32::MAX).1,
        u64::MAX
    );
}

#[test]
fn detects_none_some_and_format_changes() {
    assert!(!output_device_changed(None, None));
    assert!(output_device_changed(
        None,
        Some(&identity("a", "A", 44100))
    ));
    assert!(output_device_changed(
        Some(&identity("a", "A", 44100)),
        None
    ));
    assert!(!output_device_changed(
        Some(&identity("a", "A", 44100)),
        Some(&identity("a", "A", 44100))
    ));
    assert!(output_device_changed(
        Some(&identity("a", "A", 44100)),
        Some(&identity("a", "A", 48000))
    ));
    assert!(output_device_changed(
        Some(&identity("", "A", 44100)),
        Some(&identity("", "B", 44100))
    ));
}
