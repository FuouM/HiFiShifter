use super::*;

/// A 0.1 s clip + a stereo source of chosen length (source-window test fixture).
fn shared_view_fixture(source_frames: usize) -> RenderInput {
    windowed_fixture(source_frames, 0.0, 0.0)
}

/// Same, but the clip sits at timeline `clip_start_sec` and consumes the source from
/// `source_start_sec`; only a clip in the middle of the source separates "window = whole source"
/// from "window = this slice".
fn windowed_fixture(
    source_frames: usize,
    clip_start_sec: f64,
    source_start_sec: f64,
) -> RenderInput {
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "t", "name": "t", "order": 0}],
        "clips": [{
            "id": "c", "track_id": "t", "name": "c",
            "start_sec": clip_start_sec, "length_sec": 0.1,
            "takes": [{
                "id": "k", "name": "k", "source_path": "source",
                "source_start_sec": source_start_sec,
                "source_end_sec": source_start_sec + 0.1
            }]
        }],
        "bpm": 120.0, "project_sec": clip_start_sec + 1.0
    }))
    .unwrap();
    timeline.clips[0].normalize_takes();
    let source = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.25; source_frames], vec![0.25; source_frames]],
        version: 5,
        _reservation: None,
    });
    RenderInput {
        timeline: Some(timeline),
        regions: vec![AraPlaybackRegion {
            audio_source_persistent_id: "source".into(),
            duration_in_modification_time: 0.1,
            duration_in_playback_time: 0.1,
            ..Default::default()
        }],
        sources: HashMap::from([("source".into(), source)]),
        project_sample_rate: Some(44100.0),
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    }
}

/// Invariant I2: N renderers rendering the same window of one source concurrently share a single
/// copy (the old per-render whole-source copy blew the 4 GiB budget with 52 instances).
/// Three criteria: only **one** window in the cache; its bytes equal what the clip reads, not the
/// whole source; and after concurrent renders it is still the **same allocation** (`Arc::ptr_eq`).
#[test]
fn n_renderers_share_one_source_window_and_the_budget_stays_bounded() {
    const SOURCE_FRAMES: usize = 441_000; // 10 s stereo ~ 3.4 MiB
    const RENDERERS: usize = 8;
    // Fixture: 0.1 s @44.1k => 4410 frames; `ceil` adds at most one frame.
    const WINDOW_FRAMES_MAX: usize = 4_411;
    let cache = super::super::interleaved::InterleavedCache::default();
    let input = shared_view_fixture(SOURCE_FRAMES);
    let whole_source_bytes = SOURCE_FRAMES * 2 * 4;
    let before = cache
        .view("source", input.sources.get("source").unwrap(), 0..4_410)
        .unwrap();
    assert_eq!(before.total_frames, SOURCE_FRAMES, "窗口仍要记住媒体总长");
    assert_eq!(before.origin_frame, 0);
    assert_eq!(
        before.samples.len(),
        4_410 * 2,
        "交错窗口只该装下这一段的样本"
    );
    assert_eq!(cache.readout().0, 1, "每份源只能有一条交错窗口");
    // Not the global budget counter: it is process-wide and parallel tests reserve and release at
    // any time. Compare structure instead (window length, entry count, same allocation).
    // "A render does not bill the source" is pinned by
    // `the_render_estimate_is_independent_of_the_source_length`.

    // Concurrent renders: each renderer only borrows the `Arc`, no window copy.
    let snapshots = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..RENDERERS {
            let input = shared_view_fixture(SOURCE_FRAMES);
            let cache = &cache;
            let snapshots = &snapshots;
            scope.spawn(move || {
                let outcome = input
                    .render_with_progress_and_cache(
                        Arc::new(AtomicBool::new(false)),
                        None,
                        Some(cache),
                    )
                    .expect("并发渲染必须成功");
                snapshots.lock().unwrap().extend(outcome.into_snapshots());
            });
        }
    });
    let (views, window_bytes) = cache.readout();
    assert_eq!(views, 1, "并发渲染不得再建第二条窗口");
    assert!(
        window_bytes <= WINDOW_FRAMES_MAX * 2 * 4,
        "窗口只该覆盖 clip 读到的那 0.1 s，实际 {window_bytes} 字节"
    );
    assert!(
        window_bytes < whole_source_bytes,
        "窗口必须比整份源小一个数量级：window={window_bytes} whole={whole_source_bytes}"
    );
    let held = snapshots.lock().unwrap().len();
    assert!(
        held >= RENDERERS,
        "每个 renderer 都必须产出快照，实际 {held}"
    );
    // Pin the same allocation: entry count 1 could also come from "rebuild and replace" (8
    // renderers each copying the whole source), the very fault this invariant blocks.
    let after = cache
        .view("source", input.sources.get("source").unwrap(), 0..4_410)
        .unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&before.samples, &after.samples),
        "并发渲染之后窗口必须还是同一份分配，而不是重建后再替换"
    );
    drop(snapshots);
}

/// WP-2b core criterion: the window covers only the stretch this round really reads, and starts in
/// the source domain. A 0.1 s clip at source 5.0 s of 10 s material needs a window at
/// at frame 220 500 (5 s @44.1k), not 0; a wrong start does not error, it merely makes "fetch the
/// whole source" look like success.
#[test]
fn the_source_window_covers_only_the_frames_this_round_reads() {
    const SOURCE_FRAMES: usize = 441_000;
    let input = windowed_fixture(SOURCE_FRAMES, 5.0, 5.0);
    let timeline = input.timeline.as_ref().unwrap();
    let pcm = input.sources.get("source").unwrap();
    let want =
        source_frame_window(timeline, "source", pcm, (0.0, 6.0)).expect("这一轮有 clip 要读这条源");
    assert_eq!(want.start, 220_500, "窗口起点必须是 5 s 处，而不是媒体起点");
    assert!(
        (4_410..=4_411).contains(&want.len()),
        "窗口长度只该是 0.1 s（含 ceil 取整余量），实际 {}",
        want.len()
    );
    assert!(
        want.len() * 2 * 4 * 50 < SOURCE_FRAMES * 2 * 4,
        "窗口必须比整份源小两个数量级"
    );
    // No clip references it => no window (the kernel does not read it on the same criterion).
    assert!(
        source_frame_window(timeline, "other-source", pcm, (0.0, 6.0)).is_none(),
        "没人读的源不该进输入表"
    );
}

/// A looping source's window is decided by wrap-around: not crossing the media end => a plain
/// range; crossing => the whole media. The only shape where windowing may degrade to the whole
/// source, and the degradation must be explainable (consumption >= media length, or a wrapped
/// frame set that is not one range).
#[test]
fn a_loop_clip_asks_for_the_whole_media_only_when_it_wraps() {
    const SOURCE_FRAMES: usize = 44_100; // 1 s @44.1k
    let mut input = windowed_fixture(SOURCE_FRAMES, 0.0, 0.0);
    let timeline = input.timeline.as_mut().unwrap();
    let clip = &mut timeline.clips[0];
    clip.set_loop_enabled(true);
    clip.length_sec = 0.1;
    clip.set_source_start_sec(0.2); // 0.2 s + 0.1 s = 0.3 s, no wrap past the end
    let pcm = input.sources.get("source").unwrap();
    let want = source_frame_window(timeline, "source", pcm, (0.0, 1.0)).unwrap();
    assert_eq!(want.start, 8_820, "0.2 s 处的回绕锚点");
    assert_eq!(want.len(), 4_410, "0.1 s 的消费量，没有跨媒体末端");
    // Push the anchor to the end: after wrapping the frames are [a, D) U [0, b), not one range.
    let clip = &mut timeline.clips[0];
    clip.set_source_start_sec(0.95);
    let pcm = input.sources.get("source").unwrap();
    let want = source_frame_window(timeline, "source", pcm, (0.0, 1.0)).unwrap();
    assert_eq!(want, 0..SOURCE_FRAMES, "跨末端时必须退化成整份媒体");
}

/// Invariant: `estimate_bytes` does not count the source in a single render. `plan_render_window`
/// compares it with the real `required`; the old estimate multiplied the source by the span while
/// real billing was the constant whole source (about 340x underestimated), so "whole span fits"
/// was always true and the window fallback never fired.
#[test]
fn the_render_estimate_is_independent_of_the_source_length() {
    let short = shared_view_fixture(4_410).estimate_bytes(0.1);
    let long = shared_view_fixture(4_410_000).estimate_bytes(0.1);
    assert_eq!(
        short, long,
        "源的长度不得进入单次渲染的估算：交错视图由文档级缓存记过一次账"
    );
    assert!(short > 0, "空估算会让窗口回退永远认为「装得下」");
}

/// Runs one render and returns only the **blocks**: these cases check rendered content, while
/// "is there content" is expressed by `RenderOutcome` and pinned by dedicated cases.
fn blocks(input: &RenderInput, cancel: Arc<AtomicBool>) -> Vec<Arc<PlaybackSnapshot>> {
    input.render(cancel).expect("render").into_snapshots()
}

/// A source differing only in coverage information (other fields irrelevant).
fn source_with_coverage(covered: Vec<std::ops::Range<usize>>) -> Arc<SourcePcm> {
    Arc::new(SourcePcm {
        sample_rate: 48_000,
        planes: vec![vec![0.5; 96_000], vec![0.5; 96_000]],
        version: 1,
        covered,
        _reservation: None,
    })
}

/// A forward, non-looping, single-source clip.
fn plain_clip() -> hifishifter_kernel::state::TimelineState {
    let mut timeline: hifishifter_kernel::state::TimelineState =
        serde_json::from_value(serde_json::json!({
            "tracks": [{"id": "t", "name": "t", "order": 0}],
            "clips": [{
                "id": "c", "track_id": "t", "name": "c",
                "start_sec": 0.0, "length_sec": 2.0,
                "takes": [{
                    "id": "k", "source_path": "src",
                    "source_start_sec": 0.0, "source_end_sec": 2.0, "playback_rate": 1.0
                }]
            }],
            "bpm": 120.0, "project_sec": 2.0
        }))
        .unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    timeline
}

/// The processed snapshot must report holes ("we did not record") honestly. Root-cause regression
/// of the click: `raw_tape` always carried coverage but the processed result never did (it reads
/// `Tape::concat_planes()`, where holes are digital zeros), so playback output them as recorded
/// silence with a hard cut on both sides.
#[test]
fn the_published_snapshot_marks_the_hole() {
    let timeline = plain_clip();
    let mut sources: HashMap<String, Arc<SourcePcm>> = HashMap::new();
    // Source frames 48000..50000 (2000 frames) are a bridged hole.
    sources.insert(
        "src".into(),
        source_with_coverage(vec![0..48_000, 50_000..96_000]),
    );
    let covered = snapshot_covered(&timeline, &sources, 0.0, 2.0, 48_000);
    assert_eq!(
        covered,
        vec![0..48_000, 50_000..96_000],
        "the hole must survive into the published coverage"
    );
}

/// Sources without coverage info (ARA path) and "fully covered" both degrade to an empty table
/// (= "all ours", as before); a full table would add a spurious boundary to `edge_gain` and an
/// unwanted fade on the ARA path.
#[test]
fn a_source_without_coverage_stays_fully_ours() {
    let timeline = plain_clip();
    let mut sources: HashMap<String, Arc<SourcePcm>> = HashMap::new();
    sources.insert("src".into(), source_with_coverage(Vec::new()));
    assert!(snapshot_covered(&timeline, &sources, 0.0, 2.0, 48_000).is_empty());
}

/// Coverage ranges must be sorted and merged (segments may overlap, order not guaranteed):
/// `is_covered` binary searches, and a non-ascending table swaps "has source"/"no source".
#[test]
fn overlapping_clips_yield_one_sorted_coverage_table() {
    let mut timeline = plain_clip();
    // The second clip overlaps the previous one and is listed after it (earlier in time).
    let mut second = timeline.clips[0].clone();
    second.id = "c2".into();
    second.start_sec = 1.0;
    second.length_sec = 0.5;
    second.takes[0].source_start_sec = 0.0;
    second.takes[0].source_end_sec = 0.5;
    second.normalize_takes();
    timeline.clips.push(second);
    let mut sources: HashMap<String, Arc<SourcePcm>> = HashMap::new();
    sources.insert(
        "src".into(),
        source_with_coverage(vec![0..24_000, 26_000..48_000]),
    );
    let covered = snapshot_covered(&timeline, &sources, 0.0, 2.0, 48_000);
    assert!(
        covered.windows(2).all(|pair| pair[0].end <= pair[1].start),
        "the table must stay sorted and disjoint: {covered:?}"
    );
}
/// Reads the real process high-water mark through the verified windows crate typed API, not PCM
/// quota posing as RSS.
#[cfg(windows)]
fn process_memory_profile() -> (usize, usize, usize) {
    use windows::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let bytes = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: bytes,
        ..Default::default()
    };
    // SAFETY: the current-process pseudo handle is valid; the typed struct is owned by this call
    // and its size matches the official binding exactly.
    assert!(
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, bytes) }.as_bool()
    );
    (
        counters.WorkingSetSize,
        counters.PeakWorkingSetSize,
        counters.PeakPagefileUsage,
    )
}
/// HiFiGAN chunking and whole-span HNSEP diagnostics for a normal three-minute source; run
/// explicitly only, not a substitute for REAPER GUI acceptance.
#[test]
#[ignore = "真实CPU三分钟HiFiGAN/HNSEP及进程内存诊断：显式运行"]
fn real_three_minute_hifigan_hnsep_prepares_complete_pcm_and_reuses_warm_cache() {
    hifishifter_kernel::vocoder_ort_session::set_runtime_ep_override(Some("cpu".into()));
    crate::editor::resources::initialize_models();
    hifishifter_kernel::hnsep_onnx::clear_separation_cache();
    hifishifter_kernel::renderer::hifigan::clear_chunk_cache();
    let seconds = 180.;
    let frames = 44100 * 180;
    let budget = hifishifter_plugin_core::budget::global_budget();
    let baseline = budget.used();
    let reservation = budget.reserve(frames * 4).unwrap();
    let samples = (0..frames)
        .map(|index| {
            let phase = 2. * std::f64::consts::PI * 220. * index as f64 / 44100.;
            (1..=8)
                .map(|harmonic| 0.12 / harmonic as f64 * (phase * harmonic as f64).sin())
                .sum::<f64>() as f32
        })
        .collect();
    let source = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![samples],
        version: 1,
        _reservation: Some(reservation),
    });
    let mut timeline:TimelineState=serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"track","name":"Long HifiGAN","order":0,"pitch_analysis_algo":"nsf_hifigan_onnx","compose_enabled":true}],
            "bpm":120,"project_sec":seconds,"clips":[{"id":"clip","name":"Long HifiGAN","track_id":"track","start_sec":0,"length_sec":seconds,
                "takes":[{"id":"take","source_path":"source","source_start_sec":0,"source_end_sec":seconds}]}]
        })).unwrap();
    timeline.clips[0].normalize_takes();
    let params = hifishifter_kernel::state::TrackParamsState {
        frame_period_ms: 5.,
        pitch_orig: vec![57.; 36001],
        pitch_edit: vec![60.; 36001],
        pitch_edit_user_modified: true,
        extra_params: HashMap::from([("breath_enabled".into(), 1.)]),
        ..Default::default()
    };
    timeline
        .params_by_root_track
        .insert("track".into(), params.clone());
    let input = RenderInput {
        timeline: Some(timeline),
        regions: vec![AraPlaybackRegion {
            audio_source_persistent_id: "source".into(),
            duration_in_modification_time: seconds,
            duration_in_playback_time: seconds,
            ..Default::default()
        }],
        sources: HashMap::from([("source".into(), source.clone())]),
        project_sample_rate: None,
        clip_parameters: BTreeMap::from([("clip".into(), params)]),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let neural_before = hifishifter_kernel::nsf_hifigan_onnx::inference_runs();
    let separation_before = hifishifter_kernel::hnsep_onnx::separation_cache_stats().1;
    let began = std::time::Instant::now();
    let cold = blocks(&input, Arc::new(AtomicBool::new(false)));
    let cold_ms = began.elapsed().as_millis();
    let cold_neural = hifishifter_kernel::nsf_hifigan_onnx::inference_runs();
    let cold_separation = hifishifter_kernel::hnsep_onnx::separation_cache_stats().1;
    assert!(
        cold_neural - neural_before > 1,
        "三分钟必须实际走多个神经批次，不能只返回缓存元数据"
    );
    assert_eq!(
        cold_separation - separation_before,
        1,
        "HNSEP仍整段一次，不分块"
    );
    // Round 3: render only one native rate (44.1k); both publishers share one buffer.
    assert_eq!(cold.len(), 2);
    assert!(Arc::ptr_eq(&cold[0], &cold[1]), "两档必须共享同一份 PCM");
    let rate = 44100usize;
    {
        let snapshot = &cold[0];
        assert_eq!(snapshot.sample_rate, 44100);
        assert_eq!(snapshot.left.len(), rate * 180);
        assert_eq!(snapshot.right.len(), rate * 180);
        assert!(snapshot.left.iter().all(|sample| sample.is_finite()));
        for start in [0, rate * 90, rate * 179] {
            let rms = (snapshot.left[start..start + rate]
                .iter()
                .map(|sample| (*sample as f64).powi(2))
                .sum::<f64>()
                / rate as f64)
                .sqrt();
            assert!(
                rms > 0.01,
                "源中部/末尾不能是静音占位，start={start} rms={rms}"
            );
        }
    }
    let began = std::time::Instant::now();
    let warm = blocks(&input, Arc::new(AtomicBool::new(false)));
    let warm_ms = began.elapsed().as_millis();
    assert_eq!(
        hifishifter_kernel::nsf_hifigan_onnx::inference_runs(),
        cold_neural
    );
    assert_eq!(
        hifishifter_kernel::hnsep_onnx::separation_cache_stats().1,
        cold_separation
    );
    assert_eq!(cold[0].left, warm[0].left);
    assert_eq!(cold[0].right, warm[0].right);
    #[cfg(windows)]
    {
        let (working, peak, commit) = process_memory_profile();
        eprintln!("LONG_HIFIGAN seconds=180 cold_ms={cold_ms} warm_ms={warm_ms} neural_runs={} HNSEP_runs=1 warm_extra_runs=0 accounted_peak={} working_set={working} peak_working_set={peak} peak_commit={commit}",cold_neural-neural_before,budget.peak());
    }
    drop(cold);
    drop(warm);
    drop(input);
    drop(source);
    assert_eq!(budget.used(), baseline);
}
/// Another track using HiFiGAN must not change this renderer's native-rate path; its solo still
/// participates by whole-project state.
#[test]
fn unrelated_hifigan_track_does_not_change_this_renderers_rate_path() {
    let seconds = 0.05;
    let mut timeline:TimelineState=serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"track","name":"A","order":0,"pitch_analysis_algo":"none"}],"bpm":120,"project_sec":seconds,
            "clips":[{"id":"clip","name":"A","track_id":"track","start_sec":0,"length_sec":seconds,
                "takes":[{"id":"take","source_path":"source","source_start_sec":0,"source_end_sec":seconds}]}]
        })).unwrap();
    timeline.clips[0].normalize_takes();
    let source = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![(0..2205)
            .map(|index| ((index * 113) % 257) as f32 / 512.)
            .collect()],
        version: 0,
        _reservation: None,
    });
    let mut input = RenderInput {
        timeline: Some(timeline),
        regions: vec![AraPlaybackRegion {
            audio_source_persistent_id: "source".into(),
            duration_in_modification_time: seconds,
            duration_in_playback_time: seconds,
            ..Default::default()
        }],
        sources: HashMap::from([("source".into(), source)]),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let before = blocks(&input, Arc::new(AtomicBool::new(false)));
    let mut other = input.timeline.as_ref().unwrap().tracks[0].clone();
    other.id = "unrelated".into();
    other.order = 1;
    other.pitch_analysis_algo = hifishifter_kernel::state::PitchAnalysisAlgo::NsfHifiganOnnx;
    input.timeline.as_mut().unwrap().tracks.push(other);
    let after = blocks(&input, Arc::new(AtomicBool::new(false)));
    for (before, after) in before.iter().zip(&after) {
        assert_eq!(before.left, after.left);
        assert_eq!(before.right, after.right);
    }
    input.timeline.as_mut().unwrap().tracks[1].solo = true;
    let solo = blocks(&input, Arc::new(AtomicBool::new(false)));
    assert!(solo
        .iter()
        .all(|snapshot| snapshot.left.iter().all(|value| *value == 0.)));
}
/// A three-minute ordinary vocal is fully ready (tail included) after the authorized
/// kernel/single-native-rate snapshot; memory is pre-flighted against the fixed global budget.
#[test]
fn three_minute_host_clip_prepares_the_shared_rate_and_the_last_block_within_budget() {
    let frames = 44100 * 180;
    let seconds = 180.;
    let budget = hifishifter_plugin_core::budget::global_budget();
    let baseline = budget.used();
    let source = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.25; frames]],
        version: 1,
        _reservation: Some(budget.reserve(frames * 4).unwrap()),
    });
    let mut timeline:TimelineState=serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"track","name":"Long voice","order":0,"pitch_analysis_algo":"none"}],"bpm":120,"project_sec":seconds,
            "clips":[{"id":"clip","name":"Long voice","track_id":"track","start_sec":0,"length_sec":seconds,
                "takes":[{"id":"take","source_path":"source","source_start_sec":0,"source_end_sec":seconds}]}]
        })).unwrap();
    timeline.clips[0].normalize_takes();
    let input = RenderInput {
        timeline: Some(timeline),
        regions: vec![AraPlaybackRegion {
            audio_source_persistent_id: "source".into(),
            duration_in_modification_time: seconds,
            duration_in_playback_time: seconds,
            ..Default::default()
        }],
        sources: HashMap::from([("source".into(), source.clone())]),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let snapshots = blocks(&input, Arc::new(AtomicBool::new(false)));
    // One tier only: both publishers share one PCM (see `native_sample_rate`); without a project
    // rate 44100 is used, so the span is 44100 * 180 frames and no second tier is billed.
    assert_eq!(snapshots.len(), 2);
    assert!(Arc::ptr_eq(&snapshots[0], &snapshots[1]));
    let snapshot = &snapshots[0];
    assert_eq!(snapshot.sample_rate, 44100);
    assert_eq!(snapshot.left.len(), 44100 * 180);
    // Mono source: the right plane is dropped by `compact_mono` (empty = read the left plane).
    assert!(snapshot.right.is_empty());
    assert!(snapshot
        .left
        .iter()
        .all(|sample| (*sample - 0.25).abs() < 1e-6));
    // One source PCM + one snapshot; the snapshot is merged to a single plane by `compact_mono`.
    let accounted = budget.used() - baseline;
    assert_eq!(accounted, frames * 4 * 2);
    eprintln!(
        "long-host seconds=180 source_bytes={} ready_bytes={} accounted_peak={} hard_limit={}",
        frames * 4,
        accounted - frames * 4,
        budget.peak(),
        budget.limit()
    );
    let mut left = [0_f32; 513];
    let mut right = [0_f32; 513];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let publisher = super::super::snapshot::SnapshotPublisher::default();
    let mut snapshots = snapshots;
    publisher.publish_shared(snapshots.pop().unwrap()).unwrap();
    assert!(unsafe {
        publisher.copy_block(
            (48000 * 180 - 511) as i64,
            48000,
            &mut crate::audio_abi::output_bus(&mut bus),
            513,
        )
    });
    assert_eq!(&left[..511], &[0.25; 511]);
    assert_eq!(&right[..511], &[0.25; 511]);
    assert_eq!(&left[511..], &[0.; 2]);
    assert!(unsafe {
        publisher.copy_block(0, 48000, &mut crate::audio_abi::output_bus(&mut bus), 513)
    });
    assert_eq!(left, [0.25; 513]);
    drop(publisher);
    drop(snapshots);
    drop(input);
    drop(source);
    assert_eq!(budget.used(), baseline);
}
/// A huge span must fail the budget explicitly before any synthesis, never widen the budget or
/// zero-fill. 20 000 s because the budget adapts to physical memory (capped at 4 GiB), so it must
/// exceed **any** limit (a 5.5 h sparse project is about 17 GB).
#[test]
fn sparse_huge_span_is_rejected_before_any_large_render_allocation() {
    let mut timeline:TimelineState=serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"track","name":"Sparse voice","order":0,"pitch_analysis_algo":"none"}],"bpm":120,"project_sec":20001,
            "clips":[{"id":"a","name":"A","track_id":"track","start_sec":0,"length_sec":1,"takes":[{"id":"ta","source_path":"source","source_end_sec":1}]},
                {"id":"b","name":"B","track_id":"track","start_sec":20000,"length_sec":1,"takes":[{"id":"tb","source_path":"source","source_end_sec":1}]}]
        })).unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    let source = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.25; 44100]],
        version: 1,
        _reservation: None,
    });
    let region = |start| AraPlaybackRegion {
        audio_source_persistent_id: "source".into(),
        start_in_playback_time: start,
        duration_in_modification_time: 1.,
        duration_in_playback_time: 1.,
        ..Default::default()
    };
    let input = RenderInput {
        timeline: Some(timeline),
        regions: vec![region(0.), region(20_000.)],
        sources: HashMap::from([("source".into(), source)]),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let budget = hifishifter_plugin_core::budget::global_budget();
    let baseline = budget.used();
    let error = match input.render(Arc::new(AtomicBool::new(false))) {
        Err(error) => error,
        Ok(_) => panic!("超出预算必须是错误，而不是一轮没有内容"),
    };
    assert!(
        error.contains("BudgetExceeded"),
        "unexpected error: {error}"
    );
    assert_eq!(budget.used(), baseline);
}
/// Round 3: a windowed render covers only the requested stretch. The minimal invariant of
/// "any length is renderable": the span decides how many windows are rendered, not how many frames
/// the snapshot holds; frames outside the window must **not be in** the snapshot (playback falls
/// back to the host original), not padded with silence.
#[test]
fn a_render_window_covers_only_the_requested_span() {
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "track", "name": "t", "order": 0}],
        "clips": [{"id": "clip", "track_id": "track", "name": "c",
            "start_sec": 0.0, "length_sec": 10.0,
            "takes": [{"id": "take", "source_path": "source",
                "source_start_sec": 0.0, "source_end_sec": 10.0, "playback_rate": 1.0}]}],
        "bpm": 120.0, "project_sec": 10.0
    }))
    .unwrap();
    timeline.clips[0].normalize_takes();
    let source = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.25; 441_000], vec![0.25; 441_000]],
        version: 1,
        _reservation: None,
    });
    let input = RenderInput {
        timeline: Some(timeline),
        regions: vec![AraPlaybackRegion {
            audio_source_persistent_id: "source".into(),
            duration_in_modification_time: 10.0,
            duration_in_playback_time: 10.0,
            ..Default::default()
        }],
        sources: HashMap::from([("source".into(), source)]),
        project_sample_rate: Some(44100.0),
        clip_parameters: BTreeMap::new(),
        window: Some((2.0, 3.0)),
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let snapshots = blocks(&input, Arc::new(AtomicBool::new(false)));
    assert_eq!(snapshots.len(), 2);
    assert!(Arc::ptr_eq(&snapshots[0], &snapshots[1]));
    let snapshot = &snapshots[0];
    assert_eq!(snapshot.sample_rate, 44100);
    assert_eq!(snapshot.origin_sample, 2 * 44100);
    assert_eq!(snapshot.left.len(), 44100);
    // Both planes bit-identical => `compact_mono` drops the right plane (empty = read left).
    assert!(snapshot.right.is_empty());
    // Frames outside the window do not belong to this snapshot.
    assert!(snapshot
        .covered
        .iter()
        .all(|range| range.start >= 2 * 44100 && range.end <= 3 * 44100));
}

/// Both output rates derive from the same HiFiGAN native result; whole-span HNSEP runs only once
/// and WORLD does not extrapolate.
#[test]
#[ignore = "真实CPU插件渲染输入诊断：显式运行"]
fn real_model_hifigan_snapshots_share_one_native_rate_synthesis() {
    hifishifter_kernel::vocoder_ort_session::set_runtime_ep_override(Some("cpu".into()));
    hifishifter_kernel::hnsep_onnx::clear_separation_cache();
    let seconds = 0.5;
    let mut timeline:TimelineState=serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"track","name":"A","order":0,"pitch_analysis_algo":"nsf_hifigan_onnx","compose_enabled":true}],
            "bpm":120,"project_sec":seconds,"clips":[{"id":"clip","name":"A","track_id":"track","start_sec":0,"length_sec":seconds,
                "takes":[{"id":"take","source_path":"source","source_start_sec":0,"source_end_sec":seconds}]}]
        })).unwrap();
    timeline.clips[0].normalize_takes();
    timeline.params_by_root_track.insert(
        "track".into(),
        hifishifter_kernel::state::TrackParamsState {
            frame_period_ms: 5.,
            pitch_orig: vec![57.; 101],
            pitch_edit: vec![60.; 101],
            pitch_edit_user_modified: true,
            extra_params: HashMap::from([("breath_enabled".into(), 1.)]),
            ..Default::default()
        },
    );
    let pcm = (0..22050)
        .map(|i| {
            let phase = 2. * std::f64::consts::PI * 220. * i as f64 / 44100.;
            (1..=12)
                .map(|k| 0.15 / k as f64 * (phase * k as f64).sin())
                .sum::<f64>() as f32
        })
        .collect();
    let region = AraPlaybackRegion {
        audio_source_persistent_id: "source".into(),
        duration_in_modification_time: seconds,
        duration_in_playback_time: seconds,
        ..Default::default()
    };
    let parameters = timeline.params_by_root_track["track"].clone();
    hifishifter_kernel::renderer::hifigan::clear_chunk_cache();
    let mut input = RenderInput {
        timeline: Some(timeline),
        regions: vec![region],
        sources: HashMap::from([(
            "source".into(),
            Arc::new(SourcePcm {
                covered: Vec::new(),
                sample_rate: 44100,
                planes: vec![pcm],
                version: 0,
                _reservation: None,
            }),
        )]),
        project_sample_rate: None,
        clip_parameters: BTreeMap::from([("clip".into(), parameters)]),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let before = hifishifter_kernel::hnsep_onnx::separation_cache_stats();
    let began = std::time::Instant::now();
    let neural_before = hifishifter_kernel::nsf_hifigan_onnx::inference_runs();
    let output = blocks(&input, Arc::new(AtomicBool::new(false)));
    assert_eq!(output[0].left.len(), 22050);
    assert_eq!(output[1].left.len(), 24000);
    assert_eq!(
        output[1].left,
        hifishifter_kernel::mel_utils::linear_resample_mono(&output[0].left, 44100, 48000)
    );
    assert_eq!(
        output[1].right,
        hifishifter_kernel::mel_utils::linear_resample_mono(&output[0].right, 44100, 48000)
    );
    assert_eq!(
        hifishifter_kernel::hnsep_onnx::separation_cache_stats().1 - before.1,
        1
    );
    assert!(output[0].left.iter().any(|v| v.abs() > 0.01));
    let cold_neural = hifishifter_kernel::nsf_hifigan_onnx::inference_runs();
    assert!(cold_neural > neural_before);
    let cold_ms = began.elapsed().as_millis();
    // Different owner/region names and off-grid project placement must not change the source curve
    // or trigger re-inference.
    let moved_start = 512.013;
    {
        let timeline = input.timeline.as_mut().unwrap();
        timeline.clips[0].id = "other-owner-clip".into();
        timeline.clips[0].start_sec = moved_start;
        timeline.project_sec = moved_start + seconds;
    }
    let params = input.clip_parameters.remove("clip").unwrap();
    input
        .clip_parameters
        .insert("other-owner-clip".into(), params);
    input.regions[0].start_in_playback_time = moved_start;
    let moved = blocks(&input, Arc::new(AtomicBool::new(false)));
    assert_eq!(
        moved[0].origin_sample,
        (moved_start * 44100.).round() as i64
    );
    assert_eq!(moved[0].left, output[0].left);
    assert_eq!(moved[1].left, output[1].left);
    assert_eq!(
        hifishifter_kernel::nsf_hifigan_onnx::inference_runs(),
        cold_neural
    );
    input
        .clip_parameters
        .get_mut("other-owner-clip")
        .unwrap()
        .pitch_edit
        .fill(64.);
    let changed = blocks(&input, Arc::new(AtomicBool::new(false)));
    assert!(
        hifishifter_kernel::nsf_hifigan_onnx::inference_runs() > cold_neural,
        "真正目标F0改变必须使HiFiGAN失效"
    );
    assert_ne!(changed[0].left, moved[0].left);
    assert_eq!(
        hifishifter_kernel::hnsep_onnx::separation_cache_stats().1 - before.1,
        1
    );
    println!("PLUGIN_HIFIGAN_CONTENT cold_ms={cold_ms} neural_runs={} moved_extra_runs=0 moved_pcm_exact=true derived_48000_exact=true pitch_change_runs={} HNSEP_runs=1",
            cold_neural-neural_before,hifishifter_kernel::nsf_hifigan_onnx::inference_runs()-cold_neural);
}
/// Two overlapping regions of the same root keep independent source parameters; one GUI array must
/// not overwrite both.
#[test]
fn source_parameters_of_overlapping_regions_keep_independent_audio_gains() {
    let seconds = 4.0 / 44100.;
    let mut timeline:TimelineState=serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"track","name":"A","order":0}],"bpm":120,"project_sec":seconds,
            "clips":[{"id":"a","name":"A","track_id":"track","start_sec":0,"length_sec":seconds,
                "takes":[{"id":"ta","source_path":"source","source_start_sec":0,"source_end_sec":seconds}]},
                {"id":"b","name":"B","track_id":"track","start_sec":0,"length_sec":seconds,
                "takes":[{"id":"tb","source_path":"source","source_start_sec":0,"source_end_sec":seconds}]}]
        })).unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    let region = AraPlaybackRegion {
        audio_source_persistent_id: "source".into(),
        duration_in_modification_time: seconds,
        duration_in_playback_time: seconds,
        ..Default::default()
    };
    let params = |gain| hifishifter_kernel::state::TrackParamsState {
        frame_period_ms: 5.,
        extra_curves: HashMap::from([("volume".into(), vec![gain])]),
        ..Default::default()
    };
    let input = RenderInput {
        timeline: Some(timeline),
        regions: vec![region.clone(), region],
        sources: HashMap::from([(
            "source".into(),
            Arc::new(SourcePcm {
                covered: Vec::new(),
                sample_rate: 44100,
                planes: vec![vec![0.1, 0.2, 0.3, 0.4]],
                version: 0,
                _reservation: None,
            }),
        )]),
        project_sample_rate: None,
        clip_parameters: BTreeMap::from([("a".into(), params(0.5)), ("b".into(), params(0.25))]),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let output = blocks(&input, Arc::new(AtomicBool::new(false)));
    for (actual, want) in output[0].left.iter().zip([0.075_f32, 0.15, 0.225, 0.3]) {
        assert!((*actual - want).abs() < 1e-6, "{actual} != {want}");
    }
}
/// The kernel's pitch-preserving stretch covers the whole target time; it must not merely show the
/// new length with a silent tail or an octave-down resample.
#[test]
fn linear_stretch_produces_full_length_audio_without_transposing_the_voice() {
    let pcm = (0..22050)
        .map(|n| (2.0 * std::f64::consts::PI * 220.0 * n as f64 / 44100.0).sin() as f32 * 0.2)
        .collect();
    let source = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![pcm],
        version: 0,
        _reservation: None,
    });
    let mut timeline:TimelineState=serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"a","name":"A","order":0}],"bpm":120,"project_sec":1,
            "clips":[{"id":"ca","name":"A","track_id":"a","start_sec":0,"length_sec":1,
                "takes":[{"id":"ta","name":"A","source_path":"source","source_start_sec":0,"source_end_sec":0.5,"playback_rate":0.5}]}]
        })).unwrap();
    timeline.clips[0].normalize_takes();
    let region = AraPlaybackRegion {
        audio_source_persistent_id: "source".into(),
        duration_in_modification_time: 0.5,
        duration_in_playback_time: 1.0,
        is_timestretch_enabled: true,
        ..Default::default()
    };
    let input = RenderInput {
        timeline: Some(timeline),
        regions: vec![region],
        sources: HashMap::from([("source".into(), source)]),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let output = blocks(&input, Arc::new(AtomicBool::new(false)));
    assert_eq!(output[0].left.len(), 44100);
    // Render only the host project rate tier; both publishers share one PCM.
    assert!(Arc::ptr_eq(&output[0], &output[1]));
    for start in [0.2, 0.7] {
        let begin = (start * 44100.0) as usize;
        let count = 3528;
        let rms = (output[0].left[begin..begin + count]
            .iter()
            .map(|x| (*x as f64).powi(2))
            .sum::<f64>()
            / count as f64)
            .sqrt();
        assert!(rms > 0.05, "拉伸后的后半段不能只补静音");
        let mut scores = vec![0.0; 442];
        for lag in 147..441 {
            let mut xy = 0.0;
            let mut xx = 0.0;
            let mut yy = 0.0;
            for n in 0..count {
                let a = output[0].left[begin + n] as f64;
                let b = output[0].left[begin + n + lag] as f64;
                xy += a * b;
                xx += a * a;
                yy += b * b;
            }
            scores[lag] = xy / (xx * yy).sqrt();
        }
        let lag = (148..440)
            .find(|&lag| {
                scores[lag] > 0.9 && scores[lag] > scores[lag - 1] && scores[lag] >= scores[lag + 1]
            })
            .unwrap();
        let hz = 44100.0 / lag as f64;
        assert!((hz - 220.0).abs() < 2.0, "必须保调而不是普通重采样: {hz}");
    }
}
/// Field ka/n geometry has a source tail one frame longer than the real PCM: REAPER's
/// seconds-domain rounding must not reject the whole vowel as silent.
#[test]
fn source_eof_one_frame_rounding_keeps_ka_and_n_regions_audible() {
    for (name, source_frames, start, source_start, duration, rate) in [
        (
            "ka",
            8073,
            3.27272727272727,
            0.03853961089064,
            0.20538156546032998,
            0.703784167766571,
        ),
        (
            "n",
            8084,
            4.63636363635305,
            0.,
            0.22229856611387003,
            0.8247166872024536,
        ),
    ] {
        let pcm = (0..source_frames)
            .map(|frame| (std::f32::consts::TAU * 220. * frame as f32 / 44100.).sin() * 0.2)
            .collect();
        let source = Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![pcm],
            version: 0,
            _reservation: None,
        });
        let source_duration = duration * rate;
        let mut timeline:TimelineState=serde_json::from_value(serde_json::json!({
                "tracks":[{"id":"a","name":"A","order":0,"compose_enabled":false}],"bpm":120,"project_sec":start+duration,
                "clips":[{"id":name,"name":name,"track_id":"a","start_sec":start,"length_sec":duration,
                    "takes":[{"id":"take","source_path":"source","source_start_sec":source_start,
                        "source_end_sec":source_start+source_duration,"playback_rate":rate}]}]
            })).unwrap();
        timeline.clips[0].normalize_takes();
        let region = AraPlaybackRegion {
            audio_source_persistent_id: "source".into(),
            start_in_modification_time: source_start,
            duration_in_modification_time: source_duration,
            start_in_playback_time: start,
            duration_in_playback_time: duration,
            is_timestretch_enabled: true,
            ..Default::default()
        };
        let input = RenderInput {
            timeline: Some(timeline),
            regions: vec![region],
            sources: HashMap::from([("source".into(), source)]),
            project_sample_rate: None,
            clip_parameters: BTreeMap::new(),
            window: None,
            gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
        };
        let output = blocks(&input, Arc::new(AtomicBool::new(false)));
        for snapshot in output {
            assert!(
                snapshot.left.iter().any(|sample| sample.abs() > 0.01),
                "{name}必须有实际播放PCM"
            );
        }
    }
}
/// Replacing the source table must not change captured input; cancellation must refuse to
/// compute, without relying on a bare reference to the old model.
#[test]
fn frozen_pcm_is_independent_of_replacement_and_cancel_is_respected() {
    let source = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![vec![0.1, 0.2, 0.3, 0.4]],
        version: 0,
        _reservation: None,
    });
    let region = AraPlaybackRegion {
        audio_source_persistent_id: "fixture".into(),
        duration_in_modification_time: 4.0 / 44100.0,
        duration_in_playback_time: 4.0 / 44100.0,
        ..Default::default()
    };
    let mut sources = HashMap::from([("fixture".into(), source)]);
    let input = RenderInput {
        timeline: None,
        regions: vec![region],
        sources: sources.clone(),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    sources.insert(
        "fixture".into(),
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![vec![0.9; 4]],
            version: 1,
            _reservation: None,
        }),
    );
    drop(sources);
    let cancel = Arc::new(AtomicBool::new(false));
    let output = blocks(&input, cancel.clone());
    assert_eq!(output[0].left, [0.1, 0.2, 0.3, 0.4]);
    assert_eq!(output[0].right, output[0].left);
    // Render only the host project rate tier (44100 here); rate changes resample in `copy_block`.
    assert_eq!(output[1].sample_rate, output[0].sample_rate);
    cancel.store(true, Ordering::Release);
    assert!(input.render(cancel).is_err());
}
/// Export to file must produce the same audio as the playback path: it compares the samples
/// decoded from the exported file with those of playback's `mix_interleaved`, since a separate
/// export mixer would drift.
#[test]
fn exporting_a_range_writes_the_same_audio_the_playback_path_produces() {
    let frames = 8_000_usize;
    let seconds = frames as f64 / 44_100.;
    let mono = (0..frames)
        .map(|n| ((n as f32) * 0.01).sin() * 0.5)
        .collect::<Vec<f32>>();
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "a", "name": "A", "order": 0}],
        "bpm": 120,
        "project_sec": 1.0,
        "clips": [{
            "id": "clip",
            "track_id": "a",
            "name": "voice",
            "start_sec": 0.0,
            "length_sec": seconds,
            "takes": [{
                "id": "take",
                "source_path": "source",
                "source_start_sec": 0.0,
                "source_end_sec": seconds,
                "playback_rate": 1.0
            }]
        }]
    }))
    .unwrap();
    timeline.clips[0].normalize_takes();
    let input = RenderInput {
        timeline: Some(timeline.clone()),
        regions: Vec::new(),
        sources: HashMap::from([(
            "source".into(),
            Arc::new(SourcePcm {
                covered: Vec::new(),
                sample_rate: 44_100,
                planes: vec![mono.clone(), mono],
                version: 1,
                _reservation: None,
            }),
        )]),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let sources = input
        .interleaved_sources(&timeline, (0.0, seconds))
        .unwrap();
    let expected = input
        .mix_interleaved(MixRequest {
            timeline: &timeline,
            sources: &sources,
            start_sec: 0.,
            end_sec: seconds,
            sample_rate: 44_100,
            cancel: &cancel,
            progress: None,
            apply_pitch_edit: true,
        })
        .unwrap();
    assert!(
        expected.iter().any(|sample| sample.abs() > 1e-4),
        "夹具必须产出实际音频，否则这条测试什么也没证明"
    );

    let dir = std::env::temp_dir().join(format!("hfs-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("range.wav");
    let _ = std::fs::remove_file(&path);
    let summary = input
        .export_range_to_file(ExportRequest {
            start_sec: 0.,
            end_sec: seconds,
            output_path: &path,
            spec: &hifishifter_kernel::encode::OutputSpec::wav_32f(),
            sample_rate: 44_100,
            cancel,
            progress: None,
            apply_pitch_edit: true,
        })
        .unwrap();
    assert!(summary.bytes_written > 0, "必须真的写出数据");

    let (rate, channels, written) =
        hifishifter_kernel::audio_utils::decode_audio_f32_interleaved(&path).unwrap();
    assert_eq!((rate, channels), (44_100, 2));
    assert_eq!(
        written.len(),
        expected.len(),
        "写出的样本数必须与播放路径一致"
    );
    for (index, (a, b)) in written.iter().zip(&expected).enumerate() {
        assert!(
            (a - b).abs() <= 1e-6,
            "第 {index} 个样本与播放路径不一致：{a} vs {b}"
        );
    }
    let _ = std::fs::remove_file(&path);
}

/// Regression: "only MIDI on the timeline" is expected silence, not a failure (a project with one
/// MIDI item has no ARA audio regions, so the session actor got empty rounds for 10 s and the
/// status bar said "No audio reached the renderer for 10 s").
#[test]
fn a_midi_only_timeline_is_expected_silence() {
    let mut timeline = plain_clip();
    for clip in &mut timeline.clips {
        // A MIDI take can carry a source_path but produces no audio: the criterion must be
        // midi_content_kind, not source_path.
        clip.set_source_path(Some("imported.mid".into()));
        clip.set_midi_note_data(Some(Vec::new()));
    }
    let input = RenderInput {
        timeline: Some(timeline),
        regions: Vec::new(),
        sources: HashMap::new(),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    assert!(!input.has_audio_content(), "只有 MIDI 的时间线没有音频内容");
    assert!(
        matches!(
            input.render(Arc::new(AtomicBool::new(false))).unwrap(),
            RenderOutcome::Silence
        ),
        "没有音频内容 ⇒ 预期静音（不是 Nothing，也不是 Err）"
    );
}

/// With an audio clip it must not be misjudged as silence.
#[test]
fn an_audio_timeline_is_not_silence() {
    let timeline = plain_clip();
    assert!(
        timeline
            .clips
            .iter()
            .any(|clip| clip.source_path().is_some() && clip.midi_content_kind().is_none()),
        "夹具必须是一条真正的音频 clip，否则这条测试什么也没证明"
    );
    let input = RenderInput {
        timeline: Some(timeline),
        regions: Vec::new(),
        sources: HashMap::new(),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    assert!(
        input.has_audio_content(),
        "有音频源的 clip ⇒ 有音频内容（即使这一轮 regions 还没到）"
    );
}

/// Regression: "no clip at all this round" is normal, not a fault. While dragging a clip the
/// assembler emits structurally legal empty rounds every few hundred ms while `assigned_regions()`
/// is still non-empty; the old code reported `timeline has no renderable clip` each time.
#[test]
fn an_empty_timeline_is_not_a_render_failure() {
    let mut timeline = plain_clip();
    timeline.clips.clear();
    let input = RenderInput {
        timeline: Some(timeline),
        regions: vec![AraPlaybackRegion {
            audio_source_persistent_id: "src".into(),
            duration_in_modification_time: 2.,
            duration_in_playback_time: 2.,
            ..Default::default()
        }],
        sources: HashMap::new(),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    assert!(
        matches!(
            input.render(Arc::new(AtomicBool::new(false))).unwrap(),
            RenderOutcome::Nothing
        ),
        "空时间线必须是 `Nothing`，不是 `Err`，也不是一份空快照"
    );
}

/// Regression: no region = no work this round: an empty snapshot must **not** overwrite the last
/// good one (an empty snapshot is a real publish: `is_ready()` turns true, `copy_block_at` returns
/// 0 sample by sample and the user hears "processing vanished").
#[test]
fn an_empty_region_set_keeps_the_previous_snapshot() {
    let input = RenderInput {
        timeline: Some(plain_clip()),
        regions: Vec::new(),
        sources: HashMap::new(),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    assert!(matches!(
        input.render(Arc::new(AtomicBool::new(false))).unwrap(),
        RenderOutcome::Nothing
    ));
}

/// Non-regression: a missing source **is still** an error, worded as the actionable sentence.
#[test]
fn a_missing_source_is_still_an_error() {
    let input = RenderInput {
        timeline: Some(plain_clip()),
        regions: vec![AraPlaybackRegion {
            audio_source_persistent_id: "src".into(),
            duration_in_modification_time: 2.,
            duration_in_playback_time: 2.,
            ..Default::default()
        }],
        sources: HashMap::new(),
        project_sample_rate: None,
        clip_parameters: BTreeMap::new(),
        window: None,
        gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
    };
    let error = match input.render(Arc::new(AtomicBool::new(false))) {
        Err(error) => error,
        Ok(_) => panic!("缺源必须报错，不能被读成\"这一轮没有内容\""),
    };
    assert!(error.contains("host PCM unavailable"), "{error}");
}
