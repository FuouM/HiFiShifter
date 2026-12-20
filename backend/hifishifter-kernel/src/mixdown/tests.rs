use super::build_loop_tiled_segment;
use super::*;

/// 用例里的固定内容身份（内容不变 ⇒ 身份不变）。
pub(super) fn test_identity() -> SourceIdentity {
    SourceIdentity {
        version: 0,
        stamp: 0,
    }
}

/// 【导出复用整 Clip 渲染缓存】往返契约。
///
/// 三趟渲染分别钉住三件事：
/// - A 首次渲染 → **回填**磁盘缓存（`contains_rendered` 为真）；
/// - B 命中复用 → 与 A **逐样本一致**（复用不得改变导出音频）；
/// - C 用哨兵条目覆盖缓存 → 结果**必须改变**（证明读取路径真的生效，
///   而不是"看起来命中、实际照旧渲染"）。
///
/// 【夹具为什么这样取】复用门禁要求"导出此刻要产出的那段音频 == 缓存里存的那段"：
/// 非 Loop、无前导静音、`playback_rate == 1`、非气声 / 非张力，且 segment 长度
/// 恰好等于 clip 局部帧数（源窗口与 clip 长度对齐到帧网格即可满足）。
/// `pitch_edit_user_modified = true` 让该 clip 参与渲染（于是有缓存键），
/// 而 `pitch_edit == pitch_orig` 让处理器在"范围内无用户编辑"时**提前返回**
/// `Ok(false)` —— 测试因此不依赖任何合成后端（ONNX / 模型）是否可用。
/// 复用类测试的互斥锁。
///
/// 【为什么需要】渲染缓存的目录/开关是**进程级全局**（`render_cache::init` /
/// `apply_settings`），而 `cargo test` 并行运行：两个复用测试各自指定自己的临时
/// 目录时会互相改走对方 —— A 刚把条目写进 X，B 却去 Y 读，表现为"偶发未命中"
/// （实测 3/8 失败；诊断显示读到的是另一个测试的目录）。
/// 只有这两个测试会碰渲染缓存，因此一把模块内互斥即可；取锁顺序统一为
/// "先缓存锁、后 `render_key::test_locks` 的读锁"。
pub(super) static REUSE_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 导出复用测试的夹具：0.5s @44.1k 立体声源 + 一个"需要处理器渲染"的 clip。
///
/// `clip_id` 决定缓存键（不同 id ⇒ 不同键，便于各断言互不干扰）；
/// `breath_enabled` 打开气声（渲染器已是 NSF-HiGAN，只需 extra_params 开关）。
pub(super) fn reuse_test_timeline(
    source_path: &str,
    clip_id: &str,
    breath_enabled: bool,
) -> crate::state::TimelineState {
    use crate::state::{Clip, TimelineState};

    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    // 让该 clip 参与处理器渲染（⇒ 有缓存键）：算法非 Bypass + 用户改过曲线。
    tl.tracks[0].pitch_analysis_algo = crate::state::PitchAnalysisAlgo::NsfHifiganOnnx;
    let mut entry = crate::state::TrackParamsState::default();
    entry.pitch_edit_user_modified = true;
    entry.frame_period_ms = 5.0;
    // 曲线相等 ⇒ 范围内"无用户编辑" ⇒ 处理器提前返回 Ok(false)（不需要模型）。
    entry.pitch_edit = vec![60.0; 8];
    entry.pitch_orig = vec![60.0; 8];
    if breath_enabled {
        entry.extra_params.insert("breath_enabled".to_string(), 1.0);
    }
    tl.params_by_root_track.insert(track_id.clone(), entry);

    let clip = Clip {
        loop_period_sec: None,
        id: clip_id.to_string(),
        group_id: None,
        track_id: track_id.clone(),
        name: "V".to_string(),
        start_sec: 0.0,
        length_sec: 0.5,
        color: "#000000".to_string(),
        takes: vec![],
        active_take_id: None,
        clip_playback_rate: 1.0,
        source_path: Some(source_path.to_string()),
        source_path_relative: None,
        duration_sec: Some(0.5),
        duration_frames: Some(22_050),
        source_sample_rate: Some(44_100),
        source_channels: Some(2),
        source_file_mtime: None,
        source_file_size: None,
        source_file_fingerprint: None,
        content_id: None,
        content_identity: None,
        waveform_preview: None,
        pitch_range: None,
        gain: 1.0,
        clip_gain: 1.0,
        muted: false,
        source_start_sec: 0.0,
        source_end_sec: 0.5,
        playback_rate: 1.0,
        reversed: false,
        channel_mode: 0,
        loop_enabled: false,
        snap_offset_sec: 0.0,
        fade_in_sec: 0.0,
        fade_out_sec: 0.0,
        fade_in_shape: 0.0,
        fade_out_shape: 0.0,
        fade_in_dir: 0.0,
        fade_out_dir: 0.0,
        fade_in_s: 0.0,
        fade_out_s: 0.0,
        fade_in_curve: String::new(),
        fade_out_curve: String::new(),
        auto_fade_in_sec: 0.0,
        auto_fade_out_sec: 0.0,
        extra_curves: None,
        extra_params: None,
        formant_morph: None,
        midi_note_data: None,
        midi_fill_gaps: false,
        midi_take: None,
    };
    tl.clips.push(clip);
    tl.normalize_clip_takes();
    tl
}

/// WP-2b：**按窗口取源**的判据。
///
/// 这组用例钉的是同一件事的三个面：窗口化的渲染必须与整份源**逐样本一致**；
/// 窗口不够时必须**响亮地失败**（而不是悄悄少读一段）；以及"媒体总时长"必须来自
/// `total_frames` 而不是窗口长度。
mod source_window;

/// 宿主 PCM 注入的真实音频断言。
mod host_pcm;

mod clip_cache;
mod loop_tiling;
mod render_modes;

// ── 导出编码（render_mixdown_to_file）────────────────────────────────
// 覆盖 WAV 16/32f、FLAC（魔数 + 无损回读）、MP3（ID3 + Xing 头 + 解码
// 往返）、Mono 下混、取消与 MP3 采样率硬校验。
mod encode_render;
