use super::*;

fn clip(name: &str, track_id: &str, start_sec: f64, length_sec: f64) -> Clip {
    {
        let mut clip = Clip::default();
        clip.set_content_id(None);
        clip.loop_period_sec = None;
        clip.id = format!("clip_{name}");
        clip.takes = vec![];
        clip.active_take_id = None;
        clip.clip_playback_rate = 1.0;
        clip.group_id = None;
        clip.track_id = track_id.to_string();
        clip.name = name.to_string();
        clip.start_sec = start_sec;
        clip.length_sec = length_sec;
        clip.color = "blue".to_string();
        clip.set_source_path(Some(format!("C:/audio/{name}.wav")));
        clip.set_source_path_relative(None);
        clip.set_duration_sec(Some(length_sec));
        clip.set_duration_frames(None);
        clip.set_source_sample_rate(Some(48_000));
        clip.set_source_file_mtime(None);
        clip.set_source_file_size(None);
        clip.set_source_file_fingerprint(None);
        clip.set_waveform_preview(None);
        clip.set_pitch_range(None);
        clip.set_gain(1.0);
        clip.clip_gain = 1.0;
        clip.muted = false;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(length_sec);
        clip.set_playback_rate(1.0);
        clip.set_reversed(false);
        clip.set_channel_mode(0);
        clip.set_source_channels(None);
        clip.set_loop_enabled(false);
        clip.snap_offset_sec = 0.0;
        clip.fade_in_sec = 0.0;
        clip.fade_out_sec = 0.0;
        clip.fade_in_curve = "sine".to_string();
        clip.fade_out_curve = "sine".to_string();
        clip.fade_in_shape = 0.0;
        clip.fade_out_shape = 0.0;
        clip.fade_in_dir = 0.0;
        clip.fade_out_dir = 0.0;
        clip.fade_in_s = 0.0;
        clip.fade_out_s = 0.0;
        clip.auto_fade_in_sec = 0.0;
        clip.auto_fade_out_sec = 0.0;
        clip.extra_curves = None;
        clip.extra_params = None;
        clip.formant_morph = None;
        clip.set_midi_note_data(None);
        clip.set_midi_fill_gaps(false);
        clip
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

/// Target timeline with three root tracks, the last two with swapped order:
/// display order = [Main, T3, T2], Vec order = [Main, T2, T3].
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
    // A clip at a non-zero position (45..47) with a root-track volume curve, copied and pasted at
    // 100 s: the curve must shift with the clip to 100..102.
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("C1".to_string()),
        Some(45.0),
        Some(2.0),
        Some("C:/audio/a.wav".to_string()),
        Default::default(),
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
    // Single clip (whole-subtree selection): a TRACK fragment, parameters carried wholesale.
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

    // Copy-paste within one timeline (copy semantics): the source range [45..47] must stay put,
    // and the paste range [100..102] receives the shifted curve.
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
        // 0 is the "no user target" sentinel: ensure_params_for_root only grows the array without a
        // baseline, and shrinking writes nothing, so give this edit curve explicitly.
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
    // The second source track is beyond the target range: created automatically, cloning the name.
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
    // After drag-reordering, Vec order != display order: the mapping must use display order (DFS),
    // or multi-track data lands on the wrong track.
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
    // Select the last track in display order (Vec index 1, display index 2).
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
    // No track after the selected one in display order: create one, not the next in Vec order.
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
    // Each new track's order is strictly greater than the previous one (no clash).
    for pair in ordered.windows(2) {
        assert!(pair[1].order > pair[0].order);
    }
    // Each source clip lands on the target track with the same name as its source track.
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
