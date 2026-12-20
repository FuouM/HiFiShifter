use super::*;

/// 一条 0.1 s 的片段 + 一份可指定长度的立体声源（源窗口测试夹具）。
fn shared_view_fixture(source_frames: usize) -> RenderInput {
    windowed_fixture(source_frames, 0.0, 0.0)
}

/// 同上，但片段落在时间线 `clip_start_sec`、消费源的 `source_start_sec`。
///
/// 【为什么需要它】"窗口起点在源域而不是 0"是本轮修复的一半；只有把片段挪到源中间，
/// 才能把"窗口 = 整份源"和"窗口 = 这一段的切片"区分开。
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

/// **不变量 I2：N 个 renderer 并发渲染同一份源的同一段窗口时，那段只有一份。**
///
/// 【为什么钉这条】旧实现每次渲染都从平面视图现场复制一份**整份源**：52 个实例
/// 同醒 ⇒ 52 × 112 MiB ⇒ 4 GiB 的显式预算被打穿 ⇒ `render PCM budget exceeded`，
/// 而且是**永久失败**（跨度没变，重试多少次都一样）。
///
/// 判据三条：缓存里始终**只有一条**窗口；它覆盖的字节是"这一段 clip 要读的量"而不是
/// 整份源；并发渲染之后它仍然是**同一份分配**（若某一次偷偷重建了整份源，条目数照样
/// 是 1，但分配已经换了 —— `Arc::ptr_eq` 认得出）。
#[test]
fn n_renderers_share_one_source_window_and_the_budget_stays_bounded() {
    const SOURCE_FRAMES: usize = 441_000; // 10 s 立体声 ≈ 3.4 MiB
    const RENDERERS: usize = 8;
    // 夹具是 0.1 s @44.1k ⇒ 4410 帧；`ceil` 取整最多再多一帧。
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
    // 【为什么不比全局预算计数器的绝对值】`global_budget()` 是**进程级**的，同一进程里
    // 并行的其它用例随时在收放额度 —— 拿它的前后差值当判据只会随并行度漂移。这里改成
    // 比**结构**：窗口的长度、缓存的条目数、以及并发之后是否还是同一份分配。
    // "一次渲染不为源计费"由 `the_render_estimate_is_independent_of_the_source_length` 钉。

    // 并发渲染：每个 renderer 只借 `Arc`，不复制窗口。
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
    // 【为什么钉「同一份分配」】条目数仍然是 1 也可能来自「重建后替换」—— 8 个 renderer
    // 各复制一份整份源再互相覆盖，条目数照样是 1，但那正是这条不变量要拦的故障。
    // `Arc::ptr_eq` 直接问"还是不是同一块内存"，并行与否都不影响结论。
    let after = cache
        .view("source", input.sources.get("source").unwrap(), 0..4_410)
        .unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&before.samples, &after.samples),
        "并发渲染之后窗口必须还是同一份分配，而不是重建后再替换"
    );
    drop(snapshots);
}

/// **WP-2b 的核心判据：窗口只覆盖这一轮真的要读的那一段，且起点在源域。**
///
/// 一条 0.1 s、从源 5.0 s 处开始的 clip 引用 10 s 的素材：它只该为那 0.1 s 取窗口
/// —— 起点必须是 220 500 帧（5 s @44.1k）而不是 0。起点错了不会报错，只会让"整份源
/// 都取回来"这件事看起来像成功了。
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
    // 没有任何 clip 引用它 ⇒ 没有窗口（内核在同一判据下也不会读它）。
    assert!(
        source_frame_window(timeline, "other-source", pcm, (0.0, 6.0)).is_none(),
        "没人读的源不该进输入表"
    );
}

/// **循环源的窗口由回绕决定**：不跨媒体末端 ⇒ 仍是普通区间；跨了 ⇒ 只能要整份。
///
/// 【为什么这条值得钉】它是窗口化唯一"可能退化成整份"的形状。退化必须**可解释**：
/// 要么"这一轮真的会读到整份"（消费量 ≥ 媒体长度），要么"所需帧集合不是单一区间"
/// （回绕）。两种都不允许悄悄把整份源塞给内核。
#[test]
fn a_loop_clip_asks_for_the_whole_media_only_when_it_wraps() {
    const SOURCE_FRAMES: usize = 44_100; // 1 s @44.1k
    let mut input = windowed_fixture(SOURCE_FRAMES, 0.0, 0.0);
    let timeline = input.timeline.as_mut().unwrap();
    let clip = &mut timeline.clips[0];
    clip.loop_enabled = true;
    clip.length_sec = 0.1;
    clip.source_start_sec = 0.2; // 0.2 s + 0.1 s = 0.3 s，不跨末端
    let pcm = input.sources.get("source").unwrap();
    let want = source_frame_window(timeline, "source", pcm, (0.0, 1.0)).unwrap();
    assert_eq!(want.start, 8_820, "0.2 s 处的回绕锚点");
    assert_eq!(want.len(), 4_410, "0.1 s 的消费量，没有跨媒体末端");
    // 把锚点推到末尾：回绕之后所需帧集合是 [a, D) ∪ [0, b)，单一区间表达不了。
    let clip = &mut timeline.clips[0];
    clip.source_start_sec = 0.95;
    let pcm = input.sources.get("source").unwrap();
    let want = source_frame_window(timeline, "source", pcm, (0.0, 1.0)).unwrap();
    assert_eq!(want, 0..SOURCE_FRAMES, "跨末端时必须退化成整份媒体");
}

/// **不变量：`estimate_bytes` 不把源算进单次渲染。**
///
/// 【为什么钉这条】`plan_render_window` 拿它与真实 `required` 比口径。旧实现把
/// 源成本乘上**跨度**，而真实计费是**常量整份源** ⇒ 低估约 340 倍 ⇒ 「整段装得下」
/// 永远为真 ⇒ 窗口回退一次都没生效（现场日志里 `does not fit in the PCM budget`
/// 零行）。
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

/// 跑一次渲染，只要**块**。
///
/// 【为什么测试可以这么写】用例关心的是"渲出来的内容对不对"；"这一轮有没有内容"
/// 由 `RenderOutcome` 表达，另有专门的用例钉它。把两者分开，几十条既有用例就不必
/// 各自写一遍 `match`。
fn blocks(input: &RenderInput, cancel: Arc<AtomicBool>) -> Vec<Arc<PlaybackSnapshot>> {
    input.render(cancel).expect("render").into_snapshots()
}

/// 一份只有覆盖信息不同的源（其余字段无关）。
fn source_with_coverage(covered: Vec<std::ops::Range<usize>>) -> Arc<SourcePcm> {
    Arc::new(SourcePcm {
        sample_rate: 48_000,
        planes: vec![vec![0.5; 96_000], vec![0.5; 96_000]],
        version: 1,
        covered,
        _reservation: None,
    })
}

/// 一条正向、不循环、单源的 clip。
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

/// **处理结果的快照必须如实标注"我们没录到"的洞。**
///
/// 【为什么这是"咔"的根因级回归】`raw_tape` 一直带覆盖，而**处理结果**从来没有：
/// 它读的是 `Tape::concat_planes()`，洞在那里就是数字零。播放侧于是把"我们没录到"
/// 当成"我们录到的静音"按满幅输出，既不回退宿主原声也不淡化 —— 洞的两侧各是一次硬切。
#[test]
fn the_published_snapshot_marks_the_hole() {
    let timeline = plain_clip();
    let mut sources: HashMap<String, Arc<SourcePcm>> = HashMap::new();
    // 源里 48000..50000 这 2000 帧是桥接出来的洞。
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

/// 没有覆盖信息的源（ARA 通路）与"整段都覆盖"的情形都退化成空表。
///
/// 【为什么要钉】空表 = "整份都是我们的"，与改动前逐字相同。若这里返回一张满表，
/// `edge_gain` 会凭空多出一条边界，ARA 通路的输出就会出现一次本不该有的淡化。
#[test]
fn a_source_without_coverage_stays_fully_ours() {
    let timeline = plain_clip();
    let mut sources: HashMap<String, Arc<SourcePcm>> = HashMap::new();
    sources.insert("src".into(), source_with_coverage(Vec::new()));
    assert!(snapshot_covered(&timeline, &sources, 0.0, 2.0, 48_000).is_empty());
}

/// 覆盖区间必须按时间排序并合并：片段之间可以重叠、顺序也不保证。
///
/// 【为什么这条最要紧】`is_covered` 对覆盖表做**二分**。一张非升序的表会让
/// "有源"与"没源"随机互换 —— 那是比原来的缺陷更坏的错法。
#[test]
fn overlapping_clips_yield_one_sorted_coverage_table() {
    let mut timeline = plain_clip();
    // 第二条 clip 与前一条重叠，且排在后面（时间上更早）。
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
/// 用已核对的windows crate typed API读取真实进程高水位，不用PCM额度冒充RSS。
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
    // SAFETY: 当前进程伪句柄有效；typed结构由本调用拥有，大小与官方绑定完全匹配。
    assert!(
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, bytes) }.as_bool()
    );
    (
        counters.WorkingSetSize,
        counters.PeakWorkingSetSize,
        counters.PeakPagefileUsage,
    )
}
/// 正常三分钟完整源的HiFiGAN分块及整段HNSEP诊断；只显式运行，不冒充REAPER GUI验收。
#[test]
#[ignore = "真实CPU三分钟HiFiGAN/HNSEP及进程内存诊断：显式运行"]
fn real_three_minute_hifigan_hnsep_prepares_complete_pcm_and_reuses_warm_cache() {
    hifishifter_kernel::vocoder_ort_session::set_runtime_ep_override(Some("cpu".into()));
    crate::editor::resources::initialize_models();
    hifishifter_kernel::hnsep_onnx::clear_separation_cache();
    hifishifter_kernel::renderer::hifigan::clear_chunk_cache();
    let seconds = 180.;
    let frames = 44100 * 180;
    let budget = hifishifter_capture::budget::global_budget();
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
    // 【第三轮】只渲一档原生率（44.1k），两个发布器共享同一份缓冲。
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
/// 另一轨采用HiFiGAN不能改变当前renderer的原生率路径；其solo仍应按全工程状态参与。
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
/// 三分钟普通人声经过授权kernel/单一原生率快照后全尾就绪；内存按固定全局预算预检。
#[test]
fn three_minute_host_clip_prepares_the_shared_rate_and_the_last_block_within_budget() {
    let frames = 44100 * 180;
    let seconds = 180.;
    let budget = hifishifter_capture::budget::global_budget();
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
    // 【只渲一档】两个发布器共享同一份 PCM（见 `native_sample_rate`）：工程率缺席
    // 时按 44100 算，整段就是 44100 * 180 帧，第二档不再物化、也不占第二份账。
    assert_eq!(snapshots.len(), 2);
    assert!(Arc::ptr_eq(&snapshots[0], &snapshots[1]));
    let snapshot = &snapshots[0];
    assert_eq!(snapshot.sample_rate, 44100);
    assert_eq!(snapshot.left.len(), 44100 * 180);
    // 单声道源：右平面按 `compact_mono` 省掉（空 = 读左平面，不是右侧静音）。
    assert!(snapshot.right.is_empty());
    assert!(snapshot
        .left
        .iter()
        .all(|sample| (*sample - 0.25).abs() < 1e-6));
    // 源 PCM 一份 + 快照一份；快照已按 `compact_mono` 合并成单平面（右平面退额度）。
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
/// 大跨度在任何合成前明确预算失败，不能为通过长源门扩大预算或静默补零。
///
/// 【为什么是 20 000 s】预算上限已按物理内存自适应（夹到 4 GiB），所以"大跨度"
/// 必须大到**任何**上限都装不下 —— 5.5 小时的稀疏工程约 17 GB。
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
    let budget = hifishifter_capture::budget::global_budget();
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
/// **【第三轮】窗口渲染只覆盖请求的那一段。**
///
/// 【为什么钉死】这是"任意长度可渲"的最小不变量：跨度只决定渲几段，不决定
/// 快照里放多少帧。窗口之外的帧必须**不在**快照里（于是播放侧退回宿主原声），
/// 而不是被补成静音。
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
    // 两平面逐 bit 相同 ⇒ `compact_mono` 省掉右平面（空 = 读左平面）。
    assert!(snapshot.right.is_empty());
    // 窗口之外的帧不属于这份快照。
    assert!(snapshot
        .covered
        .iter()
        .all(|range| range.start >= 2 * 44100 && range.end <= 3 * 44100));
}

/// 双输出率从同一HiFiGAN原生结果派生，整段HNSEP也只运行一次，不以WORLD外推。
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
    // 不同owner/region名和非网格项目摆放不得改变源曲线或重推理。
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
/// 相同root的两个重叠区域保留独立源参数，不能用GUI单一数组覆盖两者。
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
/// 原kernel保调拉伸覆盖整段目标时间；不能只显示新长度却尾部静音或降八度重采样。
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
    // 只渲宿主工程率那一档；两个发布器共享同一份 PCM。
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
/// 现场ka/n几何的源尾比真实PCM多一帧：REAPER秒域取整不得把整段元音拒绝为无声。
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
/// 源表替换不能改变已捕获的输入；取消必须拒绝计算，不靠旧模型裸引用。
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
    // 只渲宿主工程率那一档（这里是 44100）；换率由 `copy_block` 重采样，不再物化。
    assert_eq!(output[1].sample_rate, output[0].sample_rate);
    cancel.store(true, Ordering::Release);
    assert!(input.render(cancel).is_err());
}
/// **导出到文件必须与播放路径产出同一份音频。**
///
/// 【为什么这条是核心】导出若另写一份混合逻辑，两份迟早漂移 —— 症状是"导出的音频
/// 和听到的不一样"，那比不提供导出更糟。这里直接比对"导出文件解码回来的样本"与
/// "播放路径 `mix_interleaved` 的样本"。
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

/// 【回归】"时间线上只有 MIDI"是**预期静音**，不是失败。
///
/// 现场：工程里只有一条 MIDI item。它没有 ARA 音频 region，于是 `regions` 为空、
/// 渲染跨度为 0，会话 actor 连续 10 秒收到空轮 → 状态栏
/// "No audio reached the renderer for 10 s"。但那个工程本来就是静音的。
#[test]
fn a_midi_only_timeline_is_expected_silence() {
    let mut timeline = plain_clip();
    for clip in &mut timeline.clips {
        // MIDI take 也可以带 source_path（导入的 .mid 落在源文件名上），
        // 但它不产生音频 —— 判据必须用 midi_content_kind 而不是 source_path。
        clip.source_path = Some("imported.mid".into());
        clip.midi_note_data = Some(Vec::new());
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

/// 有音频 clip 时不能误判成静音。
#[test]
fn an_audio_timeline_is_not_silence() {
    let timeline = plain_clip();
    assert!(
        timeline
            .clips
            .iter()
            .any(|clip| clip.source_path.is_some() && clip.midi_content_kind().is_none()),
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

/// 【回归】"这一轮时间线里一条 clip 都没有"是**常态**，不是故障。
///
/// 现场：拖动一条 clip 的那几秒里，装配器每几百毫秒就会产出一次结构上合法的空轮
/// （`attached=2 unbound=1`、`renderer assignment regions=0`），而
/// `assigned_regions()` 还非空。旧实现于是每轮都报
/// `timeline has no renderable clip`，状态栏跟着闪红字 —— 而这一轮本就该
/// 什么都不发布。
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

/// 【回归】没有 region = 这一轮没有活：**不许**拿空快照覆盖上一份好快照。
///
/// 空快照是一个真实的发布动作：`is_ready()` 变真、`copy_block_at` 逐样本
/// 返回 0 —— 播放侧当场退回静音，用户听到一次"处理消失"。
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

/// 【不回归】源缺席**仍然是**错误，而且措辞是那句可行动的话。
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
