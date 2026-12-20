//! 整 Clip 渲染键（render key）的**唯一**构建处。
//!
//! 【为什么单独成模块】渲染缓存（内存 `RenderedClipCache` + 磁盘 `render_cache`）的
//! 键必须来自同一份输入口径：任何一处参数漂移都会让"写入的键"与"查询的键"不一致 ——
//! 轻则缓存永久 miss，重则跨参数误命中（把为别的参数渲染的音频当成本次结果）。
//!
//! 这份口径原先只存在于 `commands/playback.rs` 的私有函数里。把它上提为独立模块的
//! 目的是：**让导出等新的消费方也能算出与预览完全一致的键**，而不是各写一份。
//! 导出若要复用渲染缓存，这是前置条件。
//!
//! # 契约
//! - 键由三部分组成：clip 自身（源身份 / 时间与源窗口 / 速率 / 倒放 / Loop / 声道 /
//!   formant / Take）、根轨道的参数状态（pitch 曲线切片、extra 曲线与参数、帧周期）、
//!   以及调用方传入的渲染器 id、采样率、Compose 开关与音阶签名；随后由
//!   [`crate::synth_clip_cache::compute_rendered_clip_hash`] 混入**管线指纹**与
//!   拉伸设置。
//! - "这个 clip 是否参与渲染"由 [`resolve_render_material`] 统一回答
//!   （muted / 无源 / 无需处理器渲染 → 不参与）。它同时是"能否复用缓存"的天然门禁。
//!
//! # 特殊说明（给将来的导出复用）
//! 键**不包含任何"处理窗口"信息**：导出范围、Loop 平铺的窗口量化、前导静音的对齐
//! 方式都不在键里。所以"键相同"只说明**输入相同**；消费方还必须自行保证
//! "自己处理的那段音频 == 缓存里存的那段"（缓存存的是整条 clip、clip 局部帧 0 起、
//! 含前导静音），否则仍会误用。这条约束是导出复用设计里最容易漏掉的一环。

use crate::state::{Clip, TimelineState, Track, TrackParamsState};
use crate::synth_clip_cache::RenderedClipHashInput;

/// Clip 播放速率（非法值按 1.0 处理，与实时引擎口径一致）。
pub fn clip_playback_rate(clip: &Clip) -> f64 {
    let rate = clip.playback_rate as f64;
    if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        1.0
    }
}

/// clip 的渲染材料：根轨道的参数与轨道本身。
pub struct ClipRenderMaterial<'a> {
    pub entry: &'a TrackParamsState,
    pub track: &'a Track,
}

/// 解析 clip 的渲染材料，并回答"这个 clip 当前是否需要渲染"。
///
/// ★ 这是该判定的**唯一实现**：收集待渲染（热路径）与 miss 归因诊断都必须经由
/// 它。两处各写一份必然漂移，而漂移的后果是"写入的键"与"查询的键"不一致 ——
/// 轻则永久 miss，重则跨参数误命中（见本模块与 `synth_clip_cache` 的契约）。
///
/// `find_track` 由调用方注入：热路径传预构建的 O(1) 查找表，诊断路径传线性查找
/// （每次 miss 至多一次，轨道数是常数级）。
pub fn resolve_render_material<'a>(
    timeline: &'a TimelineState,
    clip: &Clip,
    find_track: impl Fn(&str) -> Option<&'a Track>,
) -> Option<ClipRenderMaterial<'a>> {
    if clip.muted || clip.source_path.is_none() {
        return None;
    }
    // 使用新的检测逻辑：检查 clip 是否需要 pitch edit
    let clip_start_sec = clip.start_sec.max(0.0);
    if !crate::pitch_editing::does_clip_need_processor_render(timeline, clip, clip_start_sec) {
        return None;
    }
    // 获取 pitch edit 参数（按根轨道）
    let clip_root = timeline.resolve_root_track_id(&clip.track_id)?;
    let entry = timeline.params_by_root_track.get(&clip_root)?;
    let track = find_track(&clip_root)?;
    Some(ClipRenderMaterial { entry, track })
}

/// 构造整 Clip 渲染哈希输入。
///
/// ★ 所有需要计算渲染缓存键的位置（收集待渲染、气声噪声键、快照回退，以及将来的
/// 导出复用）都必须经由本函数：任何一处参数口径漂移都会让"写入的键"与"查询的键"
/// 不一致 —— 轻则缓存永久 miss，重则跨参数误命中。
pub fn build_rendered_hash_input<'a>(
    clip: &'a Clip,
    entry: &'a TrackParamsState,
    renderer_id: &'a str,
    sr: u32,
    input_pitch_curve: Option<&'a [f32]>,
    compose_enabled: bool,
    scale_signature: &'a str,
) -> RenderedClipHashInput<'a> {
    let start_frame = (clip.start_sec.max(0.0) * sr as f64).round() as u64;
    let end_frame = start_frame + (clip.length_sec.max(0.0) * sr as f64).round().max(1.0) as u64;

    RenderedClipHashInput {
        clip_id: &clip.id,
        source_path: clip.source_path.as_deref().unwrap_or(""),
        source_file_mtime: clip.source_file_mtime,
        source_file_fingerprint: clip.source_file_fingerprint,
        active_take_id: clip.active_take_id.as_deref(),
        renderer_id,
        start_frame,
        end_frame,
        sample_rate: sr,
        playback_rate: clip_playback_rate(clip),
        reversed: clip.reversed,
        loop_enabled: clip.loop_enabled,
        channel_mode: clip.channel_mode,
        source_range_q: (
            (clip.source_start_sec * 1000.0).round() as i64,
            (clip.source_end_sec * 1000.0).round() as i64,
        ),
        pitch_edit: entry.pitch_edit.as_slice(),
        pitch_orig: Some(entry.pitch_orig.as_slice()),
        frame_period_ms: entry.frame_period_ms.max(0.1),
        extra_curves: &entry.extra_curves,
        extra_params: &entry.extra_params,
        formant_morph: clip.formant_morph.as_ref().filter(|params| params.enabled),
        input_pitch_curve,
        compose_enabled,
        scale_signature,
        source_file_size: clip.source_file_size,
    }
}

/// 组装单个 clip 的渲染键输入（与收集、快照回退共用同一口径）。
pub fn rendered_hash_input_for_clip<'a>(
    timeline: &'a TimelineState,
    clip: &'a Clip,
    sr: u32,
    scale_signature: &'a str,
) -> Option<RenderedClipHashInput<'a>> {
    let material = resolve_render_material(timeline, clip, |id| {
        timeline.tracks.iter().find(|t| t.id == id)
    })?;
    let kind =
        crate::state::SynthPipelineKind::from_track_algo(&material.track.pitch_analysis_algo);
    let renderer_id = crate::renderer::get_renderer(kind).id();
    Some(build_rendered_hash_input(
        clip,
        material.entry,
        renderer_id,
        sr,
        None,
        material.track.compose_enabled,
        scale_signature,
    ))
}

/// 计算渲染键的测试必须持有的**共享锁**。
///
/// 【为什么需要】渲染键会混入「运行时拉伸设置」这个**进程级全局**
/// （`time_stretch::current_runtime_stretch_settings`），而 `cargo test` 默认多线程并行。
/// 于是"读全局算键"的测试与"改全局"的测试并发时，同一个测试内的两次键计算可能跨越一次
/// 全局变更 —— 产生与代码无关的间歇性失败（实测：5 次运行失败 1 次）。
///
/// 约定：凡是**计算渲染键**的测试都持读锁（可并发），唯一改写该全局的测试持写锁。
/// 新增"算键"的测试（如 `audio::mixdown` 的导出复用往返测试）也必须持读锁 ——
/// 否则会以同样方式偶发失败，且失败信息指向被测代码，极难定位。
#[cfg(test)]
pub mod test_locks {
    use crate::sync::RwLockExt;
    use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

    static STRETCH_GLOBAL_LOCK: RwLock<()> = RwLock::new(());

    /// 读锁：允许并发，但排除"正在改全局"的测试。
    pub fn lock_stretch_global_read() -> RwLockReadGuard<'static, ()> {
        STRETCH_GLOBAL_LOCK.read_or_recover()
    }

    /// 写锁：仅"改写运行时拉伸设置"的测试持有。
    pub fn lock_stretch_global_write() -> RwLockWriteGuard<'static, ()> {
        STRETCH_GLOBAL_LOCK.write_or_recover()
    }
}

#[cfg(test)]
mod tests;
