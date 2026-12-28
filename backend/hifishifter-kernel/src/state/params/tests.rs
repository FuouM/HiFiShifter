use super::*;

/// One root track plus two clips with sources.
fn timeline() -> TimelineState {
    let mut timeline = TimelineState::default();
    timeline.tracks = serde_json::from_value(serde_json::json!([
        {"id":"root","name":"root","order":0,"compose_enabled":true,
         "pitch_analysis_algo":"nsf_hifigan_onnx"}
    ]))
    .expect("root track");
    timeline.clips = serde_json::from_value(serde_json::json!([
        {"id":"ara-item-a","track_id":"root","name":"a","start_sec":0.0,
         "length_sec":1.0,"source_path":"C:/hifishifter-tests/params/take.wav",
         "takes":[{"id":"ta","source_start_sec":0.0,"source_end_sec":1.0}]},
        {"id":"ara-item-b","track_id":"root","name":"b","start_sec":1.0,
         "length_sec":1.0,"source_path":"C:/hifishifter-tests/params/take.wav",
         "takes":[{"id":"tb","source_start_sec":1.0,"source_end_sec":2.0}]}
    ]))
    .expect("clips");
    timeline
}

fn seeded() -> TimelineState {
    let mut timeline = timeline();
    timeline.ensure_params_for_root("root");
    let content = crate::pitch_analysis::build_root_pitch_key(&timeline, "root");
    let layout = crate::pitch_analysis::build_root_pitch_layout_key(&timeline, "root");
    let entry = timeline
        .params_by_root_track
        .get_mut("root")
        .expect("root entry");
    entry.pitch_orig_key = Some(content);
    entry.pitch_layout_key = Some(layout);
    entry.pitch_orig = vec![1.0; 16];
    entry.pitch_edit = vec![2.0; 16];
    timeline
}

/// **I7: reading a parameter once changes no state.** The old code cleared keys inside
/// `ensure_params_for_root`, whose only caller is parameter fetching (the GUI, 6 times per second
/// x 3 params), so any projection mismatch was amplified by reads into whole-track reassemblies
/// (389 INVALIDATE lines in 86 s in the field).
#[test]
fn a_thousand_param_reads_never_invalidate_the_pitch_cache() {
    let mut timeline = seeded();
    let before = timeline.params_by_root_track["root"].pitch_orig_key.clone();
    assert!(before.is_some(), "前提：键已置位");
    for _ in 0..1000 {
        timeline.ensure_params_for_root("root");
    }
    let after = &timeline.params_by_root_track["root"];
    assert_eq!(after.pitch_orig_key, before, "读路径不得清键");
    // Length is padded to the project length (**storage**); content must be value-identical.
    assert_eq!(
        after.pitch_orig.len(),
        timeline.target_param_frames(timeline.frame_period_ms())
    );
    assert_eq!(
        &after.pitch_orig[..16],
        &[1.0_f32; 16][..],
        "曲线不得被读路径改写"
    );
    assert_eq!(&after.pitch_edit[..16], &[2.0_f32; 16][..]);
}

/// **Write-path invalidation: one change, one clear, no double counting.**
#[test]
fn a_projection_change_invalidates_exactly_once() {
    let mut timeline = seeded();
    assert_eq!(
        timeline.invalidate_pitch_caches_for_projection_change(),
        0,
        "投影没变 ⇒ 一个字段都不动"
    );
    assert!(timeline.params_by_root_track["root"]
        .pitch_orig_key
        .is_some());

    // Move a clip: the layout key changes, the content key does not.
    timeline.clips[0].start_sec += 1.0;
    assert_eq!(timeline.invalidate_pitch_caches_for_projection_change(), 1);
    let entry = &timeline.params_by_root_track["root"];
    assert!(
        entry.pitch_orig_key.is_some(),
        "纯布局变化不得丢掉内容键：曲线仍然描述同一份内容，只是落在旧窗口上"
    );
    assert!(
        matches!(
            crate::editor::pitch_ledger::state_of(entry, "some-other-layout"),
            crate::state::OriginalPitchState::Stale { .. }
        ),
        "但它必须被推导成 Stale（布局键为空）"
    );
    assert!(
        entry.pitch_layout_key.is_none(),
        "布局键必须作废（下一轮重新组装）"
    );
    assert_eq!(entry.pitch_orig.len(), 16, "曲线是用户数据，必须保留");

    assert_eq!(
        timeline.invalidate_pitch_caches_for_projection_change(),
        0,
        "已经清过 ⇒ 不重复计"
    );
}

/// Muting changes the projection members => invalidate (else "muted but the curve stays").
#[test]
fn muting_a_clip_invalidates_the_projection() {
    let mut timeline = seeded();
    timeline.clips[1].muted = true;
    assert_eq!(timeline.invalidate_pitch_caches_for_projection_change(), 1);
}

#[test]
fn shortening_project_length_preserves_user_curve_storage() {
    let mut timeline = TimelineState::default();
    timeline.project_sec = 0.08; // 16 frames at 5 ms
    timeline.params_by_root_track.insert(
        "track_main".to_string(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: vec![1.0; 12],
            pitch_edit: vec![2.0; 20],
            tension_orig: vec![3.0; 12],
            tension_edit: vec![4.0; 20],
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    timeline.ensure_params_for_root("track_main");
    let entry = &timeline.params_by_root_track["track_main"];
    assert_eq!(entry.pitch_edit.len(), 20);
    assert_eq!(
        entry.pitch_orig.len(),
        20,
        "analysis baseline pads to the user window"
    );
    assert_eq!(&entry.pitch_orig[..12], &[1.0; 12]);
    assert!(entry.pitch_orig[12..].iter().all(|value| *value == 0.0));
    assert_eq!(entry.tension_edit.len(), 20);
    assert_eq!(entry.tension_orig.len(), 20);

    timeline.project_sec = 0.04; // shrink to 8 frames; user data must survive
    timeline.ensure_params_for_root("track_main");
    let entry = &timeline.params_by_root_track["track_main"];
    assert_eq!(entry.pitch_edit.len(), 20);
    assert_eq!(entry.pitch_orig.len(), 20);
    assert_eq!(entry.tension_edit.len(), 20);
    assert_eq!(entry.tension_orig.len(), 20);

    // A raw legacy mismatch is a normalizable diagnostic, never an error.
    let mut legacy = timeline.clone();
    legacy
        .params_by_root_track
        .get_mut("track_main")
        .unwrap()
        .pitch_orig
        .truncate(12);
    let report = crate::validation::validate_timeline(&legacy);
    assert_eq!(report.summary.errors, 0);
    assert!(report.findings.iter().any(|finding| {
        finding.code == "CURVE_WINDOW_NORMALIZED"
            && finding.severity == crate::validation::Severity::Warning
    }));
}
