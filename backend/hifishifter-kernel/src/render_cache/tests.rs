use super::*;

#[test]
fn project_id_is_stable_and_case_insensitive() {
    let a = project_id_for_path(Some(r"D:\Projects\Song.hshp"));
    let b = project_id_for_path(Some("d:/projects/song.hshp"));
    assert_eq!(a, b);
    assert_ne!(a, 0);
    assert_eq!(project_id_for_path(None), 0);
    assert_eq!(project_id_for_path(Some("   ")), 0);
    assert_ne!(a, project_id_for_path(Some("d:/projects/other.hshp")));
}

/// Admission-test snapshot with factory defaults (no duration floor, 4 KB byte floor, no cap).
fn snapshot() -> RuntimeSettingsSnapshot {
    RuntimeSettingsSnapshot {
        enabled: true,
        max_size_bytes: 0,
        max_age_secs: 0,
        min_clip_secs: 0.0,
        min_entry_bytes: 4 * 1024,
        max_entry_bytes: 0,
        write_mode: WriteMode::Immediate,
        verify_checksum: true,
        min_free_disk_bytes: 0,
        export_reuse_enabled: true,
        base_dir: std::env::temp_dir(),
    }
}

/// The shortest clip in the reference project (0.023 s @ 48k stereo f32, about 8.8 KB) must be
/// persisted. This is the module's most important assertion: failing means "filter by seconds"
/// regressed, which left 175 of 465 clips in one project unable to ever reach disk.
#[test]
fn short_clips_are_persisted_by_default() {
    let rt = snapshot();
    // 0.023 s @ 48k -> 1104 frames -> 8.8 KB, well above 4 KB.
    assert_eq!(admit(&rt, 1_104, 48_000, 8_832), Ok(()));
    // 0.25 s @ 48k -> 96 KB.
    assert_eq!(admit(&rt, 12_000, 48_000, 96_000), Ok(()));
    // 1 s @ 48k -> 384 KB.
    assert_eq!(admit(&rt, 48_000, 48_000, 384_000), Ok(()));
}

/// NaN / ±Inf must never reach the disk cache: once persisted, NaN poisons permanently (hit again
/// after restart, export breaks). Verified without touching global counters or real disk.
#[test]
fn non_finite_payloads_fail_the_finiteness_invariant() {
    assert!(payload_is_finite(&[&[0.0, 0.5, -0.5]]));
    assert!(payload_is_finite(&[&[0.0; 8], &[0.25; 8]]));
    assert!(!payload_is_finite(&[&[0.0, f32::NAN]]));
    assert!(!payload_is_finite(&[&[0.0, f32::INFINITY]]));
    assert!(!payload_is_finite(&[&[0.0], &[f32::NEG_INFINITY]]));
    // An empty buffer has no bad samples: not a reason to reject (admit's Empty check covers it).
    assert!(payload_is_finite(&[&[]]));
}

#[test]
fn degenerate_entries_are_rejected_as_too_small() {
    let rt = snapshot();
    // Below the 4 KB floor: single-frame / tiny outputs take no file.
    assert_eq!(admit(&rt, 1, 48_000, 8), Err(SkipReason::TooSmall));
    assert_eq!(
        admit(&rt, 100, 48_000, 4 * 1024 - 1),
        Err(SkipReason::TooSmall)
    );
    // Exactly at the floor -> admitted (the criterion is strictly less than).
    assert_eq!(admit(&rt, 100, 48_000, 4 * 1024), Ok(()));
}

#[test]
fn duration_floor_is_opt_in_only() {
    let mut rt = snapshot();
    rt.min_clip_secs = 0.5;
    // Only effective when the user sets a duration floor explicitly.
    assert_eq!(
        admit(&rt, 12_000, 48_000, 96_000),
        Err(SkipReason::TooShort)
    );
    assert_eq!(admit(&rt, 48_000, 48_000, 384_000), Ok(()));
    // Off (default): short clips are no longer rejected.
    rt.min_clip_secs = 0.0;
    assert_eq!(admit(&rt, 12_000, 48_000, 96_000), Ok(()));
}

#[test]
fn entry_size_limit_is_respected() {
    let mut rt = snapshot();
    rt.max_entry_bytes = 1_000;
    rt.min_entry_bytes = 0;
    assert_eq!(
        admit(&rt, 48_000, 48_000, 384_000),
        Err(SkipReason::TooLarge)
    );
    assert_eq!(admit(&rt, 48_000, 48_000, 999), Ok(()));
}

#[test]
fn disabled_cache_never_admits() {
    let mut rt = snapshot();
    rt.enabled = false;
    assert_eq!(
        admit(&rt, 48_000, 48_000, 384_000),
        Err(SkipReason::Disabled)
    );
}

#[test]
fn empty_payload_is_rejected_before_size_checks() {
    let rt = snapshot();
    assert_eq!(admit(&rt, 0, 48_000, 0), Err(SkipReason::Empty));
    assert_eq!(admit(&rt, 1_000, 0, 8_000), Err(SkipReason::Empty));
}

#[test]
fn admission_counters_diff_and_summarise() {
    let earlier = AdmissionCounters {
        accepted: 10,
        skipped: 3,
        skipped_by_reason: [0, 0, 3, 0, 0, 0, 0],
    };
    let later = AdmissionCounters {
        accepted: 12,
        skipped: 180,
        skipped_by_reason: [0, 0, 175, 5, 0, 0, 0],
    };
    let delta = later.since(&earlier);
    assert_eq!(delta.accepted, 2);
    assert_eq!(delta.skipped, 177);
    assert_eq!(delta.skipped_by_reason[SkipReason::TooShort.index()], 172);
    assert_eq!(delta.skipped_by_reason[SkipReason::TooSmall.index()], 5);
    // The breakdown lists non-zero items only, in a stable order.
    assert_eq!(delta.reason_summary(), "tooShort=172 tooSmall=5");
    // No skips -> no noise output.
    assert_eq!(AdmissionCounters::default().reason_summary(), "");
}

/// A one-shot CLI must be able to flush `manual` / `onExit` buffered entries
/// at the process boundary: otherwise the next process never sees the cache
/// (R2-01: a successful wait-ready followed by RENDER_NOT_READY).
#[test]
fn flush_pending_blocking_drains_the_buffered_queue() {
    use super::format::EntryKind;
    use std::sync::Arc;
    let rt = RuntimeSettingsSnapshot {
        write_mode: WriteMode::Manual,
        ..snapshot()
    };
    let hash = 0x5eed_1234_abcd_0001u64;
    dispatch(
        writer::PendingEntry {
            kind: EntryKind::Rendered,
            hash,
            sample_rate: 44_100,
            project_id: 0,
            take_id: None,
            primary: Arc::new(vec![0.25f32; 1024]),
            secondary: None,
            bytes: 4096,
        },
        &rt,
    );
    assert!(
        pending_queue().lock_or_recover().entries.len() >= 1,
        "manual write mode must buffer the entry in-process"
    );
    let stats = flush_pending_blocking(Duration::from_secs(10)).expect("writer flush");
    assert!(stats.flushed_entries >= 1);
    assert!(stats.flushed_bytes >= 4096);
    assert_eq!(
        pending_queue().lock_or_recover().entries.len(),
        0,
        "the buffered queue must be drained by the process-boundary flush"
    );
}
