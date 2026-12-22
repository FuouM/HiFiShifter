use super::*;

fn segment(origin: i64, values: &[f32]) -> Segment {
    Segment {
        origin,
        sample_rate: 48_000,
        planes: vec![values.to_vec(), values.to_vec()],
        filled: values.len(),
        loss: SegmentLoss::First,
        loop_start: None,
        loop_end: None,
        pass_id: 0,
        source_key: None,
        peak: [0.0; 2],
        closed: ClosedReason::Stopped,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: None,
    }
}

/// One separate directory per case (process id + counter; `uuid` is not a direct dependency).
fn temp_dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("hfs-sidecar-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Content identity depends only on PCM: same content, same hash; the take number is ignored.
#[test]
fn content_hash_is_content_addressed() {
    let first = vec![segment(0, &[0.1, 0.2])];
    let same = vec![segment(99, &[0.1, 0.2])];
    let different = vec![segment(0, &[0.1, 0.3])];
    assert_eq!(content_hash(&first), content_hash(&same));
    assert_ne!(content_hash(&first), content_hash(&different));
}

/// Round trip: geometry, sample rate and sample values must be bit-identical.
#[test]
fn a_round_trip_preserves_geometry_and_samples() {
    let dir = temp_dir();
    let segments = vec![segment(0, &[0.25, -0.5, 0.75]), segment(9600, &[1.0, 0.0])];
    let path = write(&dir, 7, &segments).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].origin, 0);
    assert_eq!(restored[0].sample_rate, 48_000);
    assert_eq!(restored[0].planes[0], vec![0.25, -0.5, 0.75]);
    assert_eq!(restored[0].planes[1], vec![0.25, -0.5, 0.75]);
    assert_eq!(restored[1].origin, 9600);
    assert_eq!(restored[1].planes[0], vec![1.0, 0.0]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A truncated file must be detected: half a file must not load as complete audio. This is
/// the most common result of a full disk or a killed process, and without the digest check
/// the file would read as a silently cut-off recording.
#[test]
fn a_truncated_file_is_rejected_instead_of_read_as_half_audio() {
    let dir = temp_dir();
    let path = write(&dir, 1, &[segment(0, &[0.1, 0.2, 0.3, 0.4])]).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() - 12]).unwrap();
    let error = read(&path).unwrap_err();
    assert!(
        error.contains("digest") || error.contains("truncated"),
        "必须明确报出文件不完整，而不是返回半段音频：{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A rewritten payload (even one byte) must be detected.
#[test]
fn a_corrupted_payload_is_rejected() {
    let dir = temp_dir();
    let path = write(&dir, 2, &[segment(0, &[0.1, 0.2])]).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    let last_sample = bytes.len() - DIGEST_LEN - 1;
    bytes[last_sample] ^= 0xFF;
    std::fs::write(&path, &bytes).unwrap();
    assert!(read(&path).unwrap_err().contains("digest"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that is not a sidecar is rejected explicitly, not parsed by coincidence.
#[test]
fn a_foreign_file_is_rejected() {
    let dir = temp_dir();
    let path = dir.join("foreign.hfscap");
    std::fs::write(&path, vec![0u8; 128]).unwrap();
    assert!(read(&path).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Old files left by pre-reset builds must be rejected explicitly with an actionable error.
/// The old read paths are gone; the only duty left is not to misread an old file as a new
/// one (the magic changed).
#[test]
fn a_pre_reset_sidecar_is_rejected_with_an_actionable_error() {
    let dir = temp_dir();
    let path = dir.join("legacy.hfscap");
    // Old magic + old version + a geometry stub, with the digest appended by the new rule (so
    // the digest check passes and the magic/version check is what gets tested).
    let mut payload = Vec::new();
    payload.extend_from_slice(b"HFSXFER1");
    payload.extend_from_slice(&5_u32.to_le_bytes());
    payload.extend_from_slice(&0_u32.to_le_bytes());
    let digest = blake3::hash(&payload);
    payload.extend_from_slice(digest.as_bytes());
    std::fs::write(&path, payload).unwrap();

    let error = read(&path).unwrap_err();
    assert!(
        error.contains("not a HiFiShifter capture sidecar")
            && error.contains("delete it or re-capture"),
        "旧文件必须被明确拒绝并给出下一步：{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Writes are atomic: no half target file is left behind.
#[test]
fn a_successful_write_leaves_no_partial_file_behind() {
    let dir = temp_dir();
    let path = write(&dir, 3, &[segment(0, &[0.5])]).unwrap();
    assert!(path.exists());
    assert!(
        !path.with_extension(TEMP_EXT).exists(),
        "临时文件必须已被改名消费掉"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression: writing the same take number twice must not overwrite or mix across projects
/// (`take_id` is a per-instance counter and the cache directory is shared).
#[test]
fn two_takes_with_the_same_id_do_not_overwrite_each_other() {
    let dir = temp_dir();
    let first = write(&dir, 12, &[segment(0, &[0.1])]).unwrap();
    let second = write(&dir, 12, &[segment(0, &[0.9])]).unwrap();
    assert_ne!(first, second, "同号 take 必须落在不同文件上");
    assert_eq!(read(&first).unwrap()[0].planes[0], vec![0.1]);
    assert_eq!(read(&second).unwrap()[0].planes[0], vec![0.9]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Delete must really remove the file from disk (regression for recycle bin -> permanent
/// delete); pins "the path no longer exists afterwards".
#[test]
fn remove_deletes_the_file_from_disk() {
    let dir = temp_dir();
    let path = write(&dir, 8, &[segment(0, &[0.5])]).unwrap();
    remove(&path);
    assert!(!path.exists(), "删除后文件必须从磁盘上消失");
    assert!(dir.exists(), "只删文件，不删 sidecar 目录");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Deleting a file that is already gone is not a failure (the manifest may point at another
/// machine's path).
#[test]
fn removing_a_missing_file_is_not_an_error() {
    let dir = temp_dir();
    remove(&dir.join("never-written.hfscap"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The loop pass start must round-trip unchanged; `None` must come back as `None`.
#[test]
fn a_round_trip_preserves_the_loop_start_metadata() {
    let dir = temp_dir();
    let mut looped = segment(0, &[0.1, 0.2]);
    looped.loop_start = Some(9_600);
    looped.loop_end = Some(19_200);
    let plain = segment(4, &[0.3]);
    let path = write(&dir, 4, &[looped, plain]).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored[0].loop_start, Some(9_600));
    assert_eq!(restored[0].loop_end, Some(19_200));
    assert_eq!(restored[1].loop_start, None);
    assert_eq!(restored[1].loop_end, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The loop region end must round-trip unchanged; tested with the start because the
/// projection groups by `(loop_start, loop_end)`.
#[test]
fn sidecar_round_trips_loop_end() {
    let dir = temp_dir();
    let mut looped = segment(0, &[0.1, 0.2]);
    looped.loop_start = Some(9_600);
    looped.loop_end = Some(19_200);
    let plain = segment(4, &[0.3]);
    let path = write(&dir, 8, &[looped, plain]).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored[0].loop_start, Some(9_600));
    assert_eq!(restored[0].loop_end, Some(19_200));
    assert_eq!(restored[1].loop_start, None);
    assert_eq!(restored[1].loop_end, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A v2 sidecar (no `loop_end` field) must still read. Users' old projects already contain
/// such files; `loop_end` is treated as `None`.
#[test]
fn sidecar_v2_still_reads_with_loop_end_none() {
    let dir = temp_dir();
    let path = dir.join("v2.hfscap");
    let mut payload = Vec::new();
    payload.extend_from_slice(MAGIC);
    payload.extend_from_slice(&2_u32.to_le_bytes());
    let content = [7_u8; 32];
    payload.extend_from_slice(&content);
    payload.extend_from_slice(&1_u32.to_le_bytes());
    // Segment: origin=0, rate=48000, channels=1, frames=2, loop_start=9600
    payload.extend_from_slice(&0_i64.to_le_bytes());
    payload.extend_from_slice(&48_000_u32.to_le_bytes());
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.extend_from_slice(&2_u64.to_le_bytes());
    payload.extend_from_slice(&9_600_i64.to_le_bytes());
    payload.extend_from_slice(&0_u32.to_le_bytes()); // coverage range count
    payload.extend_from_slice(&0.25_f32.to_le_bytes());
    payload.extend_from_slice(&(-0.5_f32).to_le_bytes());
    let digest = blake3::hash(&payload);
    payload.extend_from_slice(digest.as_bytes());
    std::fs::write(&path, payload).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].loop_start, Some(9_600));
    assert_eq!(restored[0].loop_end, None, "v2 没有区域终点");
    assert_eq!(restored[0].planes[0], vec![0.25, -0.5]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Coverage ranges must round-trip unchanged: they are the only evidence of "we do not have
/// this part".
#[test]
fn a_round_trip_preserves_the_coverage_ranges() {
    let dir = temp_dir();
    let mut holed = segment(0, &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
    holed.coverage[0] = 0..2;
    holed.coverage[1] = 4..6;
    holed.coverage_len = 2;
    let path = write(&dir, 5, &[holed]).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored[0].coverage_len, 2);
    assert_eq!(restored[0].coverage[0], 0..2);
    assert_eq!(restored[0].coverage[1], 4..6);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Coverage slot overflow degrades to "the whole segment counts as captured" instead of
/// writing an unreadable file.
#[test]
fn an_overrun_coverage_writes_zero_ranges() {
    let dir = temp_dir();
    let mut overrun = segment(0, &[0.1, 0.2]);
    overrun.coverage[0] = 0..1;
    overrun.coverage_len = 1;
    overrun.coverage_overrun = true;
    let path = write(&dir, 6, &[overrun]).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored[0].coverage_len, 0, "溢出 ⇒ 整段都算录到");
    let _ = std::fs::remove_dir_all(&dir);
}
