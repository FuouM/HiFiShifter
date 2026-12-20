use super::*;
use crate::state::TimelineState;

const INLINE_LIMIT: usize = 64 * 1024 * 1024;

fn timeline() -> TimelineState {
    serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "track", "name": "T", "order": 0}],
        "bpm": 120.0,
        "project_sec": 8.0,
        "clips": [
            {"id": "good", "name": "good", "track_id": "track", "start_sec": 0.0,
             "length_sec": 1.0,
             "takes": [{"id": "t1", "source_path": "host-a",
                        "source_end_sec": 1.0}]},
            {"id": "bad-geometry", "name": "bad", "track_id": "track", "start_sec": 1.0,
             "length_sec": 0.0,
             "takes": [{"id": "t2", "source_path": "host-a",
                        "source_end_sec": 1.0}]},
            {"id": "dangling-track", "name": "moved", "track_id": "gone", "start_sec": 2.0,
             "length_sec": 1.0,
             "takes": [{"id": "t3", "source_path": "host-a",
                        "source_end_sec": 1.0}]},
            {"id": "missing-source", "name": "gone", "track_id": "track", "start_sec": 3.0,
             "length_sec": 1.0,
             "takes": [{"id": "t4", "source_path": "host-missing",
                        "source_end_sec": 1.0}]}
        ]
    }))
    .unwrap()
}

fn planes() -> Vec<Vec<f32>> {
    vec![vec![0.1, 0.2, 0.3, 0.4], vec![0.4, 0.3, 0.2, 0.1]]
}

/// Strict policy: any invalid item rejects the whole timeline, matching `materialize`.
#[test]
fn strict_admission_rejects_the_whole_timeline_on_any_bad_item() {
    let storage = planes();
    let mut sources = vec![PcmView {
        persistent_id: "host-a",
        sample_rate: 44100,
        planes: &storage,
    }];
    let error = sanitize_host_timeline(
        &mut timeline(),
        &mut sources,
        INLINE_LIMIT,
        Admission::Strict,
    )
    .expect_err("一条坏 clip 必须让严格策略整份拒绝");
    assert_eq!(error, "invalid or unsupported host clip geometry");

    // An out-of-range sample rate is rejected likewise.
    let mut sources = vec![PcmView {
        persistent_id: "host-a",
        sample_rate: 20_000_000,
        planes: &storage,
    }];
    assert!(sanitize_host_timeline(
        &mut timeline(),
        &mut sources,
        INLINE_LIMIT,
        Admission::Strict
    )
    .is_err());
}

/// Degrade policy: bad clips are skipped, dangling tracks rewritten, the rest proceeds, and
/// each reason is reported.
#[test]
fn degrade_admission_skips_bad_items_and_reports_each_reason() {
    let storage = planes();
    let mut sources = vec![
        PcmView {
            persistent_id: "host-a",
            sample_rate: 44100,
            planes: &storage,
        },
        // Out-of-range sample rate: the source is rejected and its referrers are skipped.
        PcmView {
            persistent_id: "host-b",
            sample_rate: 1_000,
            planes: &storage,
        },
    ];
    let mut input = timeline();
    let mut extra = input.clips[0].clone();
    extra.id = "on-bad-source".into();
    extra.takes[0].source_path = Some("host-b".into());
    input.clips.push(extra);

    let report =
        sanitize_host_timeline(&mut input, &mut sources, INLINE_LIMIT, Admission::Degrade).unwrap();

    assert_eq!(sources.len(), 1, "越界素材必须被拒");
    assert_eq!(report.dropped_sources.len(), 1);
    assert_eq!(report.dropped_sources[0].id, "host-b");
    assert!(report.dropped_sources[0].reason.contains("sample rate"));

    let kept: Vec<&str> = input.clips.iter().map(|clip| clip.id.as_str()).collect();
    assert_eq!(kept, vec!["good", "dangling-track"]);
    let dropped: Vec<&str> = report
        .dropped_clips
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    assert_eq!(
        dropped,
        vec!["bad-geometry", "missing-source", "on-bad-source"]
    );
    assert_eq!(report.remapped_clips.len(), 1);
    assert_eq!(report.remapped_clips[0].id, "dangling-track");
    assert_eq!(input.clips[1].track_id, "track", "兜底轨道是第一条轨道");
    assert!(!report.is_clean());
    assert!(report.summary().contains("host-b"));
}

/// Neither policy accepts a corrupt top-level timeline (not a single bad item).
#[test]
fn both_admissions_reject_a_corrupt_top_level_timeline() {
    for admission in [Admission::Strict, Admission::Degrade] {
        for mutate in [0, 1, 2, 3] {
            let mut input = timeline();
            match mutate {
                0 => input.bpm = f64::NAN,
                1 => input.bpm = 0.0,
                2 => input.project_sec = f64::NEG_INFINITY,
                _ => input.project_sec = -1.0,
            }
            let storage = planes();
            let mut sources = vec![PcmView {
                persistent_id: "host-a",
                sample_rate: 44100,
                planes: &storage,
            }];
            assert!(
                sanitize_host_timeline(&mut input, &mut sources, INLINE_LIMIT, admission).is_err(),
                "损坏的 bpm/project_sec 必须整份拒绝"
            );
        }
    }
}

/// Degrade with no tracks is unrecoverable: there is no fallback track for clips.
#[test]
fn degrade_admission_needs_at_least_one_track() {
    let mut input = timeline();
    input.tracks.clear();
    let storage = planes();
    let mut sources = vec![PcmView {
        persistent_id: "host-a",
        sample_rate: 44100,
        planes: &storage,
    }];
    assert!(
        sanitize_host_timeline(&mut input, &mut sources, INLINE_LIMIT, Admission::Degrade).is_err()
    );
}

/// Cumulative byte budget: an over-limit source is rejected, a later smaller one still passes.
#[test]
fn degrade_admission_applies_the_byte_budget_per_source() {
    let big = vec![vec![0.0_f32; 1024]];
    let small = vec![vec![0.0_f32; 4]];
    let mut sources = vec![
        PcmView {
            persistent_id: "host-a",
            sample_rate: 44100,
            planes: &big,
        },
        PcmView {
            persistent_id: "host-b",
            sample_rate: 44100,
            planes: &small,
        },
    ];
    let mut input = timeline();
    // Only `good` (host-a) survives; the other clips are skipped for missing references.
    let report =
        sanitize_host_timeline(&mut input, &mut sources, 2048, Admission::Degrade).unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].persistent_id, "host-b");
    assert_eq!(report.dropped_sources.len(), 1);
    assert!(report.dropped_sources[0].reason.contains("byte budget"));
}
