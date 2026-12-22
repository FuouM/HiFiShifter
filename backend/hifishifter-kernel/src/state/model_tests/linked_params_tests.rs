use super::*;

/// Moving a clip with "locked param curves": pitch / tension / automation curves (extra curves)
/// must all move to the new position and the old position returns to defaults.
#[test]
fn move_clips_linked_params_carry_all_curves() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("MoveLinked".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    // Setup: user-edited pitch, non-default tension, non-default volume automation.
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let frames = (2.0f64 * 1000.0 / 5.0).ceil() as usize; // 2 s @ 5 ms = 400 frames
        for i in 0..frames {
            entry.pitch_edit[i] = 60.0 + (i as f32) * 0.1;
            entry.tension_edit[i] = 10.0 + (i as f32) * 0.05;
        }
        entry
            .extra_curves
            .insert("volume".to_string(), vec![0.8; frames]);
        entry.pitch_edit_user_modified = true;
    }

    tl.move_clips(
        &[MoveClipPayload {
            clip_id: clip_id.clone(),
            start_sec: 1.0,
            track_id: None,
            ..Default::default()
        }],
        true,
    );

    let fp = 5.0f64;
    let old_start = 0.0f64;
    let new_start = 1.0f64;
    let frames = (2.0 * 1000.0 / fp).ceil() as usize;
    let old_idx = (old_start * 1000.0 / fp) as usize; // 0
    let new_idx = (new_start * 1000.0 / fp) as usize; // 200

    let entry = tl.params_by_root_track.get(&root_track_id).unwrap();

    // New range: pitch / tension / volume must all have moved.
    assert!(
        (entry.pitch_edit[new_idx] - 60.0).abs() < 1e-4,
        "pitch must follow the clip, got {}",
        entry.pitch_edit[new_idx]
    );
    assert!(
        (entry.tension_edit[new_idx] - 10.0).abs() < 1e-4,
        "tension must follow the clip, got {}",
        entry.tension_edit[new_idx]
    );
    let volume = entry
        .extra_curves
        .get("volume")
        .expect("volume curve must exist");
    assert!(
        (volume[new_idx] - 0.8).abs() < 1e-4,
        "volume curve must follow the clip, got {}",
        volume[new_idx]
    );

    // Old range: back to defaults (tension=0, volume default; user-edited pitch cleared to 0).
    assert!(
        entry.pitch_edit[old_idx] == 0.0,
        "vacated pitch range must be cleared, got {}",
        entry.pitch_edit[old_idx]
    );
    assert!(
        entry.tension_edit[old_idx] == 0.0,
        "vacated tension range must be cleared, got {}",
        entry.tension_edit[old_idx]
    );
    assert!(
        (volume[old_idx] - 1.0).abs() < 1e-4,
        "vacated volume range must be restored to default 1.0, got {}",
        volume[old_idx]
    );

    let _ = frames;
}

/// **Locked-curve move**: curves must land on the new clip's **own** frame window and leave no
/// residue at the old position. Regression: extract / apply / clear used `floor`+`ceil` while
/// assembly writes the original line with `round`+`round`; with a start fraction >= 0.5 the
/// window is one frame early (a neighbour frame at the start, the clip's last frame lost at the
/// end, residue at the old position). The `floor`s of extract and apply once cancelled out, so
/// the bug only showed as "last frame lost + old-position residue".
#[test]
fn move_clips_linked_params_land_on_the_fractional_clip_window() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    // 0.0026 s x 200 = 0.52 => the clip's frame 0 is project frame 1 (`floor` would give 0).
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("FractionalMove".into()),
        Some(0.0026),
        Some(1.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    let (old_start, old_end) = crate::frame_grid::clip_frame_window(0.0026, 1.0, 5.0);
    assert_eq!((old_start, old_end), (1, 201), "夹具前提");
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        if entry.pitch_edit.len() < old_end {
            entry.pitch_edit.resize(old_end, 0.0);
        }
        for frame in old_start..old_end {
            entry.pitch_edit[frame] = 64.0;
        }
        entry.pitch_edit_user_modified = true;
    }

    // 2.0026 s x 200 = 400.52 => the new window starts at project frame 401.
    let new_start_sec = 2.0026;
    tl.move_clips(
        &[MoveClipPayload {
            clip_id,
            start_sec: new_start_sec,
            track_id: None,
            ..Default::default()
        }],
        true,
    );

    let (new_start, new_end) = crate::frame_grid::clip_frame_window(new_start_sec, 1.0, 5.0);
    assert_eq!((new_start, new_end), (401, 601), "夹具前提");
    let entry = tl.params_by_root_track.get(&root_track_id).unwrap();
    assert!(
        (entry.pitch_edit[new_start] - 64.0).abs() < 1e-4,
        "曲线必须落在新片段自己的首帧 {new_start}，实际 {}",
        entry.pitch_edit[new_start]
    );
    assert!(
        entry.pitch_edit[new_start - 1] <= 0.0,
        "新窗口之前不得有值（早一帧 ⇒ 开头多写一帧邻居的数据）"
    );
    assert!(
        (entry.pitch_edit[new_end - 1] - 64.0).abs() < 1e-4,
        "片段自己的最后一帧必须跟着走（旧窗口比片段早一帧时会漏掉它），实际 {}",
        entry.pitch_edit[new_end - 1]
    );
    for frame in old_start..old_end {
        assert!(
            entry.pitch_edit[frame] <= 0.0,
            "旧窗口第 {frame} 帧没清干净（残渣）"
        );
    }
}

/// Stretching a clip with "locked param curves": pitch / tension / automation curves are all
/// time-mapped to the new range and uncovered old frames return to reference values.
/// Regression: the old frontend mapped only pitch+tension, leaving other curves behind.
#[test]
fn stretch_linked_params_maps_all_curves() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let _clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("StretchLinked".into()),
        Some(1.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    // Write non-default curves over 1~3 s (frames 200..600): pitch=60+0.1i, tension=10, volume=0.8.
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let start_f = 200usize;
        for i in 0..400usize {
            entry.pitch_edit[start_f + i] = 60.0 + (i as f32) * 0.1;
            entry.tension_edit[start_f + i] = 10.0;
        }
        let mut volume = vec![1.0f32; entry.pitch_edit.len()];
        for value in &mut volume[start_f..start_f + 400] {
            *value = 0.8;
        }
        entry.extra_curves.insert("volume".to_string(), volume);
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
    // New frames 0..200 hold mapped values; uncovered old frames 200..600 return to reference
    // values (tension->0, volume->1.0, pitch->pitch_orig=0).
    assert!(
        (entry.tension_edit[0] - 10.0).abs() < 1e-4
            && (entry.tension_edit[100] - 10.0).abs() < 1e-4,
        "tension must follow the stretched clip"
    );
    assert!(
        entry.tension_edit[250] == 0.0,
        "vacated tension range must be reset, got {}",
        entry.tension_edit[250]
    );

    let volume = entry
        .extra_curves
        .get("volume")
        .expect("volume curve must exist");
    assert!(
        (volume[0] - 0.8).abs() < 1e-4 && (volume[100] - 0.8).abs() < 1e-4,
        "volume curve must follow the stretched clip"
    );
    assert!(
        (volume[250] - 1.0).abs() < 1e-4,
        "vacated volume range must be restored to default, got {}",
        volume[250]
    );

    assert!(
        (entry.pitch_edit[0] - 60.0).abs() < 1e-4,
        "pitch must follow the stretched clip, got {}",
        entry.pitch_edit[0]
    );
    assert!(
        entry.pitch_edit[250] == 0.0,
        "vacated pitch range must be restored to orig, got {}",
        entry.pitch_edit[250]
    );
    assert!(
        entry.pitch_edit_user_modified,
        "mapped pitch edits must keep the user-modified flag"
    );

    // Parameters without data must not be materialized by the mapping.
    assert!(
        !entry.extra_curves.contains_key("breath_gain"),
        "stretch mapping must not materialize curves for untouched params"
    );
}

/// Regression: a stretch **must not materialize `dyn`'s undrawn frames as explicit target
/// levels**. Symptom: waveforms were fine while dragging and broke **after release**: generic
/// linear resampling interpolated values between the "keep original voice" sentinel (-1) and a
/// neighbouring real target, and those in `(0, target)` read as explicit targets (silence); the
/// state is persistent, so only undo restores it.
#[test]
fn stretch_linked_params_keeps_dyn_sentinels_unset() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track_id.clone()),
        Some("DynStretch".into()),
        Some(1.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    // Within 1~3 s (frames 200..600) only [300, 500) holds 0.6; the rest is undrawn.
    const DRAWN: f32 = 0.6;
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let len = entry.pitch_edit.len();
        let mut dyn_curve = vec![crate::param_defaults::DYN_FOLLOW_ORIG; len];
        for value in &mut dyn_curve[300..500] {
            *value = DRAWN;
        }
        entry.extra_curves.insert("dyn".to_string(), dyn_curve);
    }

    // Compress by half: [1.0 s, 3.0 s) -> [1.0 s, 2.0 s).
    tl.stretch_linked_params_in_root_range(
        &root_track_id,
        &[StretchLinkedRangeSec {
            old_start_sec: 1.0,
            old_length_sec: 2.0,
            new_start_sec: 1.0,
            new_length_sec: 1.0,
        }],
    );

    let curve = tl
        .params_by_root_track
        .get(&root_track_id)
        .unwrap()
        .extra_curves
        .get("dyn")
        .expect("dyn curve must exist");
    for (idx, &value) in curve.iter().enumerate() {
        assert!(
            value == crate::param_defaults::DYN_FOLLOW_ORIG || (value - DRAWN).abs() < 1e-4,
            "frame {idx}: 拉伸把未画帧物化成了显式目标电平 {value} \
             （跨哨兵插值的中间值）—— 这正是「松手后响度崩溃」的根因"
        );
    }
    // The drawn segment must still move to the new range (the fix must not freeze the curve).
    assert!(
        curve[..400].iter().any(|&v| (v - DRAWN).abs() < 1e-4),
        "已画段落必须仍然被重采样进新范围"
    );
}

/// Stretching a fully drawn `dyn` curve uses ordinary linear interpolation (as other extra
/// curves); paired with the previous test, "no crossing the sentinel" without interpolation would
/// turn the curve into steps.
#[test]
fn stretch_linked_params_interpolates_drawn_dyn_curve() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track_id.clone()),
        Some("DynRamp".into()),
        Some(1.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    // Draw a 0.2 -> 1.0 ramp over the clip range [200, 600), flat outside. All values are
    // explicit (no sentinel) so "both ends explicit => still linear" is really tested.
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let len = entry.pitch_edit.len();
        let mut dyn_curve = vec![0.2f32; len];
        for (i, value) in dyn_curve.iter_mut().enumerate() {
            let t = ((i as f32) - 200.0) / 400.0;
            *value = 0.2 + 0.8 * t.clamp(0.0, 1.0);
        }
        entry.extra_curves.insert("dyn".to_string(), dyn_curve);
    }

    tl.stretch_linked_params_in_root_range(
        &root_track_id,
        &[StretchLinkedRangeSec {
            old_start_sec: 1.0,
            old_length_sec: 2.0,
            new_start_sec: 1.0,
            new_length_sec: 1.0,
        }],
    );

    let curve = tl
        .params_by_root_track
        .get(&root_track_id)
        .unwrap()
        .extra_curves
        .get("dyn")
        .unwrap();
    // Monotonic non-decreasing (no kinks from interpolation), ends still on the original ramp.
    for pair in curve[200..400].windows(2) {
        assert!(pair[1] + 1e-5 >= pair[0], "已画曲线必须保持单调");
    }
    assert!((curve[200] - 0.2).abs() < 0.02, "got {}", curve[200]);
    assert!((curve[399] - 1.0).abs() < 0.03, "got {}", curve[399]);
}

/// Cross-root move: curves must move from the old root to the new root (the old root resets).
#[test]
fn move_clips_linked_params_cross_root_track() {
    let mut tl = TimelineState::default();
    let track_a = tl.tracks[0].id.clone();
    let track_b = tl.add_track(Some("B".to_string()), None, None);
    let clip_id = tl.add_clip(
        Some(track_a.clone()),
        Some("CrossRoot".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );

    let root_a = tl.resolve_root_track_id(&track_a).unwrap();
    let root_b = tl.resolve_root_track_id(&track_b).unwrap();
    tl.ensure_params_for_root(&root_a);
    {
        let entry = tl.params_by_root_track.get_mut(&root_a).unwrap();
        for i in 0..400usize {
            entry.tension_edit[i] = 10.0;
        }
        entry
            .extra_curves
            .insert("volume".to_string(), vec![0.8; 400]);
    }

    tl.move_clips(
        &[MoveClipPayload {
            clip_id: clip_id.clone(),
            start_sec: 0.0,
            track_id: Some(track_b.clone()),
            ..Default::default()
        }],
        true,
    );

    let entry_a = tl.params_by_root_track.get(&root_a).unwrap();
    let entry_b = tl.params_by_root_track.get(&root_b).unwrap();
    assert!(
        (entry_b.tension_edit[0] - 10.0).abs() < 1e-4,
        "tension must follow the clip to the new root track"
    );
    assert!(
        (entry_b
            .extra_curves
            .get("volume")
            .expect("volume must exist on new root")[0]
            - 0.8)
            .abs()
            < 1e-4,
        "volume must follow the clip to the new root track"
    );
    assert!(
        entry_a.tension_edit[0] == 0.0,
        "old root range must be cleared after cross-root move"
    );
}

/// Drag copy (copyLinkedParams): the copy must carry all curves without touching the source.
#[test]
fn duplicate_clips_bulk_copies_all_linked_curves() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("DupLinked".into()),
        Some(0.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let root = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root);
    {
        let entry = tl.params_by_root_track.get_mut(&root).unwrap();
        for i in 0..400usize {
            entry.tension_edit[i] = 10.0;
        }
        entry
            .extra_curves
            .insert("volume".to_string(), vec![0.8; 400]);
    }

    let created = tl.duplicate_clips_bulk(&DuplicateClipsBulkPayload {
        source_clip_ids: vec![clip_id],
        delta_sec: 3.0,
        track_mode: DuplicateClipsTrackMode::SameTrack,
        copy_linked_params: true,
        select_created_clips: true,
        apply_auto_crossfade: false,
        place_on_selected_track: false,
        rename_copies: None,
    });
    assert_eq!(created.len(), 1);

    let entry = tl.params_by_root_track.get(&root).unwrap();
    assert!(
        (entry.tension_edit[0] - 10.0).abs() < 1e-4,
        "source tension intact"
    );
    // The new range (3 s -> frame 600) carries the copied curves.
    assert!(
        (entry.tension_edit[600] - 10.0).abs() < 1e-4,
        "duplicate must carry tension, got {}",
        entry.tension_edit[600]
    );
    assert!(
        (entry.extra_curves.get("volume").expect("volume must exist")[600] - 0.8).abs() < 1e-4,
        "duplicate must carry volume curve"
    );
}

/// Core regression (user-measured): extra curves do not span the project length;
/// `set_param_frames` grows them only to the last written frame. When the clip range extends
/// past the end of a curve array, the old `get(start..end)` returned None, extraction was empty,
/// and a move cleared the old range while writing nothing (curves looked "initialized").
#[test]
fn move_clips_survives_extra_curve_shorter_than_clip_range() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id.clone()),
        Some("ShortCurve".into()),
        Some(0.0),
        Some(2.0), // clip [0 s, 2 s) = frames 0..400
        Some("C:/audio/a.wav".into()),
        Default::default(),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);

    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        // tension is a project-length curve: data over the whole clip range.
        for value in entry.tension_edit.iter_mut().take(400) {
            *value = 10.0;
        }
        // volume mimics set_param_frames growth: written only to 0..1 s (frames 0..200), array
        // length 200. The clip's second half (200..400) is beyond the array = default 1.0.
        entry
            .extra_curves
            .insert("volume".to_string(), vec![0.5; 200]);
    }

    // Move right by 1 s: clip [1 s, 3 s) = frames 200..600.
    tl.move_clips(
        &[MoveClipPayload {
            clip_id: clip_id.clone(),
            start_sec: 1.0,
            track_id: None,
            ..Default::default()
        }],
        true,
    );

    let entry = tl.params_by_root_track.get(&root_track_id).unwrap();
    // The valid data moves to the first half of the new range (frames 200..400).
    let volume = entry
        .extra_curves
        .get("volume")
        .expect("volume curve must exist");
    assert!(
        (volume[200] - 0.5).abs() < 1e-4 && (volume[399] - 0.5).abs() < 1e-4,
        "drawn volume data must survive the move, got {}..{}",
        volume[200],
        volume[399]
    );
    // Past the last valid point inside the clip stays default (frames 400..600).
    assert!(
        (volume[500] - 1.0).abs() < 1e-4,
        "frames past the last valid point must stay default, got {}",
        volume[500]
    );
    assert!(
        (volume[0] - 1.0).abs() < 1e-4 && (volume[100] - 1.0).abs() < 1e-4,
        "vacated range must be restored to default"
    );
    assert!(
        (entry.tension_edit[200] - 10.0).abs() < 1e-4,
        "tension must follow the clip"
    );
}
