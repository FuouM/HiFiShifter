use super::*;

fn clip(name: &str, track_id: &str, start_sec: f64, length_sec: f64) -> Clip {
    Clip {
        content_id: None,
        content_identity: None,
        loop_period_sec: None,
        id: format!("clip_{name}"),
        takes: vec![],
        active_take_id: None,
        clip_playback_rate: 1.0,
        group_id: None,
        track_id: track_id.to_string(),
        name: name.to_string(),
        start_sec,
        length_sec,
        color: "blue".to_string(),
        source_path: Some(format!("C:/audio/{name}.wav")),
        source_path_relative: None,
        duration_sec: Some(length_sec),
        duration_frames: None,
        source_sample_rate: Some(48_000),
        source_file_mtime: None,
        source_file_size: None,
        source_file_fingerprint: None,
        waveform_preview: None,
        pitch_range: None,
        gain: 1.0,
        clip_gain: 1.0,
        muted: false,
        source_start_sec: 0.0,
        source_end_sec: length_sec,
        playback_rate: 1.0,
        reversed: false,
        channel_mode: 0,
        source_channels: None,
        loop_enabled: false,
        snap_offset_sec: 0.0,
        fade_in_sec: 0.0,
        fade_out_sec: 0.0,
        fade_in_curve: "sine".to_string(),
        fade_out_curve: "sine".to_string(),
        fade_in_shape: 0.0,
        fade_out_shape: 0.0,
        fade_in_dir: 0.0,
        fade_out_dir: 0.0,
        fade_in_s: 0.0,
        fade_out_s: 0.0,
        auto_fade_in_sec: 0.0,
        auto_fade_out_sec: 0.0,
        extra_curves: None,
        extra_params: None,
        formant_morph: None,
        midi_note_data: None,
        midi_fill_gaps: false,
        midi_take: None,
    }
}

fn timeline_with_child() -> TimelineState {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    tl.ensure_params_for_root(&root);
    let child = tl.add_track(Some("Child".to_string()), Some(root.clone()), None);
    let sibling = tl.add_track(Some("Sibling".to_string()), Some(root.clone()), None);
    tl.clips.push(clip("a", &root, 1.0, 2.0));
    tl.clips.push(clip("b", &child, 3.0, 1.5));
    tl.clips.push(clip("c", &sibling, 5.0, 1.0));
    tl
}

/// 三个根轨道的目标时间线，其中后两个的 order 交换过：
/// 显示顺序 = [Main, T3, T2]，Vec 顺序 = [Main, T2, T3]。
fn target_with_swapped_display_order() -> TimelineState {
    let mut tl = TimelineState::default();
    let t2 = tl.add_track(Some("T2".to_string()), None, None);
    let t3 = tl.add_track(Some("T3".to_string()), None, None);
    for track in tl.tracks.iter_mut() {
        if track.id == t2 {
            track.order = 2;
        } else if track.id == t3 {
            track.order = 1;
        }
    }
    tl.selected_track_id = None;
    tl
}

#[test]
fn clip_fragment_keeps_ancestors_but_not_untouched_siblings() {
    let tl = timeline_with_child();
    let child_id = tl
        .tracks
        .iter()
        .find(|t| t.name == "Child")
        .unwrap()
        .id
        .clone();
    let clip_id = tl
        .clips
        .iter()
        .find(|c| c.track_id == child_id)
        .unwrap()
        .id
        .clone();
    let fragment = build_clip_fragment(&tl, &[clip_id], "src".into()).unwrap();
    assert_eq!(fragment.timeline.clips.len(), 1);
    assert_eq!(fragment.timeline.tracks.len(), 2);
    assert!(fragment.timeline.tracks.iter().any(|t| t.name == "Main"));
    assert!(fragment.timeline.tracks.iter().any(|t| t.name == "Child"));
    assert!(!fragment.timeline.tracks.iter().any(|t| t.name == "Sibling"));
    assert_eq!(fragment.linked_params_by_clip.len(), 1);
}

#[test]
fn merge_remaps_ids_and_shifts_clips_to_anchor() {
    let source = timeline_with_child();
    let clip_id = source.clips[1].id.clone();
    let fragment = build_clip_fragment(&source, &[clip_id], "src".into()).unwrap();
    let source_clip_id = fragment.timeline.clips[0].id.clone();

    let mut target = TimelineState::default();
    target.playhead_sec = 10.0;
    let merge = merge_project_fragment(
        &mut target,
        &fragment,
        FragmentMergeOptions {
            anchor_sec: Some(10.0),
            track_placement: FragmentTrackPlacement::SelectedTracksRelative,
        },
    )
    .unwrap();

    assert_eq!(merge.imported_clip_count, 1);
    let pasted = target
        .clips
        .iter()
        .find(|c| c.id == merge.created_clip_ids[0])
        .unwrap();
    assert_ne!(pasted.id, source_clip_id);
    assert!((pasted.start_sec - 10.0).abs() < 1e-9);
    assert_eq!(target.selected_clip_id.as_deref(), Some(pasted.id.as_str()));
}

#[test]
fn internal_copy_paste_shifts_wholesale_params_with_anchor() {
    // 诊断：非零位置 clip（45..47）带根轨道 volume 曲线 → 复制 →
    // 粘贴到 100s：曲线必须随 clip 平移到 100..102。
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("C1".to_string()),
        Some(45.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
    );
    tl.params_by_root_track.insert(
        track_id.clone(),
        crate::state::TrackParamsState {
            frame_period_ms: 5.0,
            extra_curves: {
                let mut m = std::collections::HashMap::new();
                let mut curve = vec![1.0f32; 20000];
                for v in curve.iter_mut().skip(9000).take(400) {
                    *v = 0.5;
                }
                m.insert("volume".to_string(), curve);
                m
            },
            ..crate::state::TrackParamsState::default()
        },
    );

    let fragment = build_clip_fragment(&tl, std::slice::from_ref(&clip_id), "src".into()).unwrap();
    // 单 clip（全子树选择）→ TRACK fragment：参数整体携带（无 linked）。
    let wholesale = fragment
        .timeline
        .params_by_root_track
        .get(&track_id)
        .expect("track fragment carries params wholesale");
    let vol = wholesale
        .extra_curves
        .get("volume")
        .expect("volume payload");
    assert!(
        (vol[9000] - 0.5).abs() < 1e-6,
        "批量参数保持全局帧基（帧 9000 = 45s 处 0.5），实际 {}",
        vol[9000]
    );

    let mut target = TimelineState::default();
    let merge = merge_project_fragment(
        &mut target,
        &fragment,
        FragmentMergeOptions {
            anchor_sec: Some(100.0),
            track_placement: FragmentTrackPlacement::SelectedTracksRelative,
        },
    )
    .unwrap();
    let pasted = target
        .clips
        .iter()
        .find(|c| c.id == merge.created_clip_ids[0])
        .cloned()
        .unwrap();
    assert!((pasted.start_sec - 100.0).abs() < 1e-9);
    let root = target.resolve_root_track_id(&pasted.track_id).unwrap();
    let entry = target.params_by_root_track.get(&root).expect("params");
    let fp = 0.005f64;
    let at = |entry: &crate::state::TrackParamsState, sec: f64| {
        entry
            .extra_curves
            .get("volume")
            .and_then(|c| c.get((sec / fp) as usize))
            .copied()
            .unwrap_or(f32::NAN)
    };
    assert!(
        (at(entry, 100.0) - 0.5).abs() < 1e-6,
        "@100s 期望 0.5，实际 {}",
        at(entry, 100.0)
    );
    assert!(
        (at(entry, 101.0) - 0.5).abs() < 1e-6,
        "@101s 期望 0.5，实际 {}",
        at(entry, 101.0)
    );
    assert!(
        (at(entry, 99.0) - 1.0).abs() < 1e-6,
        "@99s 期望默认 1.0，实际 {}",
        at(entry, 99.0)
    );

    // 同一时间线内复制粘贴（复制语义）：源区间 [45..47] 必须保持不动，
    // 粘贴区间 [100..102] 写入平移后的曲线。
    let mut same_tl = tl.clone();
    let merge2 = merge_project_fragment(
        &mut same_tl,
        &fragment,
        FragmentMergeOptions {
            anchor_sec: Some(100.0),
            track_placement: FragmentTrackPlacement::SelectedTracksRelative,
        },
    )
    .unwrap();
    let pasted2 = same_tl
        .clips
        .iter()
        .find(|c| c.id == merge2.created_clip_ids[0])
        .cloned()
        .unwrap();
    assert!((pasted2.start_sec - 100.0).abs() < 1e-9);
    let entry2 = same_tl.params_by_root_track.get(&track_id).expect("params");
    assert!(
        (at(entry2, 45.0) - 0.5).abs() < 1e-6,
        "源区间保持：@45s 期望 0.5，实际 {}",
        at(entry2, 45.0)
    );
    assert!(
        (at(entry2, 100.0) - 0.5).abs() < 1e-6,
        "粘贴区间写入：@100s 期望 0.5，实际 {}",
        at(entry2, 100.0)
    );
}

#[test]
fn partial_child_clip_pastes_onto_selected_track_without_extra_tracks() {
    let source = timeline_with_child();
    let child_id = source
        .tracks
        .iter()
        .find(|track| track.name == "Child")
        .unwrap()
        .id
        .clone();
    let clip_id = source
        .clips
        .iter()
        .find(|clip| clip.track_id == child_id)
        .unwrap()
        .id
        .clone();
    let fragment = build_clip_fragment(&source, &[clip_id], "src".into()).unwrap();
    assert_eq!(fragment.kind, ProjectFragmentKind::Clips);

    let mut target = TimelineState::default();
    let target_root = target.tracks[0].id.clone();
    let target_child = target.add_track(Some("Target Child".to_string()), Some(target_root), None);
    target.selected_track_id = Some(target_child.clone());
    let track_count_before = target.tracks.len();

    let merge = merge_project_fragment(
        &mut target,
        &fragment,
        FragmentMergeOptions {
            anchor_sec: Some(0.0),
            track_placement: FragmentTrackPlacement::SelectedTracksRelative,
        },
    )
    .unwrap();

    assert_eq!(target.tracks.len(), track_count_before);
    assert_eq!(merge.imported_clip_count, 1);
    let pasted = target
        .clips
        .iter()
        .find(|clip| clip.id == merge.created_clip_ids[0])
        .unwrap();
    assert_eq!(pasted.track_id, target_child);
}

#[test]
fn pasting_pitch_edit_enables_compose_on_target_root() {
    let mut source = timeline_with_child();
    let root_id = source
        .tracks
        .iter()
        .find(|track| track.parent_id.is_none())
        .unwrap()
        .id
        .clone();
    source.ensure_params_for_root(&root_id);
    if let Some(entry) = source.params_by_root_track.get_mut(&root_id) {
        // 0 是"无用户目标"的哨兵：ensure_params_for_root 只把数组撑到工程长度，
        // 不会填入基线。resize 缩短时也不会写值，必须显式给出这条编辑曲线。
        entry.pitch_edit = vec![61.0; 1600];
        entry.pitch_edit_user_modified = true;
    }
    let child_id = source
        .tracks
        .iter()
        .find(|track| track.name == "Child")
        .unwrap()
        .id
        .clone();
    let clip_id = source
        .clips
        .iter()
        .find(|clip| clip.track_id == child_id)
        .unwrap()
        .id
        .clone();
    let fragment =
        build_clip_fragment(&source, std::slice::from_ref(&clip_id), "src".into()).unwrap();
    assert!(!fragment.linked_params_by_clip[&clip_id]
        .pitch_edit
        .is_empty());

    let mut target = TimelineState::default();
    let target_root = target.tracks[0].id.clone();
    target.selected_track_id = Some(target_root.clone());
    assert!(!target.tracks[0].compose_enabled);
    merge_project_fragment(
        &mut target,
        &fragment,
        FragmentMergeOptions {
            anchor_sec: Some(0.0),
            track_placement: FragmentTrackPlacement::SelectedTracksRelative,
        },
    )
    .unwrap();
    assert!(
        target
            .tracks
            .iter()
            .find(|track| track.id == target_root)
            .unwrap()
            .compose_enabled
    );
}

#[test]
fn full_subtree_clip_selection_becomes_a_tracks_fragment() {
    let source = timeline_with_child();
    let all_clip_ids: Vec<String> = source.clips.iter().map(|clip| clip.id.clone()).collect();
    let fragment = build_clip_fragment(&source, &all_clip_ids, "src".into()).unwrap();
    assert_eq!(fragment.kind, ProjectFragmentKind::Tracks);
    assert_eq!(fragment.timeline.tracks.len(), 3);
    assert_eq!(fragment.timeline.clips.len(), 3);
    assert!(fragment.timeline.params_by_root_track.keys().any(|root| {
        source
            .tracks
            .iter()
            .any(|track| track.parent_id.is_none() && track.id == *root)
    }));
}

#[test]
fn multi_track_clip_paste_maps_clip_tracks_relative_to_selection() {
    let source = timeline_with_child();
    let child_id = source
        .tracks
        .iter()
        .find(|track| track.name == "Child")
        .unwrap()
        .id
        .clone();
    let sibling_id = source
        .tracks
        .iter()
        .find(|track| track.name == "Sibling")
        .unwrap()
        .id
        .clone();
    let ids = vec![
        source
            .clips
            .iter()
            .find(|clip| clip.track_id == child_id)
            .unwrap()
            .id
            .clone(),
        source
            .clips
            .iter()
            .find(|clip| clip.track_id == sibling_id)
            .unwrap()
            .id
            .clone(),
    ];
    let fragment = build_clip_fragment(&source, &ids, "src".into()).unwrap();
    assert_eq!(fragment.kind, ProjectFragmentKind::Clips);

    let mut target = TimelineState::default();
    target.selected_track_id = Some(target.tracks[0].id.clone());
    let merge = merge_project_fragment(
        &mut target,
        &fragment,
        FragmentMergeOptions {
            anchor_sec: Some(0.0),
            track_placement: FragmentTrackPlacement::SelectedTracksRelative,
        },
    )
    .unwrap();

    assert_eq!(target.tracks.len(), 2);
    assert_eq!(merge.imported_clip_count, 2);
    assert!(target.tracks.iter().all(|track| track.parent_id.is_none()));
    // 第二个源轨道超出目标范围 → 自动新建，且克隆源轨道名。
    let pasted_second = target
        .clips
        .iter()
        .find(|clip| clip.id == merge.created_clip_ids[1])
        .unwrap();
    let second_track = target
        .tracks
        .iter()
        .find(|track| track.id == pasted_second.track_id)
        .unwrap();
    assert_eq!(second_track.name, "Sibling");
}

#[test]
fn relative_paste_follows_display_order_not_vec_order() {
    // 拖动重排后 Vec 顺序 ≠ 显示顺序：映射必须按显示顺序（DFS），
    // 否则多轨数据会贴错轨道。
    let mut target = target_with_swapped_display_order();
    let display = display_track_order(&target);
    assert_ne!(
        display,
        target
            .tracks
            .iter()
            .map(|t| t.id.clone())
            .collect::<Vec<_>>(),
        "前置条件：显示顺序与 Vec 顺序不同"
    );
    // 选中显示序列末尾的轨道（Vec 下标 1、显示下标 2）。
    let selected = display[2].clone();
    target.selected_track_id = Some(selected.clone());

    let source = timeline_with_child();
    let ids: Vec<String> = source
        .clips
        .iter()
        .filter(|clip| clip.name == "a" || clip.name == "b")
        .map(|clip| clip.id.clone())
        .collect();
    let fragment = build_clip_fragment(&source, &ids, "src".into()).unwrap();

    let existing_ids: Vec<String> = target.tracks.iter().map(|t| t.id.clone()).collect();
    let merge = merge_project_fragment(
        &mut target,
        &fragment,
        FragmentMergeOptions {
            anchor_sec: Some(0.0),
            track_placement: FragmentTrackPlacement::SelectedTracksRelative,
        },
    )
    .unwrap();

    assert_eq!(merge.imported_clip_count, 2);
    let first = target
        .clips
        .iter()
        .find(|clip| clip.id == merge.created_clip_ids[0])
        .unwrap();
    assert_eq!(first.track_id, selected, "首段贴到选中轨道");
    let second = target
        .clips
        .iter()
        .find(|clip| clip.id == merge.created_clip_ids[1])
        .unwrap();
    // 显示顺序中选中轨道之后没有轨道 → 新建，而不是 Vec 顺序里的下一轨。
    assert!(
        !existing_ids.contains(&second.track_id),
        "目标不足时新建轨道，而非映射到 Vec 顺序错位的既有轨道"
    );
}

#[test]
fn auto_created_tracks_extend_below_display_order() {
    let source = timeline_with_child();
    let all_ids: Vec<String> = source.clips.iter().map(|clip| clip.id.clone()).collect();
    let fragment = build_clip_fragment(&source, &all_ids, "src".into()).unwrap();

    let mut target = TimelineState::default();
    target.selected_track_id = Some(target.tracks[0].id.clone());
    let merge = merge_project_fragment(
        &mut target,
        &fragment,
        FragmentMergeOptions {
            anchor_sec: Some(0.0),
            track_placement: FragmentTrackPlacement::SelectedTracksRelative,
        },
    )
    .unwrap();

    assert_eq!(merge.imported_clip_count, 3);
    assert_eq!(target.tracks.len(), 3, "1 个既有轨道 + 2 个自动新建");
    let mut ordered: Vec<&crate::state::Track> = target.tracks.iter().collect();
    ordered.sort_by_key(|track| track.order);
    let names: Vec<&str> = ordered.iter().map(|track| track.name.as_str()).collect();
    assert_eq!(
        names,
        ["Main", "Child", "Sibling"],
        "新建轨道按显示顺序铺在下方"
    );
    assert!(ordered.iter().all(|track| track.parent_id.is_none()));
    // 每个新建轨道的 order 都严格大于前一轨道（不与既有 order 冲突）。
    for pair in ordered.windows(2) {
        assert!(pair[1].order > pair[0].order);
    }
    // 每个源 clip 落在与源轨道同名的目标轨道上。
    for clip in &target.clips {
        let track_name = target
            .tracks
            .iter()
            .find(|track| track.id == clip.track_id)
            .unwrap()
            .name
            .as_str();
        let expected = match clip.name.as_str() {
            "a" => "Main",
            "b" => "Child",
            "c" => "Sibling",
            other => panic!("unexpected pasted clip name: {other}"),
        };
        assert_eq!(track_name, expected, "clip {} 贴到对应轨道", clip.name);
    }
}

#[test]
fn fragment_messagepack_roundtrip() {
    let tl = TimelineState::default();
    let fragment = build_track_fragment(&tl, &[tl.tracks[0].id.clone()], "src".into()).unwrap();
    let bytes = fragment.encode().unwrap();
    let decoded = ProjectFragment::decode(&bytes).unwrap();
    assert_eq!(decoded.kind, ProjectFragmentKind::Tracks);
    assert_eq!(decoded.timeline.tracks.len(), 1);
}
