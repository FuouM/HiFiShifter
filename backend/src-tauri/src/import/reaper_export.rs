//! Convert selected HiFiShifter clips into REAPERMedia clipboard data.

use crate::reaper_parser::{
    item_time_to_take_env_u, ReaperData, ReaperEnvelope, ReaperIgnTempo, ReaperItem,
    ReaperMidiEvent, ReaperMidiSourceData, ReaperSource, ReaperTrack,
};
use crate::state::{Clip, ClipTake, TimelineState};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct ReaperExportResult {
    pub bytes: Vec<u8>,
    pub exported_clip_count: usize,
    pub skipped_clip_count: usize,
    pub track_count: usize,
}

/// 写出 FADEIN/FADEOUT 数组。
///
/// 布局对照 REAPER 7.x 实测样本（详见 reaper_parser::reaper_fade_shape_dir）：
/// `[shape, 手动长度, 自动交叉淡化长度, 取整形状(镜像槽), 自动selector, 曲率dir, 0]`。
/// 索引 3 在官方样本中存放取整后的基础形状（如形状 1.1 时写 1），保持一致；
/// 第二曲率参数（索引 6）语义未公开，固定写 0。
/// 手动/自动分别来自 Clip 的 `fade_*_sec` 与 `auto_fade_*_sec`，
/// 与应用内"有效 fade"模型一一对应，不再像旧实现那样合并成一个手动值。
pub(crate) fn fade_values(
    shape: f64,
    dir: f64,
    manual_length_sec: f64,
    auto_length_sec: f64,
) -> Vec<f64> {
    let shape = if shape.is_finite() { shape } else { 0.0 };
    let mirror_base = shape.trunc().clamp(0.0, 255.0);
    vec![
        shape,
        manual_length_sec.max(0.0),
        auto_length_sec.max(0.0),
        mirror_base,
        if auto_length_sec > 1e-9 { 1.0 } else { 0.0 },
        dir.clamp(-1.0, 1.0),
        0.0,
    ]
}

fn source_bounds(take: &ClipTake, clip_length_sec: f64) -> (f64, f64) {
    // 正放：保留负 source_start（导出为负 SOFFS = REAPER 左延伸 item 的前导静音）。
    // 倒放走 SECTION 域（RPP 的 SECTION STARTPOS 不能为负），钳制到 ≥0。
    let start = if take.reversed {
        take.source_start_sec.max(0.0)
    } else {
        take.source_start_sec
    };
    let mut end = take.source_end_sec.max(start);
    if end <= start {
        end = take
            .duration_sec
            .filter(|duration| *duration > start)
            .unwrap_or_else(|| start + clip_length_sec * take.playback_rate.max(0.01) as f64);
    }
    (start, end.max(start))
}

/// Map a media source path to the SOURCE type REAPER accepts.
///
/// REAPER only recognises WAVE, MP3 and FLAC as named audio source types.
/// Video containers and every other format (WMA, OGG, M4A, etc.) must be
/// written as VIDEO, otherwise REAPER fails to parse the clipboard data.
fn reaper_source_type(path: &str) -> &'static str {
    let path = std::path::Path::new(path);

    if hifishifter_kernel::media::is_video_extension(path) {
        return "VIDEO";
    }

    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("wav") => "WAVE",
        Some(ext) if ext.eq_ignore_ascii_case("mp3") => "MP3",
        Some(ext) if ext.eq_ignore_ascii_case("flac") => "FLAC",
        _ => "VIDEO",
    }
}

/// 构造 take 的 `<SOURCE>` 块。
///
/// `section` = `Some((mode, start, length))` ⇒ 写成 `SECTION` 包装；`None` ⇒ 裸媒体源。
/// `MODE` 的位语义见 `hifishifter_kernel::take_geometry`（真机读数表）。
fn audio_source(take: &ClipTake, section: Option<(i32, f64, f64)>) -> ReaperSource {
    let path = take.source_path.clone().unwrap_or_default();
    let mut source = ReaperSource::new();
    match section {
        Some((mode, start_sec, length_sec)) => {
            source.source_type = "SECTION".to_string();
            source.file_path = path;
            source.section_mode = mode;
            source.section_start_sec = Some(start_sec);
            source.section_length_sec = Some(length_sec.max(0.0));
        }
        None => {
            source.source_type = reaper_source_type(&path).to_string();
            source.file_path = path;
        }
    }
    source
}

fn midi_source(take: &ClipTake, bpm: f64) -> ReaperSource {
    let data = take.midi_take.as_ref();
    let ppq = data
        .map(|data| data.ticks_per_beat.max(1) as u32)
        .unwrap_or(960)
        .clamp(24, 32767);
    let owned_notes;
    let notes: &[hifishifter_kernel::midi_import::MidiNoteEvent] = if let Some(data) = data {
        owned_notes = if data.has_pitch_source() {
            data.baked_notes()
        } else {
            data.notes.clone()
        };
        owned_notes.as_slice()
    } else {
        take.midi_note_data.as_deref().unwrap_or(&[])
    };
    let mut events: Vec<ReaperMidiEvent> = Vec::new();
    let mut raw_events: Vec<(u64, u8, u8, u8)> = Vec::new();

    for note in notes {
        let note_number = note.note.clamp(0.0, 127.0).round() as u8;
        let velocity = note.velocity;
        let channel = note.channel.min(15);
        let start_tick =
            (note.start_sec.max(0.0) * ppq as f64 * bpm.max(1.0) / 60.0).round() as u64;
        let end_tick = ((note.end_sec.max(note.start_sec) * ppq as f64 * bpm.max(1.0) / 60.0)
            .round() as u64)
            .max(start_tick);
        raw_events.push((start_tick, 0x90 | channel, note_number, velocity));
        raw_events.push((end_tick, 0x80 | channel, note_number, 0));
    }

    // 【表情事件必须跟着走】CC/弯音/程序切换/触后是 MIDI 内容的一半；此前只写
    // 音符，RPP 往返后所有表情都消失（用户听到的是“没有揉弦/踏板”的干声）。
    if let Some(data) = data {
        let tick_at =
            |sec: f64| -> u64 { (sec.max(0.0) * ppq as f64 * bpm.max(1.0) / 60.0).round() as u64 };
        for event in &data.expression {
            let tick = tick_at(event.time_sec);
            let (status, data1, data2) = match &event.kind {
                hifishifter_kernel::midi_take::MidiExpressionKind::ControlChange {
                    channel,
                    controller,
                    value,
                } => (0xB0 | channel.min(&15), *controller & 0x7F, *value & 0x7F),
                hifishifter_kernel::midi_take::MidiExpressionKind::PitchBend { channel, value } => {
                    let raw = (*value as i32 + 8192).clamp(0, 16383) as u16;
                    (
                        0xE0 | channel.min(&15),
                        (raw & 0x7F) as u8,
                        ((raw >> 7) & 0x7F) as u8,
                    )
                }
                hifishifter_kernel::midi_take::MidiExpressionKind::ProgramChange {
                    channel,
                    program,
                } => (0xC0 | channel.min(&15), *program & 0x7F, 0),
                hifishifter_kernel::midi_take::MidiExpressionKind::ChannelAftertouch {
                    channel,
                    value,
                } => (0xD0 | channel.min(&15), *value & 0x7F, 0),
                hifishifter_kernel::midi_take::MidiExpressionKind::PolyAftertouch {
                    channel,
                    key,
                    value,
                } => (0xA0 | channel.min(&15), *key & 0x7F, *value & 0x7F),
                // 3 字节 RPP E 行表达不了 SysEx/Meta；它们仍保留在 Take 里，
                // 只是不写进这一类事件流（不伪造数据）。
                _ => continue,
            };
            raw_events.push((tick, status, data1, data2));
        }
    }

    raw_events.sort_by_key(|event| (event.0, event.1));
    let mut cumulative_tick = 0_u64;
    for (tick, status, data1, data2) in raw_events {
        events.push(ReaperMidiEvent {
            tick_offset: tick.saturating_sub(cumulative_tick),
            status,
            data1,
            data2,
        });
        cumulative_tick = tick;
    }

    let mut source = ReaperSource::new();
    source.source_type = "MIDI".to_string();
    source.midi_source = Some(ReaperMidiSourceData {
        ticks_per_qn: ppq,
        events,
        igntempo: Some(ReaperIgnTempo {
            ignore_project: false,
            tempo: bpm.max(1.0),
            beats: 4,
            beat_note: 4,
        }),
    });
    source
}

fn fill_reaper_take(
    dest: &mut crate::reaper_parser::ReaperTake,
    take: &ClipTake,
    clip_length_sec: f64,
    bpm: f64,
    is_item_default: bool,
    output_playback_rate: f32,
    // Item 级增益（`Clip::clip_gain`）；写进 `VOLPAN[0]`。
    //
    // 【为什么必须分开写】REAPER 的 item 增益与 take 增益是两个字段、两个旋钮。
    // 此前这里把 clip 的唯一增益写进 `VOLPAN[2]`（take 音量），于是用户在
    // HiFiShifter 里拧的旋钮回到 REAPER 里跑到 take 上，item 旋钮始终是 0 dB。
    item_gain: f32,
) -> bool {
    let rate = output_playback_rate.clamp(0.01, 100.0) as f64;
    dest.name = take.name.clone();
    // REAPER 的字段语义：
    // - Item 默认 take：`VOLPAN <item trim> <pan> <take volume> <pan law>`。
    // - 显式 take：`TAKEVOLPAN <pan> <take volume> <pan law>`，
    //   默认值为 `0 1 -1`；不能沿用 Item 默认 take 的四元组写法。
    dest.vol_pan = if is_item_default {
        vec![item_gain as f64, 0.0, take.gain as f64, -1.0]
    } else {
        vec![0.0, take.gain as f64, -1.0]
    };
    dest.play_rate = vec![rate, 1.0, 0.0, -1.0, 0.0, 0.0025];
    // 声道模式回写（0..=4 与 REAPER CHANMODE 一一对应）：
    // 导入时 ≥5 的多声道编码已降级为本工程五模式，导出无法还原原始编码，
    // 属预期行为。
    dest.chan_mode =
        hifishifter_kernel::channel_mode::TakeChannelMode::to_reaper_chanmode(take.channel_mode);

    let has_midi = take
        .midi_take
        .as_ref()
        .is_some_and(|data| !data.notes.is_empty())
        || take
            .midi_note_data
            .as_ref()
            .is_some_and(|notes| !notes.is_empty());
    if has_midi {
        dest.s_offs = 0.0;
        dest.source = Some(midi_source(take, bpm));
        return true;
    }

    let source_path = take.source_path.as_deref().unwrap_or("").trim();
    if source_path.is_empty() {
        return false;
    }

    // 媒体总长：倒放镜像轴的唯一来源（take 自带时长优先，其次帧数 ÷ 采样率）。
    let media_dur = take
        .duration_sec
        .filter(|d| d.is_finite() && *d > 1e-9)
        .or_else(|| {
            take.duration_frames
                .zip(take.source_sample_rate)
                .filter(|(frames, sr)| *sr > 0 && *frames > 0)
                .map(|(frames, sr)| frames as f64 / sr as f64)
        });

    if take.reversed && take.loop_enabled {
        if let Some(d) = media_dur {
            // 倒放 + Loop：宿主的 `MODE 3` 让**源就是整份媒体**（回绕域天然正确，
            // 与引擎"循环原始音频文件"语义一致），相位由镜像 `SOFFS` 承载。
            let anchor = take.source_end_sec.min(d).rem_euclid(d);
            dest.s_offs = (d - anchor).rem_euclid(d);
            dest.source = Some(audio_source(
                take,
                Some((
                    hifishifter_kernel::take_geometry::SECTION_MODE_WHOLE_SOURCE
                        | hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED,
                    0.0,
                    anchor,
                )),
            ));
            return true;
        }
        // 媒体时长未知：退化为下方通用反向路径（尽力而为）。
    }

    let (start, end) = source_bounds(take, clip_length_sec);
    let source_span = (end - start).max(0.0);

    if take.reversed {
        // 倒放（非 Loop）：宿主自己的编码 —— `MODE 3`（整份媒体 + 反向）+
        // 镜像 `SOFFS = D − 正向窗口终点`（REAPER 7.85 的 `Toggle take reverse`）。
        // 媒体总长读不出来时退回 `MODE 2`（段内反向、`SOFFS 0`）：同样是宿主认得的
        // 结构，只是镜像轴改由段端点自己承担。
        let (mode, section_start, s_offs) = match media_dur.filter(|d| end <= *d + 1e-9) {
            Some(axis) => (
                hifishifter_kernel::take_geometry::SECTION_MODE_WHOLE_SOURCE
                    | hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED,
                0.0,
                (axis - end).max(0.0),
            ),
            None => (
                hifishifter_kernel::take_geometry::SECTION_MODE_REVERSED,
                start,
                0.0,
            ),
        };
        dest.s_offs = s_offs;
        dest.source = Some(audio_source(take, Some((mode, section_start, source_span))));
    } else {
        // 正向：plain SOURCE + SOFFS 承载进入锚点（可为负 = 前导静音）。
        // Loop 的回绕发生在整个媒体文件上（REAPER 原生 Loop source 语义），
        // 无需 SECTION；非 Loop 超出媒体的 LENGTH 部分由 REAPER 渲染静音。
        dest.s_offs = start;
        dest.source = Some(audio_source(take, None));
    }
    true
}

fn build_item(
    clip: &Clip,
    bpm: f64,
    curves: &ClipExportCurves,
    qn_at: &dyn Fn(f64) -> f64,
) -> Option<ReaperItem> {
    let mut working = clip.clone();
    working.normalize_takes();
    if working.takes.is_empty() {
        return None;
    }
    let active_idx = working.active_take_index().min(working.takes.len() - 1);

    let mut item = ReaperItem::default();
    item.position = working.start_sec.max(0.0);
    item.length = working.length_sec.max(0.001);
    // 双时基（原生形态）：POSITION/LENGTH 附带 QN 值（Tempo Map 积分）。
    item.position_qn = Some(qn_at(item.position));
    item.length_qn = Some(qn_at(item.position + item.length) - item.position_qn.unwrap_or(0.0));
    // SnapOffset：相对 Clip 起点的偏移，与 REAPER SNAPOFFS 同语义直传。
    item.snap_offs = working.snap_offset_sec.max(0.0);
    // LOOP 是 REAPER 的 Item 级标志：多 take Clip 各 take 的 loop_enabled
    // 不同时，往返只能保留 active take 的值（导入端也按 item 级读取并共享
    // 给全部 take）。这是 RPP 格式的表达力边界，非实现遗漏。
    item.is_loop = working.takes[active_idx].loop_enabled;
    item.all_takes = false;
    // 手动长度与自动交叉淡化长度分槽写出（REAPER 索引 1 / 索引 2 +
    // selector），形状与曲率原样导出，保证 REAPER 渲染与应用一致。
    item.fade_in = fade_values(
        working.fade_in_shape,
        working.fade_in_dir,
        working.fade_in_sec,
        working.auto_fade_in_sec,
    );
    item.fade_out = fade_values(
        working.fade_out_shape,
        working.fade_out_dir,
        working.fade_out_sec,
        working.auto_fade_out_sec,
    );
    item.mute = vec![if working.muted { 1 } else { 0 }, 0];
    item.selected = false;

    let active_take = working.takes[active_idx].clone();
    // RPP 格式没有 Item 级 PLAYRATE 行：take 的 PLAYRATE 就是该 take 的
    // 有效播放速率（导入端也按此读取）。因此：
    // - default take（= active take）必须写 **组合有效速率**
    //   `clip_rate × take_rate` —— 与 develop 单窗口时代导出
    //   `clip.playback_rate` 的行为一致，否则带速率的 item 往返即丢速；
    // - 显式 take 同样写各自组合速率，保证在 REAPER 里切换 take 时
    //   听到的速度与 HiFiShifter 渲染一致。
    let clip_rate = if working.clip_playback_rate.is_finite() && working.clip_playback_rate > 1e-6 {
        working.clip_playback_rate
    } else {
        1.0
    };
    let combined_rate_f32 = clip_rate * active_take.playback_rate;
    let combined_rate = combined_rate_f32 as f64;
    if !fill_reaper_take(
        &mut item.default_take,
        &active_take,
        working.length_sec,
        bpm,
        true,
        combined_rate_f32,
        working.clip_gain,
    ) {
        return None;
    }

    // ── 音高参数线 → 活跃 take 的 PITCHENV（default take 的 ITEM 直属块） ──
    // 坐标为 take 媒体时间 u = (t − item_pos) × |PLAYRATE[0]|（唯一转换点
    // item_time_to_take_env_u）；值不钳制（REAPER PIT 值域无限制）。
    // MIDI take 不写音高包络（HiFiShifter 音高线基于音频分析，MIDI take
    // 的 PIT 包络在 REAPER 中无对应渲染语义）。
    if active_take.midi_note_data.is_none() && active_take.midi_take.is_none() {
        if let Some(env) = build_take_pitch_envelope(curves, item.length, combined_rate) {
            item.default_take.envelopes.push(env);
        }
    }

    // 显式 TAKE 块列出除 active 之外的全部 take（active 已由 default_take
    // 承载）。此前实现固定 skip(1)：当 active 不是第一个 take 时会把
    // active 重复写一份、而真正的第一个 take 被静默丢弃，再导入即得到
    // 错误的 take 集合。所有显式 take 均不打 SEL 标记 —— 导入端在无 SEL
    // 时回退到 default_take，恰好还原当前 active 选择。
    for (idx, take) in working.takes.iter().enumerate() {
        if idx == active_idx {
            continue;
        }
        let mut dest = crate::reaper_parser::ReaperTake::default();
        if fill_reaper_take(
            &mut dest,
            take,
            working.length_sec,
            bpm,
            false,
            clip_rate * take.playback_rate,
            working.clip_gain,
        ) {
            dest.selected = false;
            item.takes.push(dest);
        }
    }

    Some(item)
}

// ─── 参数线 → REAPER 包络 ────────────────────────────────────────────────────

// 精简容差与断点算法**只有一份**：`hifishifter_kernel::pitch_bridge`。
// 导出与插件桥接共用同一份，否则"导出听起来对、插件里听起来不对"。
use hifishifter_kernel::pitch_bridge::{
    simplify_breakpoints, SIMPLIFY_TOLERANCE_PAN, SIMPLIFY_TOLERANCE_PITCH,
    SIMPLIFY_TOLERANCE_VOLUME,
};

/// 每个导出 Clip 的参数线视图（命令层从 live timeline 预解析后传入）。
///
/// 所有切片以"帧 0 = clip 起点"对齐；帧周期统一 `frame_period_ms`。
#[derive(Debug, Clone, Default)]
pub struct ClipExportCurves {
    pub frame_period_ms: f64,
    /// 逐帧半音偏移；**0 = 该帧不做音高修正**（无声/未分析/未编辑帧）。
    pub pitch_offset: Option<Vec<f32>>,
    /// volume 倍率切片（相对轨道推子，默认 1.0）。
    pub volume: Option<Vec<f32>>,
    /// pan 切片（默认 0.0，−1..1）。
    pub pan: Option<Vec<f32>>,
}

impl ClipExportCurves {
    /// 是否携带任何包络数据。
    pub fn is_empty(&self) -> bool {
        self.pitch_offset.is_none() && self.volume.is_none() && self.pan.is_none()
    }
}

fn curve_default_value(key: &str) -> f32 {
    if key == "pan" {
        0.0
    } else {
        1.0
    }
}

/// 曲线切片（帧 0 = clip 起点），不足处补参数默认值。
///
/// 【`start_frame` 必须来自 `frame_grid::clip_frame_window`】与
/// `extract_linked_params_from_root_range` 同一个**定位**窗口：帧 k 代表 k·fp。
/// 自己写一遍 `floor` 会让整条曲线早一帧（见 `frame_grid` 模块文档）。
fn slice_curve_with_default(
    curve: &[f32],
    start_frame: usize,
    count: usize,
    default: f32,
) -> Vec<f32> {
    (0..count)
        .map(|i| curve.get(start_frame + i).copied().unwrap_or(default))
        .collect()
}

/// 为导出 clip 预解析参数线视图（渲染同款合并语义：
/// `clip.extra_curves[key]` 按 key 覆盖根轨道曲线）。
pub fn build_clip_export_curves(timeline: &TimelineState, clip: &Clip) -> ClipExportCurves {
    let root = timeline.resolve_root_track_id(&clip.track_id);
    let root_entry = root
        .as_deref()
        .and_then(|id| timeline.params_by_root_track.get(id));
    // Compose（合成）门控，与渲染端同语义：根轨道未开启 Compose 时音高
    // 曲线不参与渲染，REAPER 剪贴板同样不做音高参数的转换与输出 —— 否则
    // 导出的是渲染中根本不生效的陈旧数据。子轨道沿 parent 链回溯**根轨
    // 道**的 Compose 判定（子轨自身的开关不参与）；根轨道不存在时视为
    // 关闭（无从提供权威音高数据）。
    let root_compose_enabled = root
        .as_deref()
        .and_then(|id| timeline.tracks.iter().find(|t| t.id == id))
        .map(|t| t.compose_enabled)
        .unwrap_or(false);
    let frame_period_ms = root_entry
        .map(|entry| entry.frame_period_ms.max(0.1))
        .unwrap_or(5.0);
    // 与音高同一条换算（`frame_grid`）：音量/声像切片也要落在组装侧写入的那几帧上，
    // 否则导出包络与音高包络相差一帧 —— 同一个片段的两条包络对不上。
    let (start_frame, end_frame) = hifishifter_kernel::frame_grid::clip_frame_window(
        clip.start_sec,
        clip.length_sec,
        frame_period_ms,
    );
    let frame_count = end_frame - start_frame;

    let merged_curve = |key: &str| -> Option<Vec<f32>> {
        // 渲染同款合并：clip.extra_curves[key] 覆盖 root[key]（整 key 覆盖）；
        // volume 兼容旧 `hifigan_volume` key（common_volume_curve_for_clip 同款）。
        let legacy_key = if key == "volume" {
            Some("hifigan_volume")
        } else {
            None
        };
        let clip_override = clip
            .extra_curves
            .as_ref()
            .and_then(|c| c.get(key).or_else(|| legacy_key.and_then(|k| c.get(k))));
        let root_curve = root_entry.and_then(|e| {
            e.extra_curves
                .get(key)
                .or_else(|| legacy_key.and_then(|k| e.extra_curves.get(k)))
        });
        let curve = clip_override.or(root_curve)?;
        Some(slice_curve_with_default(
            curve,
            start_frame,
            frame_count,
            curve_default_value(key),
        ))
    };

    ClipExportCurves {
        frame_period_ms,
        volume: merged_curve("volume"),
        pan: merged_curve("pan"),
        // 【未识别帧的填充只装在这一个接缝上】REAPER 剪贴板与 `.rpp` 导出都经本
        // 函数（事实：`build_clip_export_curves` 的调用者只有 `build_reaper_clipboard`
        // 与 `build_item`）。因此 `build_take_pitch_envelope` 保持"只负责写"，
        // 它收到的已经是填好的曲线 —— 写点逻辑与填充逻辑各自可测。
        pitch_offset: if root_compose_enabled {
            hifishifter_kernel::pitch_editing::compute_clip_take_pitch_offsets(
                timeline,
                clip,
                &hifishifter_kernel::pitch_editing::take_pitch_fill_policy(frame_period_ms),
            )
        } else {
            None
        },
    }
}

/// 视线简化：折线段间所有样本偏差 ≤ tolerance 才延伸，否则落折点。
///
/// - 全默认 → 空表（整条包络不写）；
/// - 端点强制：恒写 range_start 与 range_end 两端点（不得依赖 hold 语义
///   跨 Item / 段边界）；
/// - 平坦非默认 → 恰好 2 点；斜线 → 仅折点。
/// 音高参数线 → 活跃 take 的 PITCHENV（default take 的 ITEM 直属块）。
///
/// - 坐标 u = t_rel × 组合速率（`item_time_to_take_env_u` 唯一转换点）；
/// - 端点强制（u=0 与 u=item_length×rate）；值为 0 的帧 = 不做音高修正
///  （显式 0 落点，不得依赖 hold 语义跨界）；
/// - 值不钳制（REAPER PIT 值域无限制）；DEFSHAPE 范围按最大偏移写入。
///
/// 【本函数**不做**任何填充】未识别帧的填充在上游 `build_clip_export_curves`
/// （`compute_clip_take_pitch_offsets`）里完成，这里收到的已经是最终值。这样"填什么"
/// 与"怎么写点"各自可测，也不必让写出层知道策略的存在。
fn build_take_pitch_envelope(
    curves: &ClipExportCurves,
    item_length_sec: f64,
    combined_rate: f64,
) -> Option<ReaperEnvelope> {
    let values = curves.pitch_offset.as_ref()?;
    let frame_period_ms = if curves.frame_period_ms > 0.0 {
        curves.frame_period_ms
    } else {
        5.0
    };
    let samples: Vec<(f64, f64)> = values
        .iter()
        .enumerate()
        .map(|(i, v)| (i as f64 * frame_period_ms / 1000.0, *v as f64))
        .collect();
    let range_end = item_length_sec.max(1e-6);
    let breakpoints = simplify_breakpoints(&samples, 0.0, range_end, 0.0, SIMPLIFY_TOLERANCE_PITCH);
    if breakpoints.is_empty() {
        return None;
    }

    let points: Vec<Vec<f64>> = breakpoints
        .iter()
        .map(|(t, v)| {
            vec![
                item_time_to_take_env_u(*t, combined_rate),
                *v,
                0.0, // shape = 线性
            ]
        })
        .collect();
    let max_abs = points.iter().map(|p| p[1].abs()).fold(0.0_f64, f64::max);
    let display_range = (max_abs.ceil() as i64).clamp(3, 96) as f64;

    Some(ReaperEnvelope {
        env_type: "PITCHENV".to_string(),
        act: vec![1, -1],
        seg_range: None,
        points,
        def_shape: Some(vec![0.0, display_range, -1.0]),
    })
}

/// 音量/声像参数线 → ENVSEG 轨道包络段（每个连续 clip 组一条段）。
///
/// - VOLENV2 值 = 轨道推子 × 曲线（绝对量）；
/// - PANENV2 在写 REAPER 前翻符号（REAPER 与 HS 声像符号相反）；
/// - 段范围 = 连续组跨度（gap ≤ 1 帧视为连续；无曲线数据的 clip 打断分组，
///   其范围不属于任何段 → REAPER 段外不生效，保持目标轨既有自动化）；
/// - 段内相对坐标 + 端点强制（相对 0 / 相对 len）；QN 域由 bpm 换算。
fn build_track_envseg_envelopes(
    clip_pairs: &[(&Clip, &ClipExportCurves)],
    track_volume: f64,
    timeline: &TimelineState,
) -> Vec<ReaperEnvelope> {
    // QN 字段按 Tempo Map 积分换算（原生 REAPER 语义：变速工程下 QN ≠
    // 秒 × 常量 BPM 的线性值，否则节拍网格错位）。
    let converter = crate::commands::TempoTickConverter::new(timeline, timeline.bpm);
    let qn_at = move |sec: f64| -> f64 { converter.sec_to_qn(sec) };
    let mut out = Vec::new();
    build_envseg_for_key(
        clip_pairs,
        EnvSegKey::Volume,
        "VOLENV2",
        track_volume,
        SIMPLIFY_TOLERANCE_VOLUME,
        track_volume,
        &qn_at,
        &mut out,
    );
    build_envseg_for_key(
        clip_pairs,
        EnvSegKey::Pan,
        "PANENV2",
        0.0,
        SIMPLIFY_TOLERANCE_PAN,
        1.0,
        &qn_at,
        &mut out,
    );
    out
}

/// ENVSEG 段的参数线种类。
#[derive(Clone, Copy, PartialEq)]
enum EnvSegKey {
    Volume,
    Pan,
}

fn build_envseg_for_key(
    clip_pairs: &[(&Clip, &ClipExportCurves)],
    key: EnvSegKey,
    env_type: &str,
    default_value: f64,
    tolerance: f64,
    volume_factor: f64,
    qn_at: &dyn Fn(f64) -> f64,
    out: &mut Vec<ReaperEnvelope>,
) {
    // 帧周期按实际采样推导（默认 5ms；root 级曲线可能用别的周期）：
    // 合并间隙与缺失 frame_period_ms 的兜底都从这里取值，硬编码 5ms
    // 会把本应连续的组判为断开。
    let base_frame_period_ms = clip_pairs
        .iter()
        .map(|(_, curves)| curves.frame_period_ms)
        .fold(5.0f64, f64::max);
    let merge_gap_sec = base_frame_period_ms / 1000.0 + 1e-6;

    // 每个 clip 的采样（绝对工程秒）；无曲线数据的 clip 不产生采样但参与分组。
    let mut entries: Vec<(f64, f64, Option<Vec<(f64, f64)>>)> = clip_pairs
        .iter()
        .map(|(clip, curves)| {
            let clip_start = clip.start_sec.max(0.0);
            let clip_end = clip_start + clip.length_sec.max(0.0);
            let curve = match key {
                EnvSegKey::Volume => curves.volume.as_ref(),
                EnvSegKey::Pan => curves.pan.as_ref(),
            };
            let fp = if curves.frame_period_ms > 0.0 {
                curves.frame_period_ms
            } else {
                base_frame_period_ms
            };
            let samples = curve.map(|curve| {
                curve
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let t = clip_start + i as f64 * fp / 1000.0;
                        let value = match key {
                            // VOLENV2 = 绝对量（推子 × 曲线倍率）。
                            EnvSegKey::Volume => (volume_factor * *v as f64)
                                .clamp(0.0, f64::from(hifishifter_kernel::gain::GAIN_MAX)),
                            EnvSegKey::Pan => crate::reaper_pan::hifi_pan_to_reaper(*v as f64),
                        };
                        (t, value)
                    })
                    .filter(|(t, _)| *t <= clip_end + merge_gap_sec)
                    .collect::<Vec<(f64, f64)>>()
            });
            (clip_start, clip_end, samples)
        })
        .collect();
    entries.sort_by(|a, b| a.0.total_cmp(&b.0));

    // 连续组聚合。
    let mut group: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut group_start = 0.0f64;
    let mut group_end = 0.0f64;
    let flush = |group: &mut Vec<Vec<(f64, f64)>>,
                 group_start: &mut f64,
                 group_end: &mut f64,
                 out: &mut Vec<ReaperEnvelope>| {
        if group.is_empty() {
            return;
        }
        let (start, end) = (*group_start, *group_end);
        let mut samples: Vec<(f64, f64)> = group.drain(..).flatten().collect();
        samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        let relative: Vec<(f64, f64)> = samples.into_iter().map(|(t, v)| (t - start, v)).collect();
        let span_end = end - start;
        let breakpoints = simplify_breakpoints(&relative, 0.0, span_end, default_value, tolerance);
        if !breakpoints.is_empty() {
            // 原生 REAPER 剪贴板语义（样例 ClipboardData/20260908-025849，
            // 多轨双时基形态）：
            // - SEG_RANGE = [起秒, 终秒, 起QN, 终QN]——第二字段是**终点**
            //   而非长度；起点/终点均为工程绝对值（与 item POSITION 同基）；
            // - PT 位置与第 8 字段 QN = **工程绝对值**（start+t / QN(start+t)），
            //   REAPER 粘贴时把复制区首个时间位置对齐到光标（整体平移），
            //   段与 item 的相对关系由此保持。
            let start_qn = qn_at(start);
            let end_qn = qn_at(start + span_end);
            let points = breakpoints
                .iter()
                .map(|(t, v)| vec![start + t, *v, 0.0, 0.0, 0.0, 0.0, 0.0, qn_at(start + t)])
                .collect();
            out.push(ReaperEnvelope {
                env_type: env_type.to_string(),
                act: vec![1, -1],
                seg_range: Some(vec![start, start + span_end, start_qn, end_qn]),
                points,
                def_shape: None,
            });
        }
        *group_start = 0.0;
        *group_end = 0.0;
    };

    for (clip_start, clip_end, samples) in entries {
        match samples {
            Some(samples) if !samples.is_empty() => {
                let contiguous = !group.is_empty() && clip_start <= group_end + merge_gap_sec;
                if !contiguous {
                    flush(&mut group, &mut group_start, &mut group_end, out);
                }
                if group.is_empty() {
                    group_start = clip_start;
                    group_end = clip_end;
                } else {
                    group_end = group_end.max(clip_end);
                }
                group.push(samples);
            }
            _ => {
                // 无曲线数据的 clip 打断分组（其范围不进段）。
                flush(&mut group, &mut group_start, &mut group_end, out);
            }
        }
    }
    flush(&mut group, &mut group_start, &mut group_end, out);
}

pub fn build_reaper_clipboard(
    timeline: &TimelineState,
    clip_ids: &[String],
    curves_by_clip: &BTreeMap<String, ClipExportCurves>,
) -> Result<ReaperExportResult, String> {
    let unique_ids: Vec<&String> = {
        let mut seen = std::collections::HashSet::new();
        clip_ids
            .iter()
            .filter(|id| seen.insert((*id).clone()))
            .collect()
    };

    let mut items_by_track: BTreeMap<usize, Vec<ReaperItem>> = BTreeMap::new();
    // (导出轨道下标 → 该轨道导出 clip 的 (clip, 曲线视图)，用于轨道包络段聚合)
    let mut clips_by_track: BTreeMap<usize, Vec<(&Clip, &ClipExportCurves)>> = BTreeMap::new();
    let mut skipped_clip_count = 0_usize;
    // 无曲线数据 clip 的共享空视图（生命周期覆盖整个导出流程）。
    let empty_curves = ClipExportCurves::default();
    // 双时基 QN 换算（原生 REAPER 剪贴板的 POSITION/LENGTH/ENVSEG 均携带
    // 按 Tempo Map 积分的 QN 值）。
    let qn_converter = crate::commands::TempoTickConverter::new(timeline, timeline.bpm);
    let qn_at = move |sec: f64| -> f64 { qn_converter.sec_to_qn(sec) };
    let qn_at = &qn_at;

    for clip_id in unique_ids {
        let Some(clip) = timeline.clips.iter().find(|clip| clip.id == *clip_id) else {
            skipped_clip_count += 1;
            continue;
        };
        let Some(track_index) = timeline
            .tracks
            .iter()
            .position(|track| track.id == clip.track_id)
        else {
            skipped_clip_count += 1;
            continue;
        };
        let curves = curves_by_clip.get(clip_id).unwrap_or(&empty_curves);
        let Some(item) = build_item(clip, timeline.bpm, curves, qn_at) else {
            skipped_clip_count += 1;
            continue;
        };
        items_by_track.entry(track_index).or_default().push(item);
        clips_by_track
            .entry(track_index)
            .or_default()
            .push((clip, curves));
    }

    if items_by_track.is_empty() {
        return Err("reaper_export_no_supported_clips".to_string());
    }

    let track_indices: Vec<usize> = items_by_track.keys().copied().collect();
    let first_track_index = track_indices.first().copied().unwrap_or(0);

    let mut data = ReaperData::default();
    data.is_track_data = false;
    for (offset, track_index) in track_indices.iter().enumerate() {
        let mut track = ReaperTrack::default();
        track.items = items_by_track.remove(track_index).unwrap_or_default();
        track.items.sort_by(|left, right| {
            left.position
                .partial_cmp(&right.position)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // ── 音量/声像参数线 → ENVSEG 轨道包络段（随 item 剪贴板携带） ──
        if let Some(clip_pairs) = clips_by_track.remove(track_index) {
            // VOLENV2 是绝对量 → 用**链式有效推子增益**（根轨×父×子，与
            // 渲染端 compute_track_gains 同款）；组内 clip 单看自身轨道
            // 音量会丢根轨增益。
            let track_volume = timeline
                .tracks
                .get(*track_index)
                .map(|t| timeline.effective_track_volume(&t.id) as f64)
                .unwrap_or(1.0);
            track.envelopes = build_track_envseg_envelopes(&clip_pairs, track_volume, timeline);
        }
        data.tracks.push(track);
        data.track_offsets
            .push(track_index.saturating_sub(first_track_index));
        if offset == 0 {
            data.track_offsets[0] = 0;
        }
    }

    let exported_clip_count = data.tracks.iter().map(|track| track.items.len()).sum();
    let bytes = crate::reaper_parser::serialize_reaper_clipboard(&data, false);
    Ok(ReaperExportResult {
        bytes,
        exported_clip_count,
        skipped_clip_count,
        track_count: data.tracks.len(),
    })
}

/// Round-trip helper used by tests.
#[cfg(test)]
pub(crate) fn parse_for_test(bytes: &[u8]) -> crate::reaper_parser::ReaperData {
    crate::reaper_parser::parse_clipboard_bytes(bytes).expect("parse exported REAPER clipboard")
}

#[cfg(test)]
#[path = "reaper_export/tests.rs"]
mod tests;
