use super::*;
use hifishifter_plugin_core::sync;

/// Pitch conversion must find the host take from the **presentation id**: timeline ids carry a
/// `hfs-ui-{pid}-{n}-` prefix (`EditorSession::rewrite_ids`) while `host_edit_target` expects the
/// bare host identity; without stripping, both directions fail with "no unique bound host take".
#[test]
fn the_pitch_bridge_accepts_a_presented_clip_id() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let native = clip
        .id
        .strip_prefix(&editor.namespace)
        .expect("夹具 clip 必须是呈现 id（带 namespace）")
        .to_owned();
    // Precondition: the bare id resolves, or this test cannot prove the prefix layer.
    assert!(
        pitch_bridge_target(&editor, &native).is_ok(),
        "裸 id 必须能解析到宿主 take"
    );
    assert!(
        pitch_bridge_target(&editor, &clip.id).is_ok(),
        "呈现 id 必须先剥掉 namespace 再交给 host_edit_target"
    );
    document.close();
}

/// Export must not clear HiFiShifter's pitch line (take pitch is source-level, applied before
/// the ARA render), and `D_PITCH` must be reset to zero.
#[test]
fn exporting_the_take_envelope_keeps_the_hifishifter_line() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 2.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, root) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        // Window of 8 frames (5 ms each), so a stray `restore_authority_frames` clear would show.
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        clip.start_sec = 0.0;
        clip.length_sec = 0.04;
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        (clip_id, root)
    };

    // Go through the authority: `params_by_root_track` is a derived cache and would be wiped by
    // the next synthesis (same note in `midi_import`).
    editor
        .write_authority_frames(&root, "pitch", 0, &[2.0_f32; 8], None, true)
        .expect("插件宿主必须应答权威写口")
        .expect("权威写入必须成功");
    let read_line = || {
        editor
            .read_authority_frames(&root, "pitch", 0, 8, None, Some(true), None)
            .expect("插件宿主必须应答权威读口")
            .expect("权威读取必须成功")
    };
    let before = read_line();
    assert!(
        before.edit.iter().all(|value| (*value - 2.0).abs() < 1e-6),
        "夹具必须真的写入一段音高线：{:?}",
        before.edit
    );

    export_host_take_pitch(&editor, &json!({ "clipIds": [clip_id.clone()] })).unwrap();

    assert_eq!(
        host.item_value("D_PITCH"),
        Some(0.),
        "Item 音高偏移必须归零（包络成为 REAPER 侧唯一来源）"
    );
    let after = read_line();
    assert_eq!(
        after.edit, before.edit,
        "导出 take 音高包络**不得**改动 HiFiShifter 的音高线"
    );
    assert_eq!(after.edited, before.edited);
    document.close();
}

/// Import must not delete host data: it copies, it does not move REAPER-side `PITCHENV` /
/// `D_PITCH`.
#[test]
fn importing_the_take_pitch_leaves_the_host_envelope_alone() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    let chunk = "<ITEM\nPOSITION 0\nLENGTH 0.00009070294784580499\nSEL 1\n\
                     IGUID {11111111-1111-1111-1111-111111111111}\n\
                     SOFFS 0\nPLAYRATE 1 1 0\nGUID {22222222-2222-2222-2222-222222222222}\n\
                     <SOURCE WAVE\nFILE \"ara://source\"\n>\n\
                     <PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\n\
                     DEFSHAPE 0 12 -1\nPT 0.00000000000000000 4.00000000000000000 0\n>\n>\n";
    host.enable_item_state(chunk);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 3.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, root) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        (clip_id, root)
    };
    // Warm up: the first host-identity resolution rebuilds `ui_tracks` and reinstalls the derived
    // param cache, which would wipe injected values and make this test timing-dependent.
    pitch_bridge_target(&editor, &clip_id).expect("夹具的宿主身份必须可解析");
    // Retry: the fixture has no analysis baseline and the session actor reinstalls the param
    // entry every 100 ms, which can interrupt injection and look like "no original line".
    // Real analysis publishes the line, so this only avoids racing two threads.
    let mut result = serde_json::Value::Null;
    for _ in 0..3 {
        {
            let mut timeline = editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            timeline.ensure_params_for_root(&root);
            let params = timeline.params_by_root_track.get_mut(&root).unwrap();
            params.frame_period_ms = 5.0;
            params.pitch_orig = vec![60.0; 8];
            params.pitch_edit = vec![60.0; 8];
        }
        result = import_host_take_pitch(&editor, &json!({ "clipIds": [clip_id.clone()] })).unwrap();
        if result["framesWritten"].as_u64().unwrap_or(0) > 0 {
            break;
        }
    }
    assert!(
        result["framesWritten"].as_u64().unwrap() > 0,
        "导入必须真的写帧：{result}"
    );
    assert_eq!(
        host.item_state_chunk.borrow().as_str(),
        chunk,
        "导入不得改写宿主 take 的状态（包络原样保留）"
    );
    assert_eq!(
        host.item_value("D_PITCH"),
        Some(3.),
        "导入不得把宿主 Item 音高偏移归零"
    );
    document.close();
}

/// Fill is reversible: imported envelope values on frames with no original line must be
/// **skipped**, not written back. Export fills consonant offsets with neighbour values; without
/// skipping, an export -> import round trip would leave a transposed line on consonants the user
/// never drew. Two import paths guard with `pitch_orig > 0`: this command (per-frame check in
/// `commands.rs`) and the pending fallback (`pending_pitch_offset` in `schedule.rs`); this test
/// pins the former.
#[test]
fn importing_a_filled_envelope_leaves_unvoiced_frames_alone() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    // Constant +4 envelope: the shape after filling (no drop to 0 at consonants).
    let chunk = "<ITEM\nPOSITION 0\nLENGTH 0.00009070294784580499\nSEL 1\n\
                     IGUID {11111111-1111-1111-1111-111111111111}\n\
                     SOFFS 0\nPLAYRATE 1 1 0\nGUID {22222222-2222-2222-2222-222222222222}\n\
                     <SOURCE WAVE\nFILE \"ara://source\"\n>\n\
                     <PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\n\
                     DEFSHAPE 0 12 -1\nPT 0.00000000000000000 4.00000000000000000 0\n>\n>\n";
    host.enable_item_state(chunk);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 0.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, root) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        (clip_id, root)
    };
    // Warm up first: host-identity resolution rebuilds the timeline, flushing earlier clip
    // geometry and derived params.
    pitch_bridge_target(&editor, &clip_id).expect("夹具的宿主身份必须可解析");
    {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        // Write geometry after warm-up, or the rebuild restores the host `D_LENGTH` (4 samples,
        // 1 frame) and the test degrades to one frame.
        if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
            clip.start_sec = 0.0;
            clip.length_sec = 0.04; // 8 frames (5 ms each)
        }
        timeline.ensure_params_for_root(&root);
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.frame_period_ms = 5.0;
        // Frames 2..5 have no F0 (consonants); the rest are voiced. Edit line = original line.
        params.pitch_orig = vec![60.0, 60.0, 0.0, 0.0, 0.0, 60.0, 60.0, 60.0];
        params.pitch_edit = params.pitch_orig.clone();
    }

    // Retry: races the session actor for the same param entry (see the previous test),
    // which may also restore the clip geometry to one frame; both are injected again.
    let mut result = serde_json::Value::Null;
    for _ in 0..3 {
        {
            let mut timeline = editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
                clip.start_sec = 0.0;
                clip.length_sec = 0.04;
            }
            timeline.ensure_params_for_root(&root);
            let params = timeline.params_by_root_track.get_mut(&root).unwrap();
            params.frame_period_ms = 5.0;
            params.pitch_orig = vec![60.0, 60.0, 0.0, 0.0, 0.0, 60.0, 60.0, 60.0];
            params.pitch_edit = params.pitch_orig.clone();
        }
        result = import_host_take_pitch(&editor, &json!({ "clipIds": [clip_id.clone()] })).unwrap();
        if result["framesWritten"].as_u64() == Some(5)
            && result["framesSkipped"].as_u64() == Some(3)
        {
            break;
        }
    }
    assert_eq!(
        result["framesSkipped"].as_u64(),
        Some(3),
        "没有 F0 的帧必须被跳过，实际 {result}"
    );
    assert_eq!(
        result["framesWritten"].as_u64(),
        Some(5),
        "有声帧必须照常写入，实际 {result}"
    );
    document.close();
}

/// Batch scope: an id missing from the timeline must not fail the batch; strict mode must
/// error. Both behaviors need paired assertions.
#[test]
fn a_batch_skips_an_unknown_clip_id_but_a_single_clip_still_fails() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 2.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.frame_period_ms = 5.0;
        params.pitch_orig = vec![60.0; 8];
        params.pitch_edit = vec![60.0; 8];
        clip_id
    };

    // Order matters: the fixture writes `pitch_orig` into the derived cache and the command
    // refreshes the document (rebuilding the cache), so the call that must read the pitch goes
    // first; the strict call fails at collection and never reads the line.
    let result = import_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone(), "ghost-clip"], "tolerant": true }),
    )
    .expect("宽容模式不该因为一条片段失败");
    // Assert who was skipped, not how many frames were written (that depends on a thread race).
    assert_eq!(result["clips"].as_u64(), Some(2), "{result}");
    assert_eq!(result["unresolved"][0], "ghost-clip", "{result}");
    assert_eq!(
        result["unresolved"].as_array().map(|items| items.len()),
        Some(1),
        "{result}"
    );

    let strict = import_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone(), "ghost-clip"] }),
    );
    assert!(
        strict.is_err(),
        "严格模式必须报错而不是静默跳过：{strict:?}"
    );
    document.close();
}

/// A clip on the timeline with no host take bound (deleted by the host, or from another
/// instance) must be reported in `unresolved` in batch scope. Separate from the previous test:
/// that one hits "id not on timeline" at collection, this one "identity resolution fails".
#[test]
fn a_clip_without_a_host_take_is_reported_but_does_not_fail_the_batch() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 2.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        // Second clip: on the timeline, but no host take is bound to it.
        let mut ghost = timeline.clips[0].clone();
        ghost.id = "ghost-clip".into();
        timeline.clips.push(ghost);
        clip_id
    };

    let result = import_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone(), "ghost-clip"], "tolerant": true }),
    )
    .expect("一条解析不到宿主 take 的片段不该让整批失败");
    assert_eq!(result["clips"].as_u64(), Some(2), "{result}");
    assert_eq!(result["unresolved"][0], "ghost-clip", "{result}");
    assert_eq!(
        result["unresolved"].as_array().map(|items| items.len()),
        Some(1),
        "{result}"
    );
    document.close();
}

/// Batch import must not treat "no pitch on the take" as "pitch 0": import means
/// `pitch_edit = pitch_orig + take pitch`, which for no pitch resets the line to the original.
/// For one clip that is intended; for "all clips" it would erase every untouched pitch edit.
#[test]
fn a_batch_import_leaves_lines_alone_when_the_take_has_no_pitch() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    // `single_take_chunk` has no `<PITCHENV>` and `D_PITCH` is 0: the shape of most real clips.
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 0.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.frame_period_ms = 5.0;
        params.pitch_orig = vec![60.0; 8];
        // Two semitones the user drew: a reset to 60 would fail this assertion.
        params.pitch_edit = vec![62.0; 8];
        clip_id
    };

    let tolerant = import_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone()], "tolerant": true }),
    )
    .unwrap();
    assert_eq!(tolerant["framesWritten"].as_u64(), Some(0), "{tolerant}");
    assert_eq!(tolerant["clipsConverted"].as_u64(), Some(0), "{tolerant}");
    // The real criterion: without the guard the clip is processed normally (frames skipped for
    // lack of an original line) but is not in `unresolved`; being listed proves "no pitch" was
    // recognized and skipped.
    assert_eq!(tolerant["unresolved"][0], clip_id, "{tolerant}");
    document.close();
}

/// Batch export must not treat clips whose analysis has not landed as an all-zero curve: that
/// yields empty breakpoints, which delete the whole `<PITCHENV>`. The criterion is
/// `pitch_orig_key`, not "all zero", since an analysed clip with no pitch correctly writes an
/// empty envelope.
#[test]
fn a_batch_export_leaves_the_host_envelope_alone_until_analysis_lands() {
    let (model, owner, _id) = crate::test_support::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    let chunk = "<ITEM\nPOSITION 0\nLENGTH 0.00009070294784580499\nSEL 1\n\
                     IGUID {11111111-1111-1111-1111-111111111111}\n\
                     SOFFS 0\nPLAYRATE 1 1 0\nGUID {22222222-2222-2222-2222-222222222222}\n\
                     <SOURCE WAVE\nFILE \"ara://source\"\n>\n\
                     <PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\n\
                     DEFSHAPE 0 12 -1\nPT 0.00000000000000000 4.00000000000000000 0\n>\n>\n";
    host.enable_item_state(chunk);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 3.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        // Build the param line but leave `pitch_orig` empty: simulates unfinished analysis.
        timeline.ensure_params_for_root(&root);
        clip_id
    };

    let tolerant = export_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone()], "tolerant": true }),
    )
    .unwrap();
    assert_eq!(tolerant["clipsConverted"].as_u64(), Some(0), "{tolerant}");
    assert_eq!(tolerant["unresolved"][0], clip_id, "{tolerant}");
    assert_eq!(
        host.item_state_chunk.borrow().as_str(),
        chunk,
        "批量模式同样不得改动宿主 take"
    );
    assert_eq!(
        host.item_value("D_PITCH"),
        Some(3.),
        "没写成时连 D_PITCH 都不能归零"
    );
    document.close();
}
