//! Behavior tests for `state/model.rs` and the per-domain `impl` blocks (moved out of `model.rs`).

use super::*;
mod clip_edit_tests;
mod linked_params_tests;
mod migration_tests;
mod split_tests;
mod takes_reverse_tests;
mod tracks_tests;
mod window_tests;

/// A drag-drop import's display name must be the **original file name**, not the on-disk
/// `import_<uuid>` (the disk name is a UUID only to avoid collisions; keep them separate).
#[test]
fn import_audio_item_uses_the_display_name_for_the_clip() {
    let dir = std::env::temp_dir().join(format!("hfs-display-name-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("import_deadbeef.wav");
    std::fs::write(&path, b"RIFF").unwrap();

    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("Track".to_string()), None, None);
    timeline.import_audio_item(
        &path.to_string_lossy(),
        Some(track.clone()),
        Some(0.0),
        crate::channel_policy::ChannelResolution::NOOP,
        Some("01 Take.wav"),
    );
    assert_eq!(timeline.clips[0].name, "01 Take.wav");

    // Without a display name it falls back to the disk file name (path imports take this road).
    timeline.import_audio_item(
        &path.to_string_lossy(),
        Some(track),
        Some(0.0),
        crate::channel_policy::ChannelResolution::NOOP,
        None,
    );
    assert_eq!(timeline.clips[1].name, "import_deadbeef.wav");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Serializes tests touching the process-wide "sync edit all takes" switch: it is a global
/// atomic without per-test scope, so parallel tests would trample each other.
pub(super) static SYNC_EDITS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// **The kernel must not clear user-data pitch curves as stale analysis, nor mutate state on
/// the read path.** Contract (I7): cache-key invalidation happens only on **writers**
/// (`invalidate_pitch_caches_for_projection_change`); `ensure_params_for_root` is the **read
/// path** (called on every GUI param fetch), which only pads lengths and migrates old keys.
/// Pinned: user curves are never cleared, and the writer (not the reader) clears keys.
#[test]
fn a_stale_key_survives_a_read_and_the_writer_clears_it() {
    let mut timeline = TimelineState::default();
    timeline.bpm = 120.;
    timeline.params_by_root_track.insert(
        "root".into(),
        TrackParamsState {
            frame_period_ms: 250.,
            pitch_edit_user_modified: true,
            pitch_orig: vec![57.; 4],
            pitch_edit: vec![60.; 4],
            pitch_orig_key: Some("stale-key".into()),
            ..Default::default()
        },
    );
    timeline.ensure_params_for_root("root");
    let entry = &timeline.params_by_root_track["root"];
    assert!(
        entry.pitch_edit.len() >= 4 && entry.pitch_edit[..4].iter().all(|v| *v == 60.),
        "用户音高曲线必须保留（数组会被补齐到工程长度，但值不得被清掉）：{:?}",
        &entry.pitch_edit[..entry.pitch_edit.len().min(8)]
    );
    assert!(
        entry.pitch_orig[..4].iter().all(|v| *v == 57.),
        "原线不得被清空（它仍是我们手上最可信的一份）：{:?}",
        &entry.pitch_orig[..entry.pitch_orig.len().min(8)]
    );
    // The read path has no side effects: the key is still the old value.
    assert_eq!(
        entry.pitch_orig_key.as_deref(),
        Some("stale-key"),
        "读路径不得改键 —— 失效归写者"
    );

    // The writer clears it: the projection's key mismatches the remembered one => invalidate.
    assert_eq!(timeline.invalidate_pitch_caches_for_projection_change(), 1);
    let entry = &timeline.params_by_root_track["root"];
    assert!(
        entry.pitch_orig_key.is_none(),
        "写者必须清掉过期键，否则重分析不会发生"
    );
    assert!(
        entry.pitch_orig[..4].iter().all(|v| *v == 57.),
        "失效 ≠ 用户数据消失"
    );
}
/// Algorithm ids are canonical strings shared by frontend, backend and project files: they must
/// equal the serde wire form exactly and round-trip.
#[test]
fn pitch_algo_id_round_trips_and_accepts_historical_aliases() {
    for algo in [
        PitchAnalysisAlgo::WorldDll,
        PitchAnalysisAlgo::NsfHifiganOnnx,
        PitchAnalysisAlgo::VocalShifterVslib,
        PitchAnalysisAlgo::None,
        PitchAnalysisAlgo::Unknown,
    ] {
        assert_eq!(PitchAnalysisAlgo::from_id(algo.id()), algo);
        assert_eq!(
            serde_json::to_string(&algo).unwrap(),
            format!("\"{}\"", algo.id()),
            "规范 id 与 serde 取值必须一致（工程文件 / 前端都按它读写）"
        );
    }

    assert_eq!(
        PitchAnalysisAlgo::from_id("nsf_hifigan"),
        PitchAnalysisAlgo::NsfHifiganOnnx
    );
    assert_eq!(
        PitchAnalysisAlgo::from_id("vocalshifter_vslib"),
        PitchAnalysisAlgo::VocalShifterVslib
    );

    assert_eq!(
        PitchAnalysisAlgo::from_id("world_onnx_2027"),
        PitchAnalysisAlgo::Unknown
    );
}

/// An algorithm name unknown to this build must run as the **project default**, not WORLD.
/// Regression: `SynthPipelineKind::from_track_algo` once used `_ => WorldVocoder`, so unknown
/// algorithms rendered as WORLD while the frontend dropdown showed nsf-hifigan.
#[test]
fn unknown_pitch_algo_degrades_to_the_default_not_to_world() {
    let unknown = PitchAnalysisAlgo::Unknown;

    assert_eq!(unknown.effective(), PitchAnalysisAlgo::default());
    assert_eq!(
        SynthPipelineKind::from_track_algo(&unknown),
        SynthPipelineKind::from_track_algo(&PitchAnalysisAlgo::NsfHifiganOnnx),
        "未知算法与默认算法必须走同一条合成链路"
    );
    assert_ne!(
        SynthPipelineKind::from_track_algo(&unknown),
        SynthPipelineKind::WorldVocoder,
        "未知算法不得落到 WORLD"
    );
}

#[test]
fn check_source_files_changed_uses_persisted_fingerprint_after_open_baseline_refresh() {
    let test_path = std::env::temp_dir().join(format!(
        "hifishifter_fingerprint_check_{}.bin",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&test_path);

    std::fs::write(&test_path, b"content-A").unwrap();
    let saved_fingerprint =
        crate::audio_utils::compute_file_fingerprint(&test_path).expect("fingerprint A");

    // After closing, the user replaces the same-named file with content B in the file manager.
    std::fs::write(&test_path, b"content-B-different").unwrap();

    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        Some(test_path.display().to_string()),
    );

    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // Simulate the reopened state: the persisted fingerprint is still A, mtime/size are B's.
        let meta = std::fs::metadata(&test_path).unwrap();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        clip.source_file_fingerprint = Some(saved_fingerprint);
        clip.source_file_size = Some(meta.len());
        clip.source_file_mtime = mtime;
        clip.sync_take_from_flat();
    }

    let changed = tl.check_source_files_changed().changed;
    assert!(
        changed.iter().any(|item| {
            item.clip_id == clip_id
                && item.source_path == test_path.display().to_string()
                && item.change == "modified"
        }),
        "fingerprint change must be detected even when mtime/size match the just-opened file"
    );

    // After the user reloads B the runtime fingerprint becomes B: no change should be reported.
    if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
        clip.source_file_fingerprint = crate::audio_utils::compute_file_fingerprint(&test_path);
        clip.sync_take_from_flat();
    }
    let changed = tl.check_source_files_changed().changed;
    assert!(
        changed.is_empty(),
        "same fingerprint must not report a change"
    );

    let _ = std::fs::remove_file(&test_path);
}

/// **The read path must not normalize by value**: a VocalShifter-shaped import (pitch_edit is
/// the target, pitch_orig starts empty) keeps its target after the first ensure_params_for_root.
#[test]
fn a_dense_pitch_target_survives_ensure_params_for_root() {
    let mut timeline = TimelineState::default();
    let target: Vec<f32> = (0..40).map(|i| 60.0 + (i % 5) as f32).collect();
    timeline.params_by_root_track.insert(
        "root".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_edit: target.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    timeline.ensure_params_for_root("root");
    {
        let entry = &timeline.params_by_root_track["root"];
        assert_eq!(
            entry.pitch_edit[..40],
            target[..],
            "the first read must not zero an imported pitch target"
        );
        assert!(entry.pitch_edit_user_modified);
    }
    let first_edit = timeline.params_by_root_track["root"].pitch_edit.clone();
    let first_orig = timeline.params_by_root_track["root"].pitch_orig.clone();
    timeline.ensure_params_for_root("root");
    let entry = &timeline.params_by_root_track["root"];
    assert_eq!(
        entry.pitch_edit, first_edit,
        "a second read must change nothing"
    );
    assert_eq!(
        entry.pitch_orig, first_orig,
        "a second read must change nothing"
    );
}

/// **target == orig is a legal target**: the read path must not treat it as unedited.
#[test]
fn ensure_params_for_root_never_normalises_a_target_equal_to_the_original() {
    let mut timeline = TimelineState::default();
    let curve: Vec<f32> = (0..40).map(|i| 60.0 + i as f32 * 0.01).collect();
    timeline.params_by_root_track.insert(
        "root".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: curve.clone(),
            pitch_edit: curve.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    timeline.ensure_params_for_root("root");
    timeline.ensure_params_for_root("root");
    let entry = &timeline.params_by_root_track["root"];
    assert_eq!(entry.pitch_edit[..40], curve[..]);
    assert!(
        entry.pitch_edit_user_modified,
        "an explicit target equal to the analysis baseline is still an edit"
    );
}

/// Load migration: an old dense copy is cleared entirely; a sparse target (zero holes) is
/// kept as is even if some frames equal the original.
#[test]
fn legacy_dense_pitch_edit_normalises_only_the_whole_curve_copy_shape() {
    let mut timeline = TimelineState::default();
    let dense: Vec<f32> = (0..8).map(|i| 55.0 + i as f32).collect();
    timeline.params_by_root_track.insert(
        "dense".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: dense.clone(),
            pitch_edit: dense.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    let sparse_orig = vec![60.0f32; 8];
    let mut sparse_edit = sparse_orig.clone();
    sparse_edit[4] = 0.0;
    timeline.params_by_root_track.insert(
        "sparse".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: sparse_orig.clone(),
            pitch_edit: sparse_edit.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    let cleared = timeline.migrate_legacy_dense_pitch_edit();
    assert_eq!(cleared, 1);
    let dense_entry = &timeline.params_by_root_track["dense"];
    assert!(dense_entry.pitch_edit.iter().all(|value| *value == 0.0));
    assert!(!dense_entry.pitch_edit_user_modified);
    assert_eq!(
        timeline.params_by_root_track["sparse"].pitch_edit,
        sparse_edit
    );
    assert!(timeline.params_by_root_track["sparse"].pitch_edit_user_modified);
}

/// After a stretch, user-modified must not be recomputed from `|edit - orig|`: a target equal
/// to the original is still explicit (the old code cleared the flag here).
#[test]
fn stretch_keeps_a_target_equal_to_the_original() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track_id.clone()),
        Some("StretchEqual".into()),
        Some(1.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let len = entry.pitch_edit.len();
        entry.pitch_orig = vec![60.0f32; len];
        entry.pitch_edit = vec![60.0f32; len];
        entry.pitch_edit_user_modified = true;
    }
    tl.stretch_linked_params_in_root_range(
        &root_track_id,
        &[StretchLinkedRangeSec {
            old_start_sec: 1.0,
            old_length_sec: 2.0,
            new_start_sec: 0.0,
            new_length_sec: 1.0,
        }],
    );
    let entry = tl.params_by_root_track.get(&root_track_id).unwrap();
    assert!(
        entry.pitch_edit_user_modified,
        "target == orig must stay an explicit target after a stretch"
    );
    assert!((entry.pitch_edit[0] - 60.0).abs() < 1e-4);
}
