use super::*;
use crate::audio_engine::resource_manager::ResourceManager;
use crate::audio_engine::types::{EngineCommand, EngineSnapshot};
use crate::state::{Clip, TimelineState, TrackParamsState};
use arc_swap::ArcSwap;
use hifishifter_kernel::time_stretch::{update_runtime_stretch_settings, UserStretchAlgorithm};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{mpsc, Arc, Mutex};

fn make_plain_stretch_timeline() -> TimelineState {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    timeline.clips.push(Clip {
        content_id: None,
        content_identity: None,
        loop_period_sec: None,
        takes: vec![],
        active_take_id: None,
        clip_playback_rate: 1.0,
        id: "clip-1".to_string(),
        track_id,
        name: "clip".to_string(),
        start_sec: 0.0,
        length_sec: 1.0,
        color: "#ffffff".to_string(),
        source_path: Some("E:/virtual/test.wav".to_string()),
        source_path_relative: None,
        duration_sec: Some(1.0),
        duration_frames: Some(44_100),
        source_sample_rate: Some(44_100),
        source_file_mtime: None,
        source_file_size: None,
        source_file_fingerprint: None,
        waveform_preview: None,
        pitch_range: None,
        gain: 1.0,
        clip_gain: 1.0,
        muted: false,
        source_start_sec: 0.0,
        source_end_sec: 1.0,
        playback_rate: 0.75,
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
        group_id: None,
        midi_fill_gaps: false,
        midi_note_data: None,

        midi_take: None,
    });
    timeline
}

/// 试听增益必须保留 0 与负 take：0 能被拉起来，负值仍是反相而不是静音。
#[test]
fn preview_gain_preserves_zero_and_take_polarity() {
    let timeline = make_plain_stretch_timeline();
    let clip = &timeline.clips[0];
    assert_eq!(preview_clip_gain(clip, Some(0.0), Some(1.0)), 0.0);
    assert_eq!(preview_clip_gain(clip, Some(2.0), Some(-0.5)), -1.0);
    assert_eq!(preview_clip_gain(clip, Some(16.0), Some(16.0)), 256.0);
}

/// 曲线推送的判据回归。
///
/// 这两类曾经漏发，正是"参数编辑器里留下旧音高线残影"的来源：新建 clip
/// （分割出的右半）与"只改 `length_sec` 的编辑"（Loop 分割不动 source 窗口）。
#[test]
fn clip_pitch_data_needs_emit_covers_new_and_resized_clips() {
    let clip = make_plain_stretch_timeline().clips.remove(0);

    // 新建：必须发（分割出的右半靠这一条拿到曲线）。
    assert!(clip_pitch_data_needs_emit(None, &clip));
    // 什么都没改：不发（否则每次时间线更新都会重发整条曲线）。
    assert!(!clip_pitch_data_needs_emit(Some(&clip), &clip));

    // 移动。
    let mut moved = clip.clone();
    moved.start_sec += 1.0;
    assert!(clip_pitch_data_needs_emit(Some(&clip), &moved));

    // 只改长度（Loop 分割：source 窗口原样不动）。
    let mut shorter = clip.clone();
    shorter.length_sec -= 0.25;
    assert!(clip_pitch_data_needs_emit(Some(&clip), &shorter));

    // 只改源窗口（Slip）。
    let mut slipped = clip.clone();
    slipped.source_start_sec += 0.25;
    slipped.source_end_sec += 0.25;
    assert!(clip_pitch_data_needs_emit(Some(&clip), &slipped));

    // 静音：曲线不该再画出来，必须重发（payload 里的曲线会变空）。
    let mut muted = clip.clone();
    muted.muted = true;
    assert!(clip_pitch_data_needs_emit(Some(&clip), &muted));
}

#[test]
fn track_params_affect_render_detects_curve_and_static_param_changes() {
    let old = TrackParamsState::default();
    let mut new = old.clone();

    assert!(!track_params_affect_render(&old, &new));

    new.tension_edit.push(1.0);
    assert!(track_params_affect_render(&old, &new));

    new = old.clone();
    new.extra_curves
        .insert("breath_gain".to_string(), vec![0.5]);
    assert!(track_params_affect_render(&old, &new));

    new = old.clone();
    new.extra_params.insert("synth_mode".to_string(), 1.0);
    assert!(track_params_affect_render(&old, &new));
}

/// 切换合成算法 / Compose 必须被判成"渲染设置变化"。
///
/// 这两项决定渲染键（`renderer_id` / `compose_enabled`），却不在 clip 级比较
/// 口径里 —— 漏判的后果是缓存不失效、后台预渲染不启动，用户切了算法音频没变。
#[test]
fn track_render_settings_differ_covers_algo_and_compose() {
    let base = TimelineState::default().tracks[0].clone();
    assert!(!track_render_settings_differ(&base, &base.clone()));

    let mut algo_changed = base.clone();
    algo_changed.pitch_analysis_algo = crate::state::PitchAnalysisAlgo::WorldDll;
    assert!(
        track_render_settings_differ(&base, &algo_changed),
        "切换合成算法必须判定为渲染设置变化"
    );

    let mut compose_changed = base.clone();
    compose_changed.compose_enabled = !base.compose_enabled;
    assert!(
        track_render_settings_differ(&base, &compose_changed),
        "切换 Compose 必须判定为渲染设置变化"
    );
}

/// 缓存失效按**根轨道组**生效：挂在子轨道上的 clip 也必须被根轨道的变化波及。
#[test]
fn invalidate_root_group_clips_resolves_child_tracks_to_their_root() {
    let mut timeline = make_plain_stretch_timeline();
    let root_id = timeline.tracks[0].id.clone();
    let mut child = timeline.tracks[0].clone();
    child.id = "child-track".to_string();
    child.parent_id = Some(root_id.clone());
    timeline.tracks.push(child);
    timeline.clips[0].track_id = "child-track".to_string();

    // clip 挂在子轨道上，但根轨道变化必须命中它。
    assert!(invalidate_root_group_clips(
        &timeline,
        Some(root_id.as_str())
    ));

    // 子轨道 id 不是根 id —— 传入子轨道 id 不应命中（解析出的根不等于它）。
    assert!(!invalidate_root_group_clips(&timeline, Some("child-track")));

    // 空轨道组没有可渲染工作，返回 false，调用方据此不空转一轮渲染 pass。
    assert!(!invalidate_root_group_clips(
        &timeline,
        Some("no-such-track")
    ));
}

#[test]
fn audio_ready_requeues_stretch_jobs_for_plain_audio_clips() {
    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, false, None, None);

    let timeline = make_plain_stretch_timeline();
    let (engine_tx, _engine_rx) = mpsc::channel::<EngineCommand>();
    let (stretch_tx, stretch_rx) = mpsc::channel();

    let resources = ResourceManager::new(engine_tx.clone());
    let cache = resources.cache().clone();
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(8, u64::MAX)));
    let stretch_inflight = Arc::new(Mutex::new(HashSet::new()));
    let snapshot = Arc::new(ArcSwap::from_pointee(EngineSnapshot {
        sample_rate: 44_100,
        duration_frames: 0,
        track_ids: Arc::new(vec![]),
        clips: Arc::new(vec![]),
        midi_preview: Arc::new(hifishifter_kernel::midi_preview::MidiPreviewSchedule::default()),
    }));
    let is_playing = Arc::new(AtomicBool::new(false));
    let play_start_wait = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(None));
    let base_frames = Arc::new(AtomicU64::new(0));
    let position_frames = Arc::new(AtomicU64::new(0));
    let duration_frames = Arc::new(AtomicU64::new(0));
    let meter_state = Arc::new(Mutex::new(HashMap::new()));
    let meter_generation = Arc::new(AtomicU64::new(0));
    let mut last_timeline = Some(Arc::new(timeline));
    let mut last_play_file = None;
    let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(3);
    let live_gain = Arc::new(ArcSwap::from_pointee(LiveGainFrame::empty(Arc::new(
        EngineSnapshot::empty(44_100),
    ))));
    let mut live_gain_targets = None;
    let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(3);

    let mut worker = EngineWorkerState {
        sr: 44_100,
        is_playing: &is_playing,
        play_start_wait: &play_start_wait,
        target: &target,
        base_frames: &base_frames,
        position_frames: &position_frames,
        duration_frames: &duration_frames,
        snapshot: &snapshot,
        live_gain: &live_gain,
        live_gain_targets: &mut live_gain_targets,
        retired_live_gains: &mut retired_live_gains,
        cache: &cache,
        stretch_cache: &stretch_cache,
        stretch_inflight: &stretch_inflight,
        stretch_tx: &stretch_tx,
        resources: &resources,
        tx: &engine_tx,
        last_timeline: &mut last_timeline,
        last_play_file: &mut last_play_file,
        retired_snapshots: &mut retired_snapshots,
        app_handle: None,
        meter_state: &meter_state,
        meter_generation: &meter_generation,
    };

    handle_audio_ready(&mut worker, (PathBuf::from("E:/virtual/test.wav"), 44_100));

    let job = stretch_rx
        .try_recv()
        .expect("audio_ready should requeue stretch work once source audio becomes available");
    assert!(matches!(
        job.algorithm,
        hifishifter_kernel::time_stretch::StretchAlgorithm::SignalsmithStretch
    ));
}

/// 停止必须保留真实停止点：引擎是"从哪里继续播放"的唯一权威。
///
/// 【为什么这条是回归锚点】此前 `handle_stop` 把 `position_frames` 清零，而
/// 自然结束/自动暂停只把 `is_playing` 翻成 false、位置冻结 —— 同一个"停止"
/// 有两种互斥的引擎状态。于是"按 Stop 后再播放"只能靠前端另带锚点，
/// 锚点一错就整体错位（光标跳回旧起播点）。这里钉住两件事：
/// 1. Stop 之后 `position_frames` 仍等于停止点（`position_sec()` 可读）；
/// 2. `base_frames` 归零（时间线播放一律绝对帧）。
///
/// 文件预览必须归零：它的位置是"文件内偏移 + 已播放"，没有"下次继续"语义。
#[test]
fn stop_preserves_the_real_stop_point_for_timeline_playback() {
    let sample_rate = 48_000u32;
    let (engine_tx, _engine_rx) = mpsc::channel::<EngineCommand>();
    let (stretch_tx, _stretch_rx) = mpsc::channel();

    let resources = ResourceManager::new(engine_tx.clone());
    let cache = resources.cache().clone();
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(8, u64::MAX)));
    let stretch_inflight = Arc::new(Mutex::new(HashSet::new()));
    let snapshot = Arc::new(ArcSwap::from_pointee(EngineSnapshot::empty(sample_rate)));
    let is_playing = Arc::new(AtomicBool::new(false));
    let play_start_wait = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(None));
    let base_frames = Arc::new(AtomicU64::new(0));
    let position_frames = Arc::new(AtomicU64::new(0));
    let duration_frames = Arc::new(AtomicU64::new(0));
    let meter_state = Arc::new(Mutex::new(HashMap::new()));
    let meter_generation = Arc::new(AtomicU64::new(0));
    let mut last_timeline = Some(Arc::new(make_plain_stretch_timeline()));
    let mut last_play_file = None;
    let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(3);
    let live_gain = Arc::new(ArcSwap::from_pointee(LiveGainFrame::empty(Arc::new(
        EngineSnapshot::empty(44_100),
    ))));
    let mut live_gain_targets = None;
    let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(3);

    let mut worker = EngineWorkerState {
        sr: sample_rate,
        is_playing: &is_playing,
        play_start_wait: &play_start_wait,
        target: &target,
        base_frames: &base_frames,
        position_frames: &position_frames,
        duration_frames: &duration_frames,
        snapshot: &snapshot,
        live_gain: &live_gain,
        live_gain_targets: &mut live_gain_targets,
        retired_live_gains: &mut retired_live_gains,
        cache: &cache,
        stretch_cache: &stretch_cache,
        stretch_inflight: &stretch_inflight,
        stretch_tx: &stretch_tx,
        resources: &resources,
        tx: &engine_tx,
        last_timeline: &mut last_timeline,
        last_play_file: &mut last_play_file,
        retired_snapshots: &mut retired_snapshots,
        app_handle: None,
        meter_state: &meter_state,
        meter_generation: &meter_generation,
    };

    handle_play_from(&mut worker, Some(12.5));
    let start_frame = worker.position_frames.load(Ordering::Relaxed);
    assert_eq!(start_frame, 600_000, "12.5s @ 48kHz");
    assert!(worker.is_playing.load(Ordering::Relaxed));

    // 播放推进到停止点。
    worker.position_frames.store(700_000, Ordering::Relaxed);
    handle_stop(&mut worker);

    assert!(
        !worker.is_playing.load(Ordering::Relaxed),
        "stop must pause"
    );
    assert_eq!(
        worker.base_frames.load(Ordering::Relaxed),
        0,
        "timeline playback always reports absolute frames"
    );
    assert_eq!(
        worker.position_frames.load(Ordering::Relaxed),
        700_000,
        "the stop point must survive so the next play resumes exactly there"
    );

    // 再播放：起播点必须就是刚才的停止点（无需任何前端锚点）。
    handle_play_from(&mut worker, Some(700_000.0 / f64::from(sample_rate)));
    assert_eq!(worker.position_frames.load(Ordering::Relaxed), 700_000);
}

/// 文件预览的停止仍然归零：它的位置不是工程时间轴上的坐标。
#[test]
fn stop_resets_a_file_preview_position() {
    let (engine_tx, _engine_rx) = mpsc::channel::<EngineCommand>();
    let (stretch_tx, _stretch_rx) = mpsc::channel();
    let resources = ResourceManager::new(engine_tx.clone());
    let cache = resources.cache().clone();
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(8, u64::MAX)));
    let stretch_inflight = Arc::new(Mutex::new(HashSet::new()));
    let snapshot = Arc::new(ArcSwap::from_pointee(EngineSnapshot::empty(44_100)));
    let is_playing = Arc::new(AtomicBool::new(false));
    let play_start_wait = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(None));
    let base_frames = Arc::new(AtomicU64::new(44_100));
    let position_frames = Arc::new(AtomicU64::new(22_050));
    let duration_frames = Arc::new(AtomicU64::new(0));
    let meter_state = Arc::new(Mutex::new(HashMap::new()));
    let meter_generation = Arc::new(AtomicU64::new(0));
    let mut last_timeline = None;
    let mut last_play_file = Some((
        PathBuf::from("E:/virtual/example-media.wav"),
        1.0,
        "file".to_string(),
    ));
    let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(3);
    let live_gain = Arc::new(ArcSwap::from_pointee(LiveGainFrame::empty(Arc::new(
        EngineSnapshot::empty(44_100),
    ))));
    let mut live_gain_targets = None;
    let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(3);

    let mut worker = EngineWorkerState {
        sr: 44_100,
        is_playing: &is_playing,
        play_start_wait: &play_start_wait,
        target: &target,
        base_frames: &base_frames,
        position_frames: &position_frames,
        duration_frames: &duration_frames,
        snapshot: &snapshot,
        live_gain: &live_gain,
        live_gain_targets: &mut live_gain_targets,
        retired_live_gains: &mut retired_live_gains,
        cache: &cache,
        stretch_cache: &stretch_cache,
        stretch_inflight: &stretch_inflight,
        stretch_tx: &stretch_tx,
        resources: &resources,
        tx: &engine_tx,
        last_timeline: &mut last_timeline,
        last_play_file: &mut last_play_file,
        retired_snapshots: &mut retired_snapshots,
        app_handle: None,
        meter_state: &meter_state,
        meter_generation: &meter_generation,
    };

    handle_stop(&mut worker);
    assert_eq!(worker.base_frames.load(Ordering::Relaxed), 0);
    assert_eq!(worker.position_frames.load(Ordering::Relaxed), 0);
    assert!(worker.last_play_file.is_none());
}

/// 渲染结果推送（`RenderedClipsChanged`）必须换入新快照 —— 这是"原地
/// 等待渲染"解除的唯一机制：产出者发布 → worker 换入包含最新 rendered_pcm
/// 的快照 → 音频回调下一块自动重新判定就绪性并继续播放。
#[test]
fn rendered_clips_changed_swaps_in_a_fresh_snapshot() {
    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, false, None, None);

    let timeline = make_plain_stretch_timeline();
    let (engine_tx, _engine_rx) = mpsc::channel::<EngineCommand>();
    let (stretch_tx, _stretch_rx) = mpsc::channel();

    let resources = ResourceManager::new(engine_tx.clone());
    let cache = resources.cache().clone();
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(8, u64::MAX)));
    let stretch_inflight = Arc::new(Mutex::new(HashSet::new()));
    let snapshot = Arc::new(ArcSwap::from_pointee(EngineSnapshot::empty(44_100)));
    let is_playing = Arc::new(AtomicBool::new(false));
    let play_start_wait = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(None));
    let base_frames = Arc::new(AtomicU64::new(0));
    let position_frames = Arc::new(AtomicU64::new(0));
    let duration_frames = Arc::new(AtomicU64::new(0));
    let meter_state = Arc::new(Mutex::new(HashMap::new()));
    let meter_generation = Arc::new(AtomicU64::new(0));
    let mut last_timeline = Some(Arc::new(timeline.clone()));
    let mut last_play_file = None;
    let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(3);
    let live_gain = Arc::new(ArcSwap::from_pointee(LiveGainFrame::empty(Arc::new(
        EngineSnapshot::empty(44_100),
    ))));
    let mut live_gain_targets = None;
    let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(3);

    let mut worker = EngineWorkerState {
        sr: 44_100,
        is_playing: &is_playing,
        play_start_wait: &play_start_wait,
        target: &target,
        base_frames: &base_frames,
        position_frames: &position_frames,
        duration_frames: &duration_frames,
        snapshot: &snapshot,
        live_gain: &live_gain,
        live_gain_targets: &mut live_gain_targets,
        retired_live_gains: &mut retired_live_gains,
        cache: &cache,
        stretch_cache: &stretch_cache,
        stretch_inflight: &stretch_inflight,
        stretch_tx: &stretch_tx,
        resources: &resources,
        tx: &engine_tx,
        last_timeline: &mut last_timeline,
        last_play_file: &mut last_play_file,
        retired_snapshots: &mut retired_snapshots,
        app_handle: None,
        meter_state: &meter_state,
        meter_generation: &meter_generation,
    };

    // 建立基线快照（模拟播放命令的 update_timeline）。
    handle_update_timeline(&mut worker, timeline.clone());
    let before = snapshot.load_full();
    let before_ptr = Arc::as_ptr(&before) as usize;

    // 渲染线程推送 → 快照必须被替换（等待中的传输层据此恢复播放）。
    //
    // 记下推送前的时间轴分配，用来钉住"不得深拷贝"（见下方断言）。
    let stored_timeline = worker
        .last_timeline
        .as_ref()
        .expect("update_timeline must store a timeline")
        .clone();
    handle_rendered_clips_changed(&mut worker);

    // 时间轴必须是**共享**的同一份分配，而不是被深拷贝一份。
    //
    // 【为什么值得一条测试】`handle_rendered_clips_changed` 由渲染线程**每完成
    // 一个 clip** 推送一次；原实现里 `s.last_timeline.clone()` 是整份
    // `TimelineState` 的深拷贝（含全部 clips 与 params_by_clip 曲线，MB 级），
    // 465 个 clip 的一轮渲染就是 465 次深拷贝。存 `Arc` 后退化为引用计数 +1 ——
    // `Arc::ptr_eq` 正是"没有发生深拷贝"的直接证据。
    assert!(
            Arc::ptr_eq(
                &stored_timeline,
                worker
                    .last_timeline
                    .as_ref()
                    .expect("timeline must survive the refresh")
            ),
            "handle_rendered_clips_changed must reuse the stored timeline allocation, not deep-clone it"
        );

    let after = snapshot.load_full();
    let after_ptr = Arc::as_ptr(&after) as usize;
    assert_ne!(
        before_ptr, after_ptr,
        "a render result push must swap in a freshly built snapshot"
    );

    // 被换下的快照必须仍被暂存区持有。
    //
    // 【为什么是回归锚点】`ArcSwap::store` 等价于 `drop(swap(v))`：它会在
    // **本线程**立刻丢掉旧快照。而旧快照此刻仍被音频回调持有（回调要等到
    // 下一个块才发现换代），于是回调成了最后一个持有者 —— `EngineSnapshot`
    // （含 `Arc<Vec<f32>>` PCM）的析构就落到实时线程上。引用计数 ≥ 2 正是
    // "暂存区还留着它"的证据；若退回 `store`，这里会掉到 1。
    // 见 `crate::rt_retirement`。
    assert!(
        Arc::strong_count(&before) >= 2,
        "retired snapshot must stay retained by the worker instead of being dropped on swap"
    );

    // 无时间线时是安全的空操作（不崩溃、不替换快照）。
    *worker.last_timeline = None;
    handle_rendered_clips_changed(&mut worker);
    assert_eq!(
        Arc::as_ptr(&snapshot.load_full()) as usize,
        after_ptr,
        "without a timeline the refresh is a no-op"
    );
}
