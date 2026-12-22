use super::*;

fn record(values: &[(usize, f64)]) -> [u8; RECORD_SIZE] {
    let mut out = [0u8; RECORD_SIZE];
    for (offset, value) in values {
        out[*offset..*offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    out
}

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("hfs-vs-clipboard-{}-{}", std::process::id(), name));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn every_failure_mode_has_its_own_code() {
    assert_eq!(
        VsClipboardError::TempDirMissing.code(),
        "clipboard_not_found"
    );
    assert_eq!(
        VsClipboardError::NoCandidateFile.code(),
        "clipboard_not_found"
    );
    assert_eq!(
        VsClipboardError::Unreadable {
            path: "x".into(),
            message: "y".into()
        }
        .code(),
        "clipboard_io_error"
    );
    assert_eq!(
        VsClipboardError::InvalidFormat { detail: "z".into() }.code(),
        "clipboard_invalid_format"
    );
}

#[test]
fn a_missing_directory_is_distinguishable_from_an_empty_one() {
    let missing = std::env::temp_dir().join("hfs-vs-clipboard-does-not-exist");
    assert_eq!(
        find_latest_in(&missing).unwrap_err(),
        VsClipboardError::TempDirMissing
    );
    let empty = temp_dir("empty");
    assert_eq!(
        find_latest_in(&empty).unwrap_err(),
        VsClipboardError::NoCandidateFile
    );
    let _ = fs::remove_dir_all(empty);
}

#[test]
fn the_newest_candidate_wins() {
    let dir = temp_dir("newest");
    fs::write(dir.join("vocalshifter_id.clb"), record(&[])).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(dir.join("vocalshifter_le_id.clb"), record(&[])).unwrap();
    let (path, kind) = find_latest_in(&dir).unwrap();
    assert_eq!(kind, VsClipboardKind::PitchData);
    assert!(path.ends_with("vocalshifter_le_id.clb"));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn the_record_layout_is_read_field_by_field() {
    let bytes = record(&[
        (0, 1.5),
        (8, 0.0),
        (16, 6000.0),
        (24, 120.0),
        (32, 1.25),
        (40, -0.5),
        (48, 0.75),
        (64, -300.0),
    ]);
    let points = parse_bytes(&bytes).unwrap();
    assert_eq!(points.len(), 1);
    let point = points[0];
    assert_eq!(point.time_sec, 1.5);
    assert!(!point.disabled);
    assert!((point.midi_pitch - 60.0).abs() < 1e-6);
    assert_eq!(point.formant_cents, 120.0);
    assert_eq!(point.volume, 1.25);
    assert_eq!(point.pan, -0.5);
    assert_eq!(point.dyn_edit, 0.75);
    assert_eq!(point.breathiness, -300.0);
}

#[test]
fn a_record_count_that_is_not_whole_is_rejected() {
    let error = parse_bytes(&[0u8; RECORD_SIZE + 1]).unwrap_err();
    assert_eq!(error.code(), "clipboard_invalid_format");
}

#[test]
fn disabled_is_exactly_one() {
    let enabled = parse_bytes(&record(&[(8, 0.0)])).unwrap();
    let disabled = parse_bytes(&record(&[(8, 1.0)])).unwrap();
    assert!(!enabled[0].disabled);
    assert!(disabled[0].disabled);
}
