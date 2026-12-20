use super::*;
use hifishifter_plugin_core::sync;

/// A three-minute authorized PCM is frozen as a same-process Arc; the streaming analysis copy
/// is unaffected by the old 30 s gate or whole-source copies.
#[test]
fn long_host_source_loads_original_gui_through_shared_pcm_without_ipc_copy() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let seconds = 180.;
    let frames = 44100 * 180;
    let budget = hifishifter_plugin_core::budget::global_budget();
    let baseline = budget.used();
    let pcm = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.125; frames]],
        version: 1,
        _reservation: Some(budget.reserve(frames * 4).unwrap()),
    });
    document
        .sources
        .lock_or_recover()
        .insert("ara://source".into(), pcm.clone());
    document
        .edit_sources
        .lock_or_recover()
        .insert("ara://source".into(), pcm.clone());
    {
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let timeline = timeline.as_mut().unwrap();
        timeline.project_sec = seconds;
        for clip in &mut timeline.clips {
            clip.length_sec = seconds;
            clip.takes[0].source_end_sec = seconds;
            clip.normalize_takes();
        }
    }
    for region in document.regions.lock_or_recover().values_mut() {
        region.duration_in_modification_time = seconds;
        region.duration_in_playback_time = seconds;
    }
    let (snapshot, _, _) = document.workspace_snapshot().unwrap();
    assert!(Arc::ptr_eq(&snapshot.sources[0].1, &pcm));
    assert_eq!(
        budget.used(),
        baseline + frames * 4,
        "冻结不能复制一份整源PCM"
    );
    drop(snapshot);
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    assert_eq!(timeline.clips[0].length_sec, seconds);
    assert_eq!(timeline.clips[0].duration_frames(), Some(frames as u64));
    let path = timeline.clips[0].source_path().clone().unwrap();
    drop(timeline);
    use std::io::{Read, Seek};
    let mut wav = std::fs::File::open(path).unwrap();
    assert!(wav.metadata().unwrap().len() >= frames as u64 * 4);
    wav.seek(std::io::SeekFrom::End(-4)).unwrap();
    let mut tail = [0_u8; 4];
    wav.read_exact(&mut tail).unwrap();
    assert_eq!(f32::from_le_bytes(tail), 0.125);
    document.close();
    drop(pcm);
    assert_eq!(budget.used(), baseline);
}
/// With two three-minute tracks keeping the old ready snapshot, editing the other track still
/// updates atomically; the two outputs must not add up or cross tracks.
#[test]
fn two_long_tracks_update_atomically_with_old_ready_audio_inside_pcm_budget() {
    let (model, owners, ids) = workspace_fixture();
    let document = model.session();
    document.model_settled.store(false, Ordering::Release);
    let budget = hifishifter_plugin_core::budget::global_budget();
    let baseline = budget.used();
    let frames = 44100 * 180;
    let seconds = 180.;
    let source = |value| {
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![vec![value; frames]],
            version: 1,
            _reservation: Some(budget.reserve(frames * 4).unwrap()),
        })
    };
    let a = source(0.25);
    let b = source(0.5);
    {
        let _transaction = document
            .transaction
            .lock_or_recover_named(sync::DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let timeline = timeline.as_mut().unwrap();
        timeline.project_sec = seconds;
        for (index, clip) in timeline.clips.iter_mut().enumerate() {
            clip.length_sec = seconds;
            clip.takes[0].source_end_sec = seconds;
            clip.takes[0].source_path = Some(
                if index == 0 {
                    "ara://source"
                } else {
                    "ara://source-b"
                }
                .into(),
            );
            clip.normalize_takes();
        }
        for (index, id) in ids.iter().enumerate() {
            let key = (&**id as *const u8) as u64;
            let mut regions = document.regions.lock_or_recover();
            let region = regions.get_mut(&key).unwrap();
            region.duration_in_modification_time = seconds;
            region.duration_in_playback_time = seconds;
            if index == 1 {
                region.audio_source_persistent_id = "ara://source-b".into();
            }
        }
        document.track_bindings.lock_or_recover().insert(
            "b".into(),
            vec![("modification-b".into(), "ara://source-b".into())],
        );
        for sources in [&document.sources, &document.edit_sources] {
            let mut sources = sources.lock_or_recover();
            sources.insert("ara://source".into(), a.clone());
            sources.insert("ara://source-b".into(), b.clone());
        }
        document.revision.fetch_add(1, Ordering::AcqRel);
        document.render_epoch.fetch_add(1, Ordering::AcqRel);
        document.model_settled.store(true, Ordering::Release);
    }
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "long-multitrack".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let loaded = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    wait_for_source_files(&editor);
    let wait = |generation| {
        let began = Instant::now();
        loop {
            let pending = editor.state()["pending"].as_bool().unwrap();
            if !pending && editor.applied.load(Ordering::Acquire) >= generation {
                break;
            }
            assert!(
                began.elapsed() < Duration::from_secs(30),
                "{:?}",
                editor.state()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(0);
    let check = |index: usize, rate: usize, value: f32| {
        let mut left = [9_f32; 513];
        let mut right = [9_f32; 513];
        let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut bus = crate::audio_abi::AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: planes.as_mut_ptr(),
        };
        // SAFETY: both 513-frame planes are alive; the tail 511 frames are read per track and
        // the remaining 2 frames must be zero-filled.
        let copied = unsafe {
            owners[index].snapshots[usize::from(rate == 48000)].copy_block(
                (rate * 180 - 511) as i64,
                rate as u32,
                &mut crate::audio_abi::output_bus(&mut bus),
                513,
            )
        };
        assert!(
            copied,
            "track={index} rate={rate} snapshot={:?} state={:?}",
            owners[index].snapshots[usize::from(rate == 48000)].diagnose(&[]),
            editor.state()
        );
        assert_eq!(
            &left[..511],
            &[value; 511],
            "index={index} rate={rate} value={value}"
        );
        assert_eq!(right, left);
        assert_eq!(&left[511..], &[0.; 2]);
    };
    for rate in [44100, 48000] {
        check(0, rate, 0.25);
        check(1, rate, 0.5);
    }
    call(
        &editor,
        &sink,
        &rx,
        2,
        "set_track_state",
        json!({"trackId":loaded["tracks"][1]["id"],"volume":0.5}),
    );
    wait(1);
    for rate in [44100, 48000] {
        check(0, rate, 0.25);
        check(1, rate, 0.5);
    }
    for owner in &owners {
        for publisher in &owner.snapshots {
            publisher.collect_retired();
        }
    }
    // Render one rate only: both publishers share one PCM, budgeted at the 44100 tier.
    let ready_bytes = 44100 * 180 * 4 * 2;
    // The interleaved view of the source is also budgeted once: a whole-source copy held by the
    // **document** (see `render::interleaved`); it used to be copied per render (N instances
    // held N copies, the cause of `render PCM budget exceeded`) and is now one permanent copy,
    // which must be visible in the readout.
    let interleaved_bytes = frames * 4 * 2;
    // Curves no longer take this budget: they exist only as `ParamAuthority` runs, whose
    // budget is the kernel's own cap.
    let curve_bytes = 0_usize;
    assert_eq!(
        budget.used() - baseline,
        frames * 4 * 2 + interleaved_bytes + ready_bytes + curve_bytes
    );
    assert_eq!(editor.state()["error"], Value::Null);
    eprintln!("two-long-tracks seconds=180 tracks=2 ready_bytes={ready_bytes} curve_bytes={curve_bytes} accounted_peak={} hard_limit={} automatic_other_track=true",budget.peak(),budget.limit());
    document.close();
    drop(a);
    drop(b);
    // Wait for the baseline before asserting: render-thread retirement is asynchronous
    // (`collect_retired` only collects what was put down); only non-convergence is a leak.
    let deadline = Instant::now() + PROJECTION_CATCH_UP;
    while budget.used() != baseline && Instant::now() < deadline {
        for owner in &owners {
            for publisher in &owner.snapshots {
                publisher.collect_retired();
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(budget.used(), baseline);
}
/// Wait for the analysis file mtime to settle: a background thread may still be writing, and
/// sampling too early would misjudge "reuse" as "rewrite".
fn wait_for_stable_mtime(
    path: &std::path::Path,
    timeout: std::time::Duration,
) -> std::time::SystemTime {
    let deadline = std::time::Instant::now() + timeout;
    let mut last = std::fs::metadata(path).unwrap().modified().unwrap();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let next = std::fs::metadata(path).unwrap().modified().unwrap();
        if next == last {
            return next;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "analysis file never stabilized: {}",
            path.display()
        );
        last = next;
    }
}

/// A host move without a local stroke must also re-prepare; a full cache hit sends no
/// `ClipPitchReady`, so it must not be silently missed.
#[test]
fn host_move_without_local_generation_reapplies_and_reuses_analysis_file() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let before_path = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .source_path()
        .clone()
        .unwrap();
    let modified = wait_for_stable_mtime(
        std::path::Path::new(&before_path),
        std::time::Duration::from_secs(10),
    );
    {
        let _transaction = document
            .transaction
            .lock_or_recover_named(sync::DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let timeline = timeline.as_mut().unwrap();
        timeline.clips[0].start_sec = 1.;
        timeline.project_sec = 2.;
        for region in document.regions.lock_or_recover().values_mut() {
            region.start_in_playback_time = 1.;
        }
        document.revision.fetch_add(1, Ordering::AcqRel);
        document.render_epoch.fetch_add(1, Ordering::AcqRel);
    }
    let mut left = [0_f32; 4];
    let mut right = [0_f32; 4];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let began = Instant::now();
    loop {
        unsafe {
            owner.snapshots[0].copy_block(
                44100,
                44100,
                &mut crate::audio_abi::output_bus(&mut bus),
                4,
            );
        }
        if left == [0.1, 0.2, 0.3, 0.4] {
            break;
        }
        // A loaded CI runner can take well over five seconds for the
        // re-analysis to publish new PCM.  Use the shared actor deadline:
        // the invariant is that the moved clip eventually re-applies using
        // the same analysis file, not how fast the scheduler gets there.
        assert!(
            began.elapsed() < ACTOR_REPLY_TIMEOUT,
            "{:?}",
            editor.state()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let after_path = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .source_path()
        .clone()
        .unwrap();
    assert_eq!(after_path, before_path);
    assert_eq!(
        std::fs::metadata(after_path).unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(editor.generation.load(Ordering::Acquire), 0);
    document.close();
}
/// When PCM arrives late while edit/model/scope are unchanged, the current window still gets its
/// waveform, keeping selection and parameter history.
#[test]
fn late_host_pcm_refreshes_existing_editor_without_model_change() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let root = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    super::super::super::commands::dispatch(
        &editor,
        "set_track_state",
        json!({"trackId":root,"volume":0.5}),
    )
    .unwrap();
    let versions = document.editor_versions().unwrap();
    let selected = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .selected_clip_id
        .clone();
    let history = editor.history.lock_or_recover().position;
    assert!(history > 0);
    {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline.clips[0].set_source_path(None);
        for take in &mut timeline.clips[0].takes {
            take.source_path = None;
        }
    }
    document.publish_source_pcm(
        "ara://source".into(),
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![vec![0.4, 0.3, 0.2, 0.1]],
            version: 0,
            _reservation: None,
        }),
    );
    assert_eq!(document.editor_versions().unwrap(), versions);
    editor.refresh_host();
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let clip = &timeline.clips[0];
    let path = clip
        .source_path()
        .as_ref()
        .expect("late PCM must fill the visible clip");
    assert!(std::path::Path::new(path).is_file());
    assert_eq!(clip.takes[0].source_path.as_ref(), Some(path));
    assert_eq!(timeline.selected_clip_id, selected);
    assert_eq!(timeline.tracks[0].volume, 0.5);
    drop(timeline);
    assert_eq!(editor.history.lock_or_recover().position, history);
    document.close();
}
