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
    // Repeated observation of the same device: never notifies.
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);

    // New device: the first observation is only pending; the second notifies (debounce).
    assert_eq!(d.observe(Some(identity("b", "B", 48000))), None);
    assert_eq!(
        d.observe(Some(identity("b", "B", 48000))),
        Some(identity("b", "B", 48000))
    );
    // The baseline advanced after the notification: no repeat notification.
    assert_eq!(d.observe(Some(identity("b", "B", 48000))), None);
}

/// A sample-rate change also counts as a change: it decides whether snapshots rebuild.
#[test]
fn debounce_treats_a_sample_rate_change_as_a_change() {
    let mut d = DeviceDebounce::new(Some(identity("a", "A", 44100)));
    assert_eq!(d.observe(Some(identity("a", "A", 48000))), None);
    assert_eq!(
        d.observe(Some(identity("a", "A", 48000))),
        Some(identity("a", "A", 48000))
    );
}

/// Device disappears then reappears (the same one): must notify again. A USB re-plug has the
/// same id/name/format; without a baseline reset the re-plug would read as "no change".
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

/// Without an initial baseline (worker has no stream yet), the first observation only sets it.
#[test]
fn debounce_uses_the_first_observation_as_the_baseline() {
    let mut d = DeviceDebounce::new(None);
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);
    assert_eq!(d.observe(Some(identity("a", "A", 44100))), None);
}

/// Position rescaling across sample rates keeps the audible position from jumping.
#[test]
fn rescale_position_frames_follows_the_new_sample_rate() {
    // 44100 frames at 44.1k = 1 s -> 48000 frames at 48k.
    assert_eq!(
        rescale_position_frames(0, 44_100, 44_100, 48_000),
        (0, 48_000)
    );
    // Position 0 stays 0.
    assert_eq!(rescale_position_frames(0, 0, 44_100, 48_000), (0, 0));
    // A degenerate sample rate of 1 must not divide by zero.
    assert_eq!(rescale_position_frames(0, 10, 0, 0), (0, 10));
    // Overflow clamps instead of wrapping.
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
