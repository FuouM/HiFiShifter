use super::*;
use crate::state::TimelineState;
use std::path::Path;

fn timeline() -> TimelineState {
    serde_json::from_value(serde_json::json!({
        "tracks": [], "clips": [], "bpm": 120.0, "project_sec": 1.0
    }))
    .unwrap()
}

pub(super) fn project(name: &str) -> ProjectFile {
    ProjectFile::new(
        name.to_string(),
        timeline(),
        default_base_scale(),
        4,
        4,
        "1/4".to_string(),
    )
}

/// The version probe reads both wire formats; bad bytes give `None`, not a guessed version.
#[test]
fn the_version_probe_reads_both_wire_formats() {
    let pf = project("song");
    let msgpack = rmp_serde::to_vec_named(&pf).unwrap();
    let json = serde_json::to_vec(&pf).unwrap();
    assert_eq!(
        read_project_file_version(&msgpack),
        Some(CURRENT_PROJECT_FILE_VERSION)
    );
    assert_eq!(
        read_project_file_version(&json),
        Some(CURRENT_PROJECT_FILE_VERSION)
    );
    assert_eq!(read_project_file_version(b"not a project"), None);
}

/// Even if a future project body cannot be fully deserialized, its version must be readable
/// first so a warning can be shown.
#[test]
fn a_newer_version_is_reported_even_when_the_body_does_not_parse() {
    let json = br#"{"version":99,"unknown_future_field":{"x":1}}"#;
    assert_eq!(read_project_file_version(json), Some(99));
}

/// Both wire formats must round-trip ("save then read") with unchanged semantic fields.
#[test]
fn project_files_round_trip_in_both_wire_formats() {
    let mut pf = project("roundtrip");
    pf.timeline.bpm = 143.5;
    let dir = std::env::temp_dir();
    for name in ["hifishifter-roundtrip.hfs", "hifishifter-roundtrip.json"] {
        let path = dir.join(name);
        let bytes = serialize_project_file_for_path(&pf, &path).unwrap();
        let loaded = load_project_file(&bytes).unwrap();
        assert_eq!(loaded.version, CURRENT_PROJECT_FILE_VERSION);
        assert_eq!(loaded.name, "roundtrip");
        assert!((loaded.timeline.bpm - 143.5).abs() < 1e-9);
    }
}

/// The param block edit set and the GAME baseline round-trip; old fields are not part of it.
#[test]
fn param_block_edit_set_round_trips_and_view_is_never_persisted() {
    let mut pf = project("blocks");
    let mut clip: crate::state::Clip = serde_json::from_value(serde_json::json!({
            "id":"clip","track_id":"track","name":"clip","start_sec":0.0,"length_sec":1.0,
            "takes":[{"id":"take","name":"take","source_path":"a.wav","source_start_sec":0.0,"source_end_sec":1.0}]
        })).unwrap();
    clip.normalize_takes();
    clip.takes[0].game_block_baseline = Some(crate::param_blocks::GameBlockBaseline {
        revision: 1,
        algorithm: "game".into(),
        algorithm_version: 1,
        source_spans_sec: vec![crate::pitch_analysis::SyllableSpan {
            start_sec: 0.1,
            end_sec: 0.3,
            midi_note: None,
            event_id: Some(crate::pitch_analysis::source_event_id(0.1, 0.3)),
        }],
        analyzed_window_sec: [0.0, 0.0],
    });
    pf.timeline.clips.push(clip);
    pf.timeline.params_by_root_track.insert(
        "track".into(),
        crate::state::TrackParamsState {
            param_block_edits: crate::param_blocks::ParamBlockEditSet {
                schema_version: 2,
                revision: 3,
                blocks: vec![crate::param_blocks::UserParamBlock {
                    id: "ublock:1".into(),
                    geometry: crate::param_blocks::BlockGeometry::Take {
                        members: vec![crate::param_blocks::TakeSpan {
                            clip_id: "clip".into(),
                            take_id: "take".into(),
                            cycle: 0,
                            source_start_sec: 0.1,
                            source_end_sec: 0.3,
                            syllable_id: Some("syl".into()),
                            label: crate::param_blocks::BlockLabel::Syllable,
                        }],
                    },
                    deleted: false,
                    manual: false,
                    value: None,
                    transition_out_sec: None,
                    created_seq: 1,
                    base_cover: None,
                }],
            },
            param_block_view: Some(crate::param_blocks::ParamBlockView::empty("track", 5.0)),
            ..Default::default()
        },
    );
    let bytes = serde_json::to_vec(&pf).unwrap();
    let loaded: ProjectFile = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(loaded.version, CURRENT_PROJECT_FILE_VERSION);
    let params = &loaded.timeline.params_by_root_track["track"];
    assert_eq!(params.param_block_edits.blocks.len(), 1);
    assert_eq!(params.param_block_edits.blocks[0].id, "ublock:1");
    assert!(params.param_block_view.is_none());
    assert_eq!(
        loaded.timeline.clips[0].takes[0]
            .game_block_baseline
            .as_ref()
            .unwrap()
            .source_spans_sec[0]
            .end_sec,
        0.3
    );
}

#[test]
fn json_paths_are_recognized_case_insensitively() {
    assert!(is_json_project_path(Path::new("a.json")));
    assert!(is_json_project_path(Path::new("a.JSON")));
    assert!(!is_json_project_path(Path::new("a.hfs")));
    assert!(!is_json_project_path(Path::new("noext")));
}

/// Material in the project media directory must be written into the project file by **relative
/// path**: the relative path points into the `<project name>_media` directory next to the
/// project, so copying both keeps it openable (an absolute path breaks in another directory).
#[test]
fn relative_path_is_written_for_project_media() {
    let root = std::env::temp_dir().join(format!("hfs-project-media-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("song_media")).unwrap();
    let media = root.join("song_media").join("import_abcd.wav");
    std::fs::write(&media, b"RIFF").unwrap();

    let mut tl = timeline();
    let track = tl.add_track(Some("Track".to_string()), None, None);
    tl.add_clip(
        Some(track),
        Some("take.wav".to_string()),
        Some(0.0),
        Some(1.0),
        Some(media.display().to_string()),
        Default::default(),
    );

    let prepared = prepare_source_paths_for_save(tl, &root.join("song.hshp"));
    assert_eq!(
        prepared.clips[0].takes[0].source_path_relative.as_deref(),
        Some("song_media/import_abcd.wav")
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resolve_source_paths_matches_nfc_and_nfd_variants_without_directory_scan() {
    let root = std::env::temp_dir().join(format!("hfs-unicode-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("ド.wav"), b"RIFF").unwrap();

    let mut tl = timeline();
    let track = tl.add_track(Some("Track".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track),
        Some("unicode".to_string()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let clip = tl.clips.iter_mut().find(|clip| clip.id == clip_id).unwrap();
    let take = clip.takes.first_mut().unwrap();
    take.source_path = None;
    take.source_path_relative = Some("ト\u{3099}.wav".to_string());

    let (resolved, missing) = resolve_source_paths_on_open(tl, &root.join("song.hshp"));
    assert!(missing.is_empty(), "NFC/NFD 变体应当命中：{missing:?}");
    assert!(resolved.clips[0].takes[0]
        .source_path
        .as_deref()
        .unwrap_or_default()
        .ends_with("ド.wav"));
    assert_eq!(
        resolved.clips[0].takes[0].source_path_relative.as_deref(),
        Some("ド.wav")
    );

    // Files with different names are not matched: no directory scan / fingerprint fallback.
    std::fs::write(root.join("renamed.wav"), b"RIFF").unwrap();
    let mut tl2 = timeline();
    let track2 = tl2.add_track(Some("Track".to_string()), None, None);
    let clip2 = tl2.add_clip(
        Some(track2),
        Some("missing".to_string()),
        Some(0.0),
        Some(1.0),
        None,
        Default::default(),
    );
    let take2 = tl2
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip2)
        .unwrap()
        .takes
        .first_mut()
        .unwrap();
    take2.source_path = None;
    take2.source_path_relative = Some("wrong.wav".to_string());
    let (_, missing2) = resolve_source_paths_on_open(tl2, &root.join("song.hshp"));
    assert_eq!(missing2.len(), 1, "不同名文件不得被自动猜测");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn collected_copy_prefers_local_media_over_existing_original() {
    let root = std::env::temp_dir().join(format!("hfs-collected-{}", std::process::id()));
    std::fs::create_dir_all(root.join("Media")).unwrap();
    let local = root.join("Media").join("a.wav");
    let old = root.join("old.wav");
    std::fs::write(&old, b"original").unwrap();
    std::fs::write(&local, b"copy").unwrap();
    let mut tl = timeline();
    let track = tl.add_track(None, None, None);
    let id = tl.add_clip(
        Some(track),
        None,
        Some(0.),
        Some(1.),
        None,
        Default::default(),
    );
    let clip = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
    clip.takes[0].source_path = Some(old.to_string_lossy().to_string());
    clip.takes[0].source_path_relative = Some("Media/a.wav".into());
    let (resolved, missing) = resolve_source_paths_on_open(tl, &root.join("copy.hshp"));
    assert!(missing.is_empty());
    assert_eq!(
        std::path::Path::new(
            resolved.clips[0].takes[0]
                .source_path
                .as_deref()
                .expect("resolved source path")
        ),
        local.as_path(),
        "source_path must point at the collected local media (Windows accepts both separators)"
    );
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn save_prepares_nfc_relative_paths() {
    let root = std::env::temp_dir().join(format!("hfs-unicode-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("media")).unwrap();
    let media = root.join("media").join("ド.wav");
    std::fs::write(&media, b"RIFF").unwrap();
    let mut tl = timeline();
    let track = tl.add_track(Some("Track".to_string()), None, None);
    tl.add_clip(
        Some(track),
        Some("unicode".to_string()),
        Some(0.0),
        Some(1.0),
        Some(media.display().to_string()),
        Default::default(),
    );
    let prepared = prepare_source_paths_for_save(tl, &root.join("song.hshp"));
    assert_eq!(
        prepared.clips[0].takes[0].source_path_relative.as_deref(),
        Some("media/ド.wav")
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Absolute paths from the old layout must be mapped to the current layout **at read time** (old
/// projects still open after the migration).
#[test]
fn a_legacy_app_path_is_remapped_when_the_project_opens() {
    let _guard = crate::test_env::guard();
    let root = std::env::temp_dir().join(format!("hfs-project-remap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("imported_media")).unwrap();
    let media = root.join("imported_media").join("take.wav");
    std::fs::write(&media, b"RIFF").unwrap();

    std::env::set_var(crate::env_config::CONFIG_DIR_ENV, &root);
    let legacy = crate::app_paths::legacy_roots()
        .into_iter()
        .find(|legacy| legacy.to == root)
        .expect("配置旧根应当存在");

    let mut tl = timeline();
    let track = tl.add_track(Some("Track".to_string()), None, None);
    let legacy_path = legacy.from.join("imported_media").join("take.wav");
    tl.add_clip(
        Some(track),
        Some("take.wav".to_string()),
        Some(0.0),
        Some(1.0),
        Some(legacy_path.display().to_string()),
        Default::default(),
    );

    let (resolved, missing) = resolve_source_paths_on_open(tl, &root.join("song.hshp"));
    std::env::remove_var(crate::env_config::CONFIG_DIR_ENV);

    assert!(missing.is_empty(), "素材应当已经找到：{missing:?}");
    assert_eq!(
        resolved.clips[0].source_path.as_deref(),
        Some(media.to_string_lossy().as_ref())
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// When an old root matches but the new location lacks the file: keep the original path (the
/// existing missing-file flow) and do not invent a nonexistent path.
#[test]
fn a_legacy_path_without_a_new_file_is_left_alone() {
    let _guard = crate::test_env::guard();
    let root = std::env::temp_dir().join(format!("hfs-project-remap-miss-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    std::env::set_var(crate::env_config::CONFIG_DIR_ENV, &root);
    let legacy = crate::app_paths::legacy_roots()
        .into_iter()
        .find(|legacy| legacy.to == root)
        .expect("配置旧根应当存在");
    let legacy_path = legacy.from.join("imported_media").join("gone.wav");

    let mut tl = timeline();
    let track = tl.add_track(Some("Track".to_string()), None, None);
    tl.add_clip(
        Some(track),
        Some("gone.wav".to_string()),
        Some(0.0),
        Some(1.0),
        Some(legacy_path.display().to_string()),
        Default::default(),
    );

    let (resolved, missing) = resolve_source_paths_on_open(tl, &root.join("song.hshp"));
    std::env::remove_var(crate::env_config::CONFIG_DIR_ENV);

    assert_eq!(
        resolved.clips[0].source_path.as_deref(),
        Some(legacy_path.to_string_lossy().as_ref())
    );
    assert_eq!(missing.len(), 1, "缺失文件必须照实上报");
    let _ = std::fs::remove_dir_all(&root);
}

/// A user's own material path (not under any "app-private old root") must not be touched at all.
/// A temp directory stands in for "user material": it is absolute on all three platforms and
/// never under `com.arounder.hifishifter`; a hard-coded `/home/user/...` is not absolute on
/// Windows and would test something else.
#[test]
fn a_user_media_path_is_never_remapped() {
    let user_path = std::env::temp_dir()
        .join("hfs-user-media")
        .join("mysong.wav");
    assert_eq!(
        crate::app_paths::remap_legacy_app_path(&user_path.to_string_lossy()),
        None
    );
}

#[test]
fn the_project_name_is_the_file_stem() {
    assert_eq!(project_name_from_path(Path::new("/tmp/song.hfs")), "song");
    assert_eq!(
        project_name_from_path(Path::new("C:/x/y/demo.json")),
        "demo"
    );
    assert_eq!(project_name_from_path(Path::new("noext")), "noext");
}

/// Custom scale: notes are taken modulo 12, deduplicated and sorted; empty values fall back to the
/// default major scale and a placeholder name.
#[test]
fn a_custom_scale_normalizes_notes_and_defaults() {
    let scale = CustomScale {
        id: "  ".into(),
        name: "".into(),
        notes: vec![14, 2, 14, 0, 26],
    }
    .normalized();
    assert_eq!(scale.id, "custom");
    assert_eq!(scale.name, "Custom Scale");
    // 14%12=2 and 26%12=2 deduplicate; sorted: [0, 2].
    assert_eq!(scale.notes, vec![0, 2]);
    let empty = CustomScale {
        id: "id".into(),
        name: "n".into(),
        notes: vec![],
    }
    .normalized();
    assert_eq!(empty.notes, vec![0, 2, 4, 5, 7, 9, 11]);
}
