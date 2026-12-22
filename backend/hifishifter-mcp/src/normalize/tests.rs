use super::*;
use crate::contract::NormalizeMode;

fn write_sine(path: &Path, amplitude: i16, seconds: f64) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 8000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    let frames = (seconds * 8000.0) as usize;
    for i in 0..frames {
        let v = (i as f64 * 0.1).sin() * f64::from(amplitude);
        writer.write_sample(v as i16).unwrap();
    }
    writer.finalize().unwrap();
}

fn temp_wav(name: &str, amplitude: i16) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "hfs_normalize_{}_{}_{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("audio.wav");
    write_sine(&path, amplitude, 0.5);
    (dir, path)
}

#[test]
fn peak_normalization_scales_only_the_requested_window() {
    let (dir, path) = temp_wav("quiet", 1000);
    let spec = NormalizeSpec {
        mode: Some(NormalizeMode::Peak),
        target_dbfs: Some(-10.0),
        ..Default::default()
    };
    let outcome = normalize_window(&path, 0.0, 0.25, &spec, "normalize").unwrap();
    let expected = 10f64.powf(-10.0 / 20.0) / (1000.0 / 32767.0);
    assert!(
        (f64::from(outcome.gain) - expected).abs() < 0.05,
        "{} vs {expected}",
        outcome.gain
    );
    assert_eq!(outcome.details["reason"], "normalized");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn normalization_respects_max_gain_and_attenuation_policy() {
    let (dir, path) = temp_wav("quiet_max_gain", 100);
    let spec = NormalizeSpec {
        target_dbfs: Some(-1.0),
        max_gain: Some(2.0),
        ..Default::default()
    };
    let outcome = normalize_window(&path, 0.0, 0.5, &spec, "normalize").unwrap();
    assert_eq!(outcome.gain, 2.0);
    assert_eq!(outcome.details["reason"], "max_gain_clamped");

    let mut no_boost = spec.clone();
    no_boost.max_gain = None;
    no_boost.target_dbfs = Some(-60.0);
    no_boost.allow_attenuation = Some(false);
    let outcome = normalize_window(&path, 0.0, 0.5, &no_boost, "normalize").unwrap();
    assert_eq!(outcome.gain, 1.0);
    assert_eq!(outcome.details["reason"], "attenuation_disabled");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn normalize_windows_uses_the_union_and_shares_one_gain() {
    let (dir, loud) = temp_wav("loud", 1000);
    let quiet = dir.join("quiet.wav");
    write_sine(&quiet, 100, 0.5);
    let spec = NormalizeSpec {
        target_dbfs: Some(-10.0),
        ..Default::default()
    };
    let outcome = normalize_windows(
        &[(&loud, 0.0, 0.25), (&quiet, 0.0, 0.25)],
        &spec,
        "normalize",
    )
    .unwrap();
    let expected = 10f64.powf(-10.0 / 20.0) / (1000.0 / 32767.0);
    assert!(
        (f64::from(outcome.gain) - expected).abs() < 0.05,
        "{} vs {expected}",
        outcome.gain
    );
    assert_eq!(outcome.details["source_window_sec"], Value::Null);
    assert_eq!(
        outcome.details["source_windows"].as_array().unwrap().len(),
        2
    );
    let _ = std::fs::remove_dir_all(dir);
}
