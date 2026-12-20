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

/// 准入测试用的快照：默认按"出厂值"（时长下限关闭、字节下限 4 KB、不限容量）。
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

/// 参考工程里最短的片段（0.023 s @ 48k 立体声 f32 ≈ 8.8 KB）必须落盘。
///
/// 这条断言是本模块最重要的一条：它的失败意味着"按秒数过滤"回归了 ——
/// 那正是让一个 465 片段的工程有 175 个片段永远无法落盘的原因。
#[test]
fn short_clips_are_persisted_by_default() {
    let rt = snapshot();
    // 0.023 s @ 48k → 1104 帧 → 8.8 KB，远在 4 KB 之上。
    assert_eq!(admit(&rt, 1_104, 48_000, 8_832), Ok(()));
    // 0.25 s @ 48k → 96 KB。
    assert_eq!(admit(&rt, 12_000, 48_000, 96_000), Ok(()));
    // 1 s @ 48k → 384 KB。
    assert_eq!(admit(&rt, 48_000, 48_000, 384_000), Ok(()));
}

/// NaN / ±Inf 一律不得进磁盘缓存：NaN 一旦落盘就是永久毒化（重启后照样命中，
/// 导出跟着坏），这条不变量必须能在不触碰全局计数与真实落盘的情况下被验证。
#[test]
fn non_finite_payloads_fail_the_finiteness_invariant() {
    assert!(payload_is_finite(&[&[0.0, 0.5, -0.5]]));
    assert!(payload_is_finite(&[&[0.0; 8], &[0.25; 8]]));
    assert!(!payload_is_finite(&[&[0.0, f32::NAN]]));
    assert!(!payload_is_finite(&[&[0.0, f32::INFINITY]]));
    assert!(!payload_is_finite(&[&[0.0], &[f32::NEG_INFINITY]]));
    // 空缓冲没有坏样本：不是拒绝理由（空产物由 admit 的 Empty 判据负责）。
    assert!(payload_is_finite(&[&[]]));
}

#[test]
fn degenerate_entries_are_rejected_as_too_small() {
    let rt = snapshot();
    // 4 KB 下限之下：单帧 / 极短产物不占文件。
    assert_eq!(admit(&rt, 1, 48_000, 8), Err(SkipReason::TooSmall));
    assert_eq!(
        admit(&rt, 100, 48_000, 4 * 1024 - 1),
        Err(SkipReason::TooSmall)
    );
    // 恰好等于下限 → 放行（判据是严格小于）。
    assert_eq!(admit(&rt, 100, 48_000, 4 * 1024), Ok(()));
}

#[test]
fn duration_floor_is_opt_in_only() {
    let mut rt = snapshot();
    rt.min_clip_secs = 0.5;
    // 用户显式设了时长下限时才生效。
    assert_eq!(
        admit(&rt, 12_000, 48_000, 96_000),
        Err(SkipReason::TooShort)
    );
    assert_eq!(admit(&rt, 48_000, 48_000, 384_000), Ok(()));
    // 关掉（默认）即不再拒绝短片段。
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
    // 分解只列非零项，且顺序稳定。
    assert_eq!(delta.reason_summary(), "tooShort=172 tooSmall=5");
    // 无跳过时不产出任何噪声。
    assert_eq!(AdmissionCounters::default().reason_summary(), "");
}
