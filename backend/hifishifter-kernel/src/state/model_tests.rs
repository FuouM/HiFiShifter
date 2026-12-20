//! `state/model.rs` 及其各域 `impl` 块的行为测试（自 `model.rs` 内联模块机械外移）。

use super::*;
mod clip_edit_tests;
mod linked_params_tests;
mod migration_tests;
mod split_tests;
mod takes_reverse_tests;
mod tracks_tests;
mod window_tests;

/// 拖放导入的显示名必须是**原始文件名**，而不是磁盘上的 \`import_<uuid>\`。
///
/// 【为什么这条是用户可见的正确性】拖进来的音频块此前一律叫 \`import_a1b2c3d4\`
/// —— 用户在时间线上完全认不出哪个是哪个，而磁盘名恰恰是为了避免同名覆盖才
/// 变成 UUID 的。两者必须分开表达。
#[test]
fn import_audio_item_uses_the_display_name_for_the_clip() {
    let dir = std::env::temp_dir().join(format!("hfs-display-name-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("import_deadbeef.wav");
    std::fs::write(&path, b"RIFF").unwrap();

    let mut timeline = TimelineState::default();
    let track = timeline.add_track(Some("Track".to_string()), None, None);
    timeline.import_audio_item(
        &path.to_string_lossy(),
        Some(track.clone()),
        Some(0.0),
        crate::channel_policy::ChannelResolution::NOOP,
        Some("01 Take.wav"),
    );
    assert_eq!(timeline.clips[0].name, "01 Take.wav");

    // 不传显示名时退回磁盘文件名（按路径导入走这条路）。
    timeline.import_audio_item(
        &path.to_string_lossy(),
        Some(track),
        Some(0.0),
        crate::channel_policy::ChannelResolution::NOOP,
        None,
    );
    assert_eq!(timeline.clips[1].name, "import_deadbeef.wav");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 串行化触及进程级“同步编辑所有 Take”开关的测试：该设置是全局原子，
/// 无 per-test 作用域，并行测试会互相踩踏（一个测试把开关改回 true 时，
/// 另一个正在断言“关闭同步”行为的测试就会读到错误的值）。
pub(super) static SYNC_EDITS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// **内核不得把"用户数据"标记的音高曲线当陈旧分析结果清掉，也不得在读路径上改状态。**
///
/// 【契约（I7）】缓存键的失效只发生在**写者**身上
/// （`invalidate_pitch_caches_for_projection_change`），而 `ensure_params_for_root` 是
/// **读路径**（GUI 每次取参数都会调）—— 它只补长度、只迁移旧键，不比较、不清键。
/// 这条测试同时钉住两件事：
/// 1. 用户曲线（`pitch_edit` / `pitch_orig`）在任何路径下都不得被清空；
/// 2. "键变了"这件事由写者清、由读者留 —— 反过来的话，一次投影不一致会被读放大成
///    每秒数次的整轨重组装（现场 389 条 INVALIDATE / 86 s）。
#[test]
fn a_stale_key_survives_a_read_and_the_writer_clears_it() {
    let mut timeline = TimelineState::default();
    timeline.bpm = 120.;
    timeline.params_by_root_track.insert(
        "root".into(),
        TrackParamsState {
            frame_period_ms: 250.,
            pitch_edit_user_modified: true,
            pitch_orig: vec![57.; 4],
            pitch_edit: vec![60.; 4],
            pitch_orig_key: Some("stale-key".into()),
            ..Default::default()
        },
    );
    timeline.ensure_params_for_root("root");
    let entry = &timeline.params_by_root_track["root"];
    assert!(
        entry.pitch_edit.len() >= 4 && entry.pitch_edit[..4].iter().all(|v| *v == 60.),
        "用户音高曲线必须保留（数组会被补齐到工程长度，但值不得被清掉）：{:?}",
        &entry.pitch_edit[..entry.pitch_edit.len().min(8)]
    );
    assert!(
        entry.pitch_orig[..4].iter().all(|v| *v == 57.),
        "原线不得被清空（它仍是我们手上最可信的一份）：{:?}",
        &entry.pitch_orig[..entry.pitch_orig.len().min(8)]
    );
    // 【读路径无副作用】键仍是那个旧值：`ensure_params_for_root` 不再比较键。
    assert_eq!(
        entry.pitch_orig_key.as_deref(),
        Some("stale-key"),
        "读路径不得改键 —— 失效归写者"
    );

    // 【写者清它】投影算出来的键与记着的那个不符 ⇒ 作废（重分析才会发生）。
    assert_eq!(timeline.invalidate_pitch_caches_for_projection_change(), 1);
    let entry = &timeline.params_by_root_track["root"];
    assert!(
        entry.pitch_orig_key.is_none(),
        "写者必须清掉过期键，否则重分析不会发生"
    );
    assert!(
        entry.pitch_orig[..4].iter().all(|v| *v == 57.),
        "失效 ≠ 用户数据消失"
    );
}
/// 算法 id 是前后端与工程文件共用的规范字符串：必须与 serde 的 wire 形式
/// 逐字一致，且能往返解析。
#[test]
fn pitch_algo_id_round_trips_and_accepts_historical_aliases() {
    for algo in [
        PitchAnalysisAlgo::WorldDll,
        PitchAnalysisAlgo::NsfHifiganOnnx,
        PitchAnalysisAlgo::VocalShifterVslib,
        PitchAnalysisAlgo::None,
        PitchAnalysisAlgo::Unknown,
    ] {
        assert_eq!(PitchAnalysisAlgo::from_id(algo.id()), algo);
        assert_eq!(
            serde_json::to_string(&algo).unwrap(),
            format!("\"{}\"", algo.id()),
            "规范 id 与 serde 取值必须一致（工程文件 / 前端都按它读写）"
        );
    }

    // 历史别名（旧工程与前端都出现过）。
    assert_eq!(
        PitchAnalysisAlgo::from_id("nsf_hifigan"),
        PitchAnalysisAlgo::NsfHifiganOnnx
    );
    assert_eq!(
        PitchAnalysisAlgo::from_id("vocalshifter_vslib"),
        PitchAnalysisAlgo::VocalShifterVslib
    );

    // 不认识的字符串归入 `Unknown` 而**不是**直接给默认值：先把"不认识"
    // 记下来，回退口径由 `effective` 一处决定。
    assert_eq!(
        PitchAnalysisAlgo::from_id("world_onnx_2027"),
        PitchAnalysisAlgo::Unknown
    );
}

/// 工程里存着一个本构建不认识的算法名时，必须按**工程默认算法**执行，
/// 而不是 WORLD。
///
/// 回归对象：`SynthPipelineKind::from_track_algo` 曾用 `_ => WorldVocoder`
/// 兜底，于是未知算法被静默渲染成 WORLD 声码器，而前端下拉按同一规则
/// 显示的是 nsf-hifigan —— 界面与声音对不上。
#[test]
fn unknown_pitch_algo_degrades_to_the_default_not_to_world() {
    let unknown = PitchAnalysisAlgo::Unknown;

    assert_eq!(unknown.effective(), PitchAnalysisAlgo::default());
    assert_eq!(
        SynthPipelineKind::from_track_algo(&unknown),
        SynthPipelineKind::from_track_algo(&PitchAnalysisAlgo::NsfHifiganOnnx),
        "未知算法与默认算法必须走同一条合成链路"
    );
    assert_ne!(
        SynthPipelineKind::from_track_algo(&unknown),
        SynthPipelineKind::WorldVocoder,
        "未知算法不得落到 WORLD"
    );
}

#[test]
fn check_source_files_changed_uses_persisted_fingerprint_after_open_baseline_refresh() {
    let test_path = std::env::temp_dir().join(format!(
        "hifishifter_fingerprint_check_{}.bin",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&test_path);

    // 保存工程时磁盘上是内容 A。
    std::fs::write(&test_path, b"content-A").unwrap();
    let saved_fingerprint =
        crate::audio_utils::compute_file_fingerprint(&test_path).expect("fingerprint A");

    // 关闭工程后，用户在资源管理器中用内容 B 替换了同名文件。
    std::fs::write(&test_path, b"content-B-different").unwrap();

    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("A".into()),
        Some(0.0),
        Some(1.0),
        Some(test_path.display().to_string()),
    );

    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        // 模拟打开工程后的状态：持久化指纹仍是 A，但 mtime/size 已按 B 刷新。
        let meta = std::fs::metadata(&test_path).unwrap();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        clip.source_file_fingerprint = Some(saved_fingerprint);
        clip.source_file_size = Some(meta.len());
        clip.source_file_mtime = mtime;
        clip.sync_take_from_flat();
    }

    let changed = tl.check_source_files_changed().changed;
    assert!(
        changed.iter().any(|item| {
            item.clip_id == clip_id
                && item.source_path == test_path.display().to_string()
                && item.change == "modified"
        }),
        "fingerprint change must be detected even when mtime/size match the just-opened file"
    );

    // 用户重新加载 B 后，运行时指纹更新为 B，不应再报告变更。
    if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
        clip.source_file_fingerprint = crate::audio_utils::compute_file_fingerprint(&test_path);
        clip.sync_take_from_flat();
    }
    let changed = tl.check_source_files_changed().changed;
    assert!(
        changed.is_empty(),
        "same fingerprint must not report a change"
    );

    let _ = std::fs::remove_file(&test_path);
}

/// **读路径不得按值归一化**：VocalShifter 形状的导入（pitch_edit 是目标、
/// pitch_orig 初始为空）在第一次 ensure_params_for_root 之后目标必须原样保留。
#[test]
fn a_dense_pitch_target_survives_ensure_params_for_root() {
    let mut timeline = TimelineState::default();
    let target: Vec<f32> = (0..40).map(|i| 60.0 + (i % 5) as f32).collect();
    timeline.params_by_root_track.insert(
        "root".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_edit: target.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    timeline.ensure_params_for_root("root");
    {
        let entry = &timeline.params_by_root_track["root"];
        assert_eq!(
            entry.pitch_edit[..40],
            target[..],
            "the first read must not zero an imported pitch target"
        );
        assert!(entry.pitch_edit_user_modified);
    }
    let first_edit = timeline.params_by_root_track["root"].pitch_edit.clone();
    let first_orig = timeline.params_by_root_track["root"].pitch_orig.clone();
    timeline.ensure_params_for_root("root");
    let entry = &timeline.params_by_root_track["root"];
    assert_eq!(
        entry.pitch_edit, first_edit,
        "a second read must change nothing"
    );
    assert_eq!(
        entry.pitch_orig, first_orig,
        "a second read must change nothing"
    );
}

/// **target == orig 是合法目标**：读路径不得把“和原线相等”当没编辑。
#[test]
fn ensure_params_for_root_never_normalises_a_target_equal_to_the_original() {
    let mut timeline = TimelineState::default();
    let curve: Vec<f32> = (0..40).map(|i| 60.0 + i as f32 * 0.01).collect();
    timeline.params_by_root_track.insert(
        "root".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: curve.clone(),
            pitch_edit: curve.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    timeline.ensure_params_for_root("root");
    timeline.ensure_params_for_root("root");
    let entry = &timeline.params_by_root_track["root"];
    assert_eq!(entry.pitch_edit[..40], curve[..]);
    assert!(
        entry.pitch_edit_user_modified,
        "an explicit target equal to the analysis baseline is still an edit"
    );
}

/// 加载迁移：旧 dense 副本整条清零；sparse 的目标（中间有 0 洞）即使个别帧等于
/// 原线也必须原样保留。
#[test]
fn legacy_dense_pitch_edit_normalises_only_the_whole_curve_copy_shape() {
    let mut timeline = TimelineState::default();
    let dense: Vec<f32> = (0..8).map(|i| 55.0 + i as f32).collect();
    timeline.params_by_root_track.insert(
        "dense".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: dense.clone(),
            pitch_edit: dense.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    let sparse_orig = vec![60.0f32; 8];
    let mut sparse_edit = sparse_orig.clone();
    sparse_edit[4] = 0.0;
    timeline.params_by_root_track.insert(
        "sparse".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_orig: sparse_orig.clone(),
            pitch_edit: sparse_edit.clone(),
            pitch_edit_user_modified: true,
            ..Default::default()
        },
    );
    let cleared = timeline.migrate_legacy_dense_pitch_edit();
    assert_eq!(cleared, 1);
    let dense_entry = &timeline.params_by_root_track["dense"];
    assert!(dense_entry.pitch_edit.iter().all(|value| *value == 0.0));
    assert!(!dense_entry.pitch_edit_user_modified);
    assert_eq!(
        timeline.params_by_root_track["sparse"].pitch_edit,
        sparse_edit
    );
    assert!(timeline.params_by_root_track["sparse"].pitch_edit_user_modified);
}

/// 拉伸后重算 user-modified 不能用 `|edit - orig|`：target 恰好等于原线时
/// 仍然是显式目标（旧实现会在此处把标记清成 false）。
#[test]
fn stretch_keeps_a_target_equal_to_the_original() {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    tl.add_clip(
        Some(track_id.clone()),
        Some("StretchEqual".into()),
        Some(1.0),
        Some(2.0),
        Some("C:/audio/a.wav".into()),
    );
    let root_track_id = tl.resolve_root_track_id(&track_id).unwrap();
    tl.ensure_params_for_root(&root_track_id);
    {
        let entry = tl.params_by_root_track.get_mut(&root_track_id).unwrap();
        let len = entry.pitch_edit.len();
        entry.pitch_orig = vec![60.0f32; len];
        entry.pitch_edit = vec![60.0f32; len];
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
    assert!(
        entry.pitch_edit_user_modified,
        "target == orig must stay an explicit target after a stretch"
    );
    assert!((entry.pitch_edit[0] - 60.0).abs() < 1e-4);
}
