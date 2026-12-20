use super::*;
use hifishifter_plugin_core::sync;

#[test]
fn ui_inventory_keeps_the_materialized_source_for_game_and_pitch() {
    let (model, owner, identity) = fixture();
    let document = model.session();
    let mock = crate::host::reaper::MockHost::new();
    mock.enable_writer();
    mock.enable_media();
    mock.clear_markers();
    mock.inventory_enabled.set(true);
    let mut track = Arc::new(mock.client()).ui_track(&|| true).unwrap();
    let mut item = track.items.remove(0);
    item.geometry.start_sec = 0.0;
    item.geometry.duration_sec = 4.0 / 44100.0;
    item.geometry.source_start_sec = 0.0;
    item.geometry.playback_rate = 1.0;
    item.takes[0].geometry = item.geometry.clone();
    let clip_id = format!("ara-item-{}", item.geometry.item_id);
    let take_id = item.geometry.take_id.clone();
    let key = (&*identity as *const u8) as u64;
    Arc::make_mut(
        &mut *document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems),
    )
    .insert(key, item.geometry.item_id.clone());
    document
        .clip_ids
        .lock_or_recover()
        .insert(key, clip_id.clone());
    // Deliberately no authorized_takes observation: the live PCM edge must
    // be sufficient, including the first inventory after reopening.
    {
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let timeline = timeline.as_mut().unwrap();
        timeline.tracks[0].id = track.id.clone();
        timeline.clips[0].id = clip_id;
        timeline.clips[0].track_id = track.id.clone();
        timeline.clips[0].takes[0].id = take_id.clone();
        timeline.clips[0].active_take_id = Some(take_id);
    }
    document.track_bindings.lock_or_recover().insert(
        track.id.clone(),
        vec![("modification".into(), "ara://source".into())],
    );
    track.items = vec![item];
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    let editor = owner.editor_session().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wait_for_source_files(&editor);
        let source = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips[0]
            .active_take()
            .source_path
            .clone()
            .unwrap();
        assert!(
            source.ends_with(".wav"),
            "inventory replaced the authorized PCM path: {source}"
        );
        assert_eq!(editor.check_source(&source), SourceCheck::Ready);
        // Stop the actor before calling directly: `refresh_ui_geometry` runs on the actor thread
        // only (the editor timeline is outside the document lock order, see `EditorTimelineLock`);
        // two threads running it would each hold one lock and wait for the other.
        editor.queue.send(Job::Close).unwrap();
        editor
            .worker
            .lock_or_recover()
            .take()
            .unwrap()
            .join()
            .unwrap();
        document.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
        editor.refresh_ui_geometry(&document, false);
        assert_eq!(
            editor
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips[0]
                .active_take()
                .source_path
                .as_deref(),
            Some(source.as_str())
        );
    }));
    document.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// An already open session whose only change is the GUI inventory generation still adopts
/// adds/removes on read, without reopening or racing a timer.
#[test]
fn inventory_only_read_refreshes_existing_editor_without_resetting_parameter_history() {
    let (model, owner, _) = fixture();
    let document = model.session();
    document.host_undo.pending.store(true, Ordering::Release);
    let editor = owner.editor_session().unwrap();
    // Pause the idle pump so the test checks the command's own cache early-return, not a
    // background refresh.
    editor.queue.send(Job::Close).unwrap();
    editor
        .worker
        .lock_or_recover()
        .take()
        .unwrap()
        .join()
        .unwrap();
    let loaded =
        super::super::super::commands::dispatch(&editor, "get_timeline_state", json!({})).unwrap();
    let root = loaded["tracks"][0]["id"].as_str().unwrap().to_owned();
    super::super::super::commands::dispatch(
        &editor,
        "set_param_frames",
        json!({"trackId":root,"param":"hifigan_tension",
        "startFrame":0,"values":[35.,45.],"checkpoint":true}),
    )
    .unwrap();
    let versions = document.editor_versions().unwrap();
    let history =
        super::super::super::commands::dispatch(&editor, "get_history_state", json!({})).unwrap();
    let selected = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .selected_clip_id
        .clone();
    let host = crate::host::MockHost::new();
    host.enable_writer();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let host_api = Arc::new(host.client());
    let mut track = host_api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    let item = track.items[0].clone();
    track.items.clear();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track.clone());
    document.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
    super::super::super::commands::dispatch(&editor, "get_timeline_state", json!({})).unwrap();
    track.items.push(item.clone());
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track.clone());
    document.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
    let added =
        super::super::super::commands::dispatch(&editor, "get_timeline_state", json!({})).unwrap();
    let id = format!("{}ara-item-{}", editor.namespace, item.geometry.item_id);
    assert!(
        added["clips"]
            .as_array()
            .unwrap()
            .iter()
            .any(|clip| clip["id"] == id),
        "当前UI应立刻看见新item"
    );
    assert_eq!(
        document.editor_versions().unwrap(),
        versions,
        "清单不伪造ARA/edit/scope代次"
    );
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .selected_clip_id,
        selected
    );
    track.items.clear();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    document.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
    let removed =
        super::super::super::commands::dispatch(&editor, "get_timeline_state", json!({})).unwrap();
    assert!(!removed["clips"]
        .as_array()
        .unwrap()
        .iter()
        .any(|clip| clip["id"] == id));
    assert_eq!(
        super::super::super::commands::dispatch(&editor, "get_history_state", json!({})).unwrap(),
        history
    );
    let params = super::super::super::commands::dispatch(
        &editor,
        "get_param_frames",
        json!({"trackId":root,"param":"hifigan_tension",
        "startFrame":0,"frameCount":2,"binary":false}),
    )
    .unwrap();
    assert_eq!(params["edit"], json!([35., 45.]));
    document.close();
}
/// An authorized waveform is kept while mute shows a placeholder; a take swap never reuses the
/// old picture.
#[test]
fn muted_display_keeps_authorized_waveform_without_reentering_audio_assignment() {
    let (model, owner, _) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let host = crate::host::MockHost::new();
    host.enable_writer();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let host_api = Arc::new(host.client());
    let mut track = host_api.ui_track(&|| true).unwrap();
    let mut audio = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let path = audio.source_path.clone().unwrap();
    audio.id = format!(
        "{}ara-item-{}",
        editor.namespace, track.items[0].geometry.item_id
    );
    audio.track_id = format!("{}{}", editor.namespace, track.id);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track.clone());
    let mut visible = TimelineState::default();
    visible.tracks.clear();
    visible.clips = vec![audio];
    editor.retain_display_waveforms(&mut visible, false);
    track.items[0].geometry.muted = true;
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track.clone());
    visible.clips.clear();
    document.present_host_inventory(&mut visible, &editor.namespace);
    editor.retain_display_waveforms(&mut visible, true);
    assert!(visible.clips[0].muted);
    assert_eq!(visible.clips[0].source_path.as_ref(), Some(&path));
    assert_eq!(editor.check_source(&path), SourceCheck::Ready);
    track.items[0].geometry.take_id = "different-take".into();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    visible.clips.clear();
    document.present_host_inventory(&mut visible, &editor.namespace);
    editor.retain_display_waveforms(&mut visible, true);
    assert!(visible.clips[0].source_path.is_none());
    document.close();
}
/// **Invariant: one inventory absence must not evict a display waveform; only three consecutive
/// complete absences do.** `ui_tracks` can be incomplete, and treating "not enumerated" as
/// deletion left a clip without cache or waveform after mute and un-mute.
#[test]
fn a_display_waveform_survives_a_short_inventory_gap() {
    let (model, owner, _) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let host = crate::host::MockHost::new();
    host.enable_writer();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let host_api = Arc::new(host.client());
    let track = host_api.ui_track(&|| true).unwrap();
    let mut audio = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    audio.id = format!(
        "{}ara-item-{}",
        editor.namespace, track.items[0].geometry.item_id
    );
    audio.track_id = format!("{}{}", editor.namespace, track.id);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track.clone());
    let mut visible = TimelineState::default();
    visible.tracks.clear();
    visible.clips = vec![audio.clone()];
    editor.retain_display_waveforms(&mut visible, false);
    assert_eq!(editor.display_waveforms.lock_or_recover().len(), 1);

    // The inventory is absent for a whole round (mute / authorization jitter).
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .clear();
    visible.clips[0].source_path = None;
    editor.retain_display_waveforms(&mut visible, true);
    assert_eq!(
        editor.display_waveforms.lock_or_recover().len(),
        1,
        "一次缺席不是删除证据"
    );
    assert!(
        visible.clips[0].source_path.is_some(),
        "缺席那一轮仍必须从缓存恢复出波形"
    );

    // Inventory absence is never deletion evidence, even over ten more rounds: the clip is still
    // on the timeline (`complete` means "the enumerator covered everything", not "non-empty").
    for _ in 0..10 {
        editor.retain_display_waveforms(&mut visible, true);
    }
    assert_eq!(
        editor.display_waveforms.lock_or_recover().len(),
        1,
        "只要 clip 还在时间线上，清单缺席就不得淘汰缓存"
    );

    // The real deletion criterion: the clip is no longer on the timeline.
    visible.clips.clear();
    for _ in 0..super::publish::WAVEFORM_MISS_ROUNDS {
        editor.retain_display_waveforms(&mut visible, true);
    }
    assert!(
        editor.display_waveforms.lock_or_recover().is_empty(),
        "clip 真的消失之后才淘汰"
    );
    document.close();
}

/// **Invariant: after cache eviction the waveform is recoverable from the PCM identity in
/// `edit_sources`.**
#[test]
fn an_evicted_display_waveform_is_restored_from_the_pcm_identity() {
    let (model, owner, _) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let host = crate::host::MockHost::new();
    host.enable_writer();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let host_api = Arc::new(host.client());
    let track = host_api.ui_track(&|| true).unwrap();
    let mut audio = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    audio.id = format!(
        "{}ara-item-{}",
        editor.namespace, track.items[0].geometry.item_id
    );
    audio.track_id = format!("{}{}", editor.namespace, track.id);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    let mut visible = TimelineState::default();
    visible.tracks.clear();
    visible.clips = vec![audio];
    editor.retain_display_waveforms(&mut visible, false);
    let path = visible.clips[0]
        .source_path
        .clone()
        .expect("fixture has audio");
    // The cache is cleared (simulating a session rebuild / eviction after three absences).
    editor.display_waveforms.lock_or_recover().clear();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .clear();
    visible.clips[0].source_path = None;
    // Second source: the document-level fact "where are this item's samples" (written by
    // `present_host_inventory`), independent of the display cache and of this round's enumeration.
    let guid = visible.clips[0]
        .id
        .strip_prefix(&format!("{}ara-item-", editor.namespace))
        .expect("synthetic clip carries a host item id")
        .to_owned();
    document.media_facts.lock_or_recover().insert(
        guid,
        crate::editor::media_identity::PcmFacts {
            source_id: path.clone(),
            sample_rate: 44100,
            channels: 2,
            frames: 44100,
            has_pcm: true,
        },
    );
    editor.retain_display_waveforms(&mut visible, true);
    assert!(
        visible.clips[0].source_path.is_some(),
        "缓存没了，但本实例手里有这条源的 PCM ⇒ 必须恢复"
    );
    document.close();
}

/// After both roots' source analyses are cached, switch back to another material and edit the
/// hidden root; no reload or original-line getter drives the apply.
#[test]
fn cached_other_track_pitch_applies_after_selection_without_reload_or_parameter_polling() {
    let (model, owners, _ids) = task34_world_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "cached-other-track".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let loaded = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    let roots = loaded["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let ca = loaded["clips"][0]["id"].as_str().unwrap();
    let began = Instant::now();
    loop {
        for root in &roots {
            call(
                &editor,
                &sink,
                &rx,
                2,
                "get_param_frames",
                json!({"trackId":root,"param":"pitch","startFrame":0,"frameCount":400,"binary":false}),
            );
        }
        if roots.iter().all(|root| {
            let host = root.strip_prefix(&editor.namespace).unwrap_or(root);
            editor
                .document()
                .is_some_and(|document| document.baseline_is_ready(host))
        }) {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
    let wait = |target| {
        let began = Instant::now();
        while editor.applied.load(Ordering::Acquire) < target {
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "{:?}",
                editor.error.lock_or_recover()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    call(
        &editor,
        &sink,
        &rx,
        3,
        "set_param_frames",
        json!({"trackId":roots[1],"param":"pitch","startFrame":0,"values":vec![64.;400],"checkpoint":true}),
    );
    wait(1);
    call(&editor, &sink, &rx, 4, "select_clip", json!({"clipId":ca}));
    call(
        &editor,
        &sink,
        &rx,
        5,
        "set_param_frames",
        json!({"trackId":roots[1],"param":"pitch","startFrame":0,"values":vec![67.;400],"checkpoint":true}),
    );
    wait(2);
    let restored = owners[1].encode_state().unwrap();
    let accepted = document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .params["b"]
        .pitch_edit[100];
    document.close();
    assert_eq!(accepted, 67.);
    assert!(!restored.is_empty());
}
