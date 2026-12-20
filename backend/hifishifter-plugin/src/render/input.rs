//! 冻结的合成输入只包含Rust值和授权PCM的Arc，不借文档锁或调用宿主ARA接口。
//!
//! 【快照率为什么固定 44.1/48k】内部合成在两档各出一份快照；宿主用别的率时由
//! `PlaybackSnapshot::copy_block` 线性重采样到宿主率（`vst3.rs::setupProcessing`
//! 记录权威率，`ExtensionOwner::snapshot_index_for_rate` 选最合适的原生档：整数倍
//! 优先，否则取最近）。这是**有意的降级**：能听见、略有染色，远好于"没有快照 ⇒
//! 整条插件静默"。真正的"按宿主率渲染内部快照"（消除这次重采样）要把合成/缓存/预算
//! 全部按宿主率参数化，是独立一期工作 —— 在那之前，本文件的两档固定率就是权威设计，
//! 不随 `setupProcessing` 变化。

use super::snapshot::{mix_plain_regions, PlaybackSnapshot};
use super::source::{source_content_stamp, SourcePcm};
use hifishifter_ara::mapping::AraPlaybackRegion;
use hifishifter_kernel::mixdown::{
    clip_source_read, render_mixdown_with_pcm, MixdownOptions, MixdownPcm, QualityPreset,
    SourceIdentity, SourceRead,
};
use hifishifter_kernel::state::TimelineState;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 一次渲染的**结论**。
///
/// 【为什么要把它从 `Vec` 里分出来】"这一轮没有可渲染的内容"与"渲染失败"是两件不同的
/// 事，而旧签名把前者写成 `Ok(空快照)` —— 空快照是一个**真实的发布动作**：它覆盖掉
/// 上一份好快照，播放侧当场退回宿主原声，用户听到一次"处理消失"。反过来把它写成
/// `Err("timeline has no renderable clip")` 又让"宿主这一瞬发布了空模型"变成状态栏
/// 红字。两个都不是它：**这一轮什么都不发布**。
///
/// 这个形状是**常态**而不是故障：拖动一条 clip 的那几秒里，装配器每几百毫秒就会产出
/// 一次结构上合法的空轮（`item map: attached=2 unbound=1`、`renderer assignment
/// regions=0`）。把它当错误，状态栏就会跟着抖动闪红字。
pub(crate) enum RenderOutcome {
    /// 有内容：交给发布器。
    Snapshots(Vec<Arc<PlaybackSnapshot>>),
    /// 有音频内容，但这一轮还没有可渲染的 clip（拖动 / 未授权 / 宿主尚未补 region）。
    /// **不是失败**，是"没有新东西要发布"。
    Nothing,
    /// 时间线上**只有 MIDI / 完全没有音频内容**：预期静音。
    ///
    /// # 为什么必须有这个第三态
    ///
    /// MIDI item 在 ARA 里没有音频源，于是"整条工程只有 MIDI"时 region 集合为空、
    /// 渲染跨度为 0。旧实现把它归到 `Nothing`，而 `Nothing` 是"正在等待"的语义 ——
    /// 会话 actor 连续 10 秒收到空轮就报 `NoRenderableClip`，用户看到
    /// "No audio reached the renderer for 10 s"。但那个工程本来就是静音的：没有音频
    /// 不是故障，是**正确结果**。把它和"还在等宿主"分开，看门狗才不会误报。
    Silence,
}

impl RenderOutcome {
    /// 把"没有内容"读成空列表。
    ///
    /// 【为什么只给测试用】生产的两条发布路径**必须**显式区分 `Nothing`（不去覆盖上一份
    /// 快照）；把它们模糊成空列表，正是本轮修的那个缺陷。
    #[cfg(test)]
    pub(crate) fn into_snapshots(self) -> Vec<Arc<PlaybackSnapshot>> {
        match self {
            Self::Snapshots(snapshots) => snapshots,
            Self::Nothing | Self::Silence => Vec::new(),
        }
    }
}

/// 渲染前把"源还没发布"的 clip 摘掉；返回 `(要用的时间线, 第一个缺源 id)`。
///
/// 【为什么需要它】此前渲染对时间线上**每一个** `source_path` 都要求 `sources` 里有
/// PCM，缺一个就 `Err("host PCM unavailable: <id>")`。而 `sources` 是按宿主授权进度
/// **逐条**发布的：同一条轨上只要还有一条 clip 的源没读到（宿主没授权 / 读失败 /
/// 在别的 take 上），**正在编辑的这一条**也永远渲不出来。macOS 实测的形状正是：
/// 选中的是 `…-ARA-test.wav`，界面报的却是同轨另一条 `Default_5.wav`。
///
/// 【为什么返回 `Option<TimelineState>` 而不是总是克隆】绝大多数渲染没有任何缺源，
/// 那时必须原样借用调用方的时间线（零拷贝）；只有真的要摘 clip 才克隆一份。
///
/// 【为什么"一条都不剩"不在这里报错】错误措辞属于调用方（渲染要 `host PCM unavailable`，
/// 导出要它自己的上下文）。这里只如实回答"还剩几条、第一个缺的是谁"。
fn without_unpublished_sources(
    timeline: &TimelineState,
    sources: &HashMap<String, Arc<SourcePcm>>,
) -> (Option<TimelineState>, Option<String>) {
    let missing_source = timeline
        .clips
        .iter()
        .filter_map(|clip| clip.source_path.as_ref())
        .find(|id| !sources.contains_key(*id))
        .cloned();
    if missing_source.is_none() {
        return (None, None);
    }
    let mut view = timeline.clone();
    let before = view.clips.len();
    view.clips.retain(|clip| match clip.source_path.as_ref() {
        Some(id) => sources.contains_key(id),
        None => true,
    });
    hifishifter_kernel::log_limiter::emit_limited_key(
        log::Level::Warn,
        "ara.render.missing-source",
        format_args!(
            "[ara] render skipped {} clip(s) whose host PCM is not published yet; \
             the rest of the timeline still renders",
            before - view.clips.len()
        ),
    );
    (Some(view), missing_source)
}

pub(crate) struct RenderInput {
    pub timeline: Option<TimelineState>,
    pub regions: Vec<AraPlaybackRegion>,
    pub sources: HashMap<String, Arc<SourcePcm>>,
    /// 宿主通报的工程采样率（Hz）；`None` = 宿主没给，直通路径按宿主原始单位读。
    ///
    /// 【为什么渲染输入需要它】`AraPlaybackRegion` 的修改时长单位由宿主决定：素材率与
    /// 工程率不同时宿主按工程速率折算它。没有内核渲染时（`timeline == None`），
    /// `mix_plain_regions` 直接拿它定位源样本，因此必须知道该除以哪个速率。
    pub project_sample_rate: Option<f64>,
    /// 有atlas时为region局部零点参数，不是GUI绝对项目帧。
    pub clip_parameters: BTreeMap<String, hifishifter_kernel::state::TrackParamsState>,
    /// 只渲染这个工程时间窗口（秒）。`None` = 整段。
    ///
    /// 【为什么需要它】整段物化的内存与**跨度**成正比。短工程走整段（与今天逐字节
    /// 相同），长工程只渲播放头附近的一段 —— 跨度于是只决定"渲几段"，不再决定
    /// "能不能渲"。窗口之外的帧在快照里**不声明覆盖**，由播放侧按既有规则退回
    /// 宿主原声（见 `PlaybackSnapshot::covered`）。
    pub window: Option<(f64, f64)>,
    /// 增益所有权：ARA 的 item/take/track 全由宿主施加（HostOwned）；
    /// Capture 的时间线属于插件自己（AppOwned）。
    pub gain_scope: hifishifter_kernel::gain::GainScope,
}

impl RenderInput {
    /// 这份输入里是否有 region 的源还没发布 —— `SnapshotError::MissingSource` 的直接判据。
    ///
    /// 【为什么渲染前就要能回答】重复闸（I8）数的是"同一版本又被**渲染**了一次"，
    /// 而"宿主还没把这条素材交出来"根本不是一次渲染：它必然以 `MissingSource` 收场，
    /// 且**源到位不会改变 `PreparedVersion` 的任何一个分量**（model / edit / epoch /
    /// assignment / keys 全都不动）。把这种轮次算进闸里，闸就会在源刚到的这一刻恰好
    /// 把恢复的那一次压掉 —— 此后每一轮都是"同一版本第 N 次"，于是一条已经可渲染的
    /// 时间线永久停在"尚未应用"。这与 `note_first_snapshot_attempt` 里那条"素材还没到
    /// 就别把这一拍算失败"是同一条纪律，只是判据从"抢首块"扩到"重复闸"。
    pub(crate) fn has_unpublished_sources(&self) -> bool {
        self.regions.iter().any(|region| {
            !self
                .sources
                .contains_key(&region.audio_source_persistent_id)
        })
    }
}
/// 输出帧域的"这些帧真的属于我们"覆盖区间（升序、不重叠，已夹进快照窗口）。
///
/// 【为什么这份计算必须存在】捕获期有若干种"我们没拿到样本"的形状 —— 起播窗口的
/// 桥接、掉块、循环回卷的裁缝。它们在素材里是数字零，在 `Segment::coverage` 里是
/// **不存在**。`raw_tape` 一直如实发布这份覆盖，而**处理结果**从来没有：它读的是
/// `Tape::concat_planes()`，覆盖在那里丢了。于是播放侧把"我们没录到"当成"我们录到的
/// 静音"按满幅输出，既不会回退宿主原声、也不会在边界淡化 —— 洞的两侧各是一次硬切。
/// 用户听到的就是"起播 0.4~0.7 s 必然一次咔"（起播窗口就是最大的那个洞）以及播放
/// 途中的随机咔（录制期每一次 resync/掉块留下的小洞）。
///
/// 【为什么不在这里做任何"修补"】洞是"我们没录到"，正确语义是"这一段交给宿主原声"，
/// 不是"编一段出来"。本函数只如实描述事实，让播放侧既有的回退与淡化机制接管。
///
/// 【空 = 整份都算】没有覆盖信息的源（ARA 通路：宿主授权的就是整份素材）与
/// 窗口被整段覆盖的情形都返回空，与旧语义逐字相同。
fn snapshot_covered(
    timeline: &TimelineState,
    sources: &HashMap<String, Arc<SourcePcm>>,
    start_sec: f64,
    end_sec: f64,
    sample_rate: u32,
) -> Vec<std::ops::Range<i64>> {
    let rate = sample_rate as f64;
    let origin = (start_sec * rate).round() as i64;
    let limit = (end_sec * rate).round() as i64;
    let mut covered: Vec<std::ops::Range<i64>> = Vec::new();
    for clip in &timeline.clips {
        let Some(id) = clip.source_path.as_ref() else {
            // 没有源就没有可播放的内容：这一段交给宿主原声（不宣称覆盖）。
            continue;
        };
        let Some(pcm) = sources.get(id) else {
            continue;
        };
        let clip_start = clip.start_sec;
        let clip_end = clip.start_sec + clip.length_sec;
        if !(clip_start.is_finite() && clip_end.is_finite()) || clip_end <= clip_start {
            continue;
        }
        // 【为什么取 active take 的倍率】它是**源窗**的权威：扁平投影上的
        // `clip.playback_rate` 只是 `normalize_takes()` 的产物，在反序列化边界之前可以是 0。
        // 用错倍率会把洞画到错误的帧上 —— 那比"没有覆盖"更糟。
        let take = clip
            .takes
            .get(clip.active_take_index())
            .or_else(|| clip.takes.first());
        let rate_ratio = take
            .map(|take| f64::from(take.playback_rate))
            .unwrap_or(f64::from(clip.playback_rate));
        // 【为什么倒放/循环源退回"整段都算"】倒放把源窗口镜像、循环源对整份媒体取模
        // 回绕，两种映射都比这里能表达的复杂。它们**不是**本缺陷的现场（Capture 的
        // 片段恒为正向、不循环），而为它们猜一个近似映射会在真正的洞上制造假的边界。
        // 退回整段 = 与改动前逐字相同，不引入新的错误方向。
        if clip.reversed || take.is_some_and(|take| take.loop_enabled) {
            push_covered(&mut covered, origin..limit);
            continue;
        }
        if !rate_ratio.is_finite() || rate_ratio <= 0.0 {
            push_covered(&mut covered, origin..limit);
            continue;
        }
        if pcm.covered.is_empty() {
            push_covered(&mut covered, origin..limit);
            continue;
        }
        let source_rate = f64::from(pcm.sample_rate.max(1));
        let source_start = clip.source_start_sec;
        // 源帧 → 播放秒 → 输出帧。倍率把源时长折算成播放时长（`playback_rate` 大
        // 表示同样的源跨度在时间轴上更短）。
        let map = |frame: usize| -> i64 {
            let source_sec = frame as f64 / source_rate;
            let play_sec = clip_start + (source_sec - source_start) / rate_ratio;
            (play_sec * rate).round() as i64
        };
        for range in &pcm.covered {
            let from = map(range.start)
                .max(origin)
                .max((clip_start * rate).round() as i64);
            let to = map(range.end)
                .min(limit)
                .min((clip_end * rate).round() as i64);
            if from < to {
                push_covered(&mut covered, from..to);
            }
        }
    }
    // 【为什么这里要排序再合并】片段之间可以重叠、顺序也不保证按时间排 —— 直接按
    // "与上一条合并"累积会给出一个**非升序**的列表，而 `is_covered` 对它做二分。
    // 非升序的覆盖表会让"有源"与"没源"随机互换，那是比原来的缺陷更坏的错法。
    normalize_covered(&mut covered);
    // 整段窗口都被覆盖 ⇒ 返回空（"全算"，与旧语义同一件事，且不给 `edge_gain`
    // 多一条等价的边界）。
    if covered.len() == 1 && covered[0].start <= origin && covered[0].end >= limit {
        return Vec::new();
    }
    covered
}

/// 把一堆可能乱序、可能重叠的区间整理成**升序、不重叠**的列表。
fn normalize_covered(covered: &mut Vec<std::ops::Range<i64>>) {
    covered.retain(|range| range.start < range.end);
    if covered.len() < 2 {
        return;
    }
    covered.sort_by_key(|range| range.start);
    let mut merged: Vec<std::ops::Range<i64>> = Vec::with_capacity(covered.len());
    for range in covered.drain(..) {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    *covered = merged;
}

/// 记下一个覆盖区间（不合并；由 `normalize_covered` 统一整理）。
fn push_covered(covered: &mut Vec<std::ops::Range<i64>>, range: std::ops::Range<i64>) {
    if range.start < range.end {
        covered.push(range);
    }
}

/// 这一轮渲染要为一组 clip 从同一份源里取的帧区间（源域**绝对**帧）。
///
/// 【判据只有一个】逐条 clip 调 `hifishifter_kernel::mixdown::clip_source_read` 取并集 ——
/// 那正是内核切片用的**同一个函数**。两边各推一份窗口必然漂移，而漂移的后果是"某一段
/// 音频变成窗口外的错误"，或更糟：某一段被悄悄钳掉。
///
/// 【为什么不按"这条 clip 在窗口外"收缩】那条跳过条件属于内核（它还要判静音、增益、
/// 可听轨道、长度合法性）。在这里复制一份，一旦漂移就会**少取**；而多取的最坏情形只是
/// 回到窗口化之前的"整份源"，不构成回归。
///
/// 返回 `None` = 这一轮没有任何 clip 会读这条源。
fn source_frame_window(
    timeline: &TimelineState,
    id: &str,
    pcm: &SourcePcm,
    window: (f64, f64),
) -> Option<std::ops::Range<usize>> {
    let total_frames = pcm.planes.first().map_or(0, Vec::len);
    if pcm.planes.is_empty() || total_frames < 2 {
        return None;
    }
    let mut need: Option<std::ops::Range<usize>> = None;
    for clip in &timeline.clips {
        if clip.source_path.as_deref() != Some(id) {
            continue;
        }
        match clip_source_read(clip, pcm.sample_rate, total_frames, window) {
            SourceRead::None => {}
            // 循环回绕：所需帧集合不是单一区间，只能要整份媒体。
            SourceRead::WholeMedia => return Some(0..total_frames),
            SourceRead::Frames(range) => {
                need = Some(match need {
                    None => range,
                    Some(acc) => acc.start.min(range.start)..acc.end.max(range.end),
                });
            }
        }
    }
    need
}

/// 平面视图的一段 → 交错副本（**没有文档缓存时唯一的复制点**）。
///
/// 返回 `(样本, 字节数)`：字节数是这次真的新分配的显式 PCM 额度，调用方必须记进
/// 本次渲染的 `required`，否则"没有文档缓存"的形状会变成一条不计费的旁路。
fn interleave_window(
    pcm: &SourcePcm,
    want: &std::ops::Range<usize>,
) -> Result<(Vec<f32>, usize), String> {
    let channels = pcm.planes.len();
    if channels == 0 {
        return Err("host interleaved PCM has no channels".into());
    }
    let total_frames = pcm.planes.first().map_or(0, Vec::len);
    if want.start >= want.end || want.end > total_frames {
        return Err(format!(
            "host interleaved PCM window [{}, {}) is outside the media ({total_frames} frames)",
            want.start, want.end
        ));
    }
    let samples_len = (want.end - want.start)
        .checked_mul(channels)
        .ok_or("host interleaved PCM size overflow")?;
    let bytes = samples_len
        .checked_mul(4)
        .ok_or("host interleaved PCM size overflow")?;
    let mut samples = Vec::with_capacity(samples_len);
    for frame in want.clone() {
        for plane in &pcm.planes {
            samples.push(plane[frame]);
        }
    }
    Ok((samples, bytes))
}

/// 一段混音请求（播放快照与导出共用）。
///
/// 【为什么打包】这七个值在两条路径上逐一对应，分开传参数会让
/// "导出路径少传一个拉伸算法"这类差异看不出来。打包之后两边共用
/// 同一个口径，漂移会直接变成编译错误。
struct MixRequest<'a> {
    timeline: &'a TimelineState,
    sources: &'a HashMap<String, MixdownPcm>,
    start_sec: f64,
    end_sec: f64,
    sample_rate: u32,
    cancel: &'a Arc<AtomicBool>,
    progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
}

/// 一次导出请求：范围 + 编码目标。
pub(crate) struct ExportRequest<'a> {
    pub start_sec: f64,
    pub end_sec: f64,
    pub output_path: &'a std::path::Path,
    pub spec: &'a hifishifter_kernel::encode::OutputSpec,
    pub sample_rate: u32,
    pub cancel: Arc<AtomicBool>,
    pub progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
}

impl RenderInput {
    /// 本函数只消费冻结值；调用前必须已释放文档transaction。新模型只能取消/拒绝发布。
    pub fn render(&self, cancel: Arc<AtomicBool>) -> Result<RenderOutcome, String> {
        self.render_with_progress(cancel, None)
    }

    /// 时间线上是否存在**音频内容**。
    ///
    /// # 判据
    ///
    /// - 宿主已经发布了 region ⇒ 有（region 本身就是音频）；
    /// - 否则看内核时间线：存在 `source_path.is_some()` 且 `midi_content_kind().is_none()`
    ///   的 clip ⇒ 有；
    /// - 两者都没有 ⇒ **没有音频内容**。
    ///
    /// # 为什么用 `midi_role` 而不是 `source_path`
    ///
    /// MIDI take 也可以带 `source_path`（导入的 .mid 落在源文件名上），但它**不产生
    /// 音频**。把它算成音频内容，会让 MIDI-only 工程继续走"等待渲染"的分支 —— 也就是
    /// 这一轮要消灭的 10 秒误报。
    pub(crate) fn has_audio_content(&self) -> bool {
        if !self.regions.is_empty() {
            return true;
        }
        let Some(timeline) = &self.timeline else {
            // 没有内核时间线时唯一的音频来源就是已发布的源。
            return !self.sources.is_empty();
        };
        timeline
            .clips
            .iter()
            .any(|clip| clip.source_path.is_some() && clip.midi_content_kind().is_none())
    }

    /// 宿主声明的工程率（Hz）；缺席/非法时退回 44100。
    fn project_rate(&self) -> u32 {
        let rate = self.project_sample_rate.unwrap_or(44100.0);
        if rate.is_finite() && rate > 0.0 {
            rate.round().clamp(1.0, u32::MAX as f64) as u32
        } else {
            44100
        }
    }

    /// 内部合成的**原生率**：44.1k 或 48k，取与宿主工程率同族的那一档。
    ///
    /// 【为什么只渲一档】旧实现固定渲 44.1k + 48k 两份，内存翻倍；而
    /// `PlaybackSnapshot::copy_block` 本来就会把非原生率线性重采样。宿主率在
    /// `setupProcessing` 里已经声明过，所以"渲哪一档"完全可判 —— 规则与
    /// `ExtensionOwner::snapshot_index_for_rate` 逐字相同（先看整数倍，再取最近）。
    /// 渲出来的那一份由**两个**发布器共享（`SnapshotPublisher::publish_shared`），
    /// 于是"宿主换工程率"不需要重渲，也不需要第二份缓冲。
    fn native_sample_rate(project_rate: u32) -> u32 {
        let rate = f64::from(project_rate.max(1));
        let integral_multiple = |base: f64| {
            let ratio = rate / base;
            ratio >= 1.0 && (ratio - ratio.round()).abs() <= 1e-6
        };
        if integral_multiple(44100.0) {
            44100
        } else if integral_multiple(48000.0) {
            48000
        } else if (rate - 44100.0).abs() <= (rate - 48000.0).abs() {
            44100
        } else {
            48000
        }
    }

    pub fn render_with_progress(
        &self,
        cancel: Arc<AtomicBool>,
        progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
    ) -> Result<RenderOutcome, String> {
        self.render_with_progress_and_cache(cancel, progress, None)
    }

    /// 与 [`Self::render_with_progress`] 相同，但可以**借用文档级的交错视图缓存**。
    ///
    /// 【为什么是一个参数而不是 `RenderInput` 的字段】`RenderInput` 的契约是
    /// 「冻结的 Rust 值，不借文档锁」。把缓存句柄做成字段会把它变成第二种形状；
    /// 做成参数则让「谁借了文档的缓存」在调用点上一目了然。
    ///
    /// 【为什么缓存命中的渲染不需要为源付预算】那份交错副本已经在文档里记过一次账
    /// （见 `render::interleaved`），本次渲染只是借了它的 `Arc`。这正是「52 个实例
    /// 同时渲染同一份源」从 5.7 GiB 降到几百 KB 的地方。
    pub(crate) fn render_with_progress_and_cache(
        &self,
        cancel: Arc<AtomicBool>,
        progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
        cache: Option<&super::interleaved::InterleavedCache>,
    ) -> Result<RenderOutcome, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("host preparation cancelled".into());
        }
        let Some(timeline) = &self.timeline else {
            if cancel.load(Ordering::Acquire) {
                return Err("host preparation cancelled".into());
            }
            let rate = Self::native_sample_rate(self.project_rate());
            let snapshot =
                mix_plain_regions(&self.regions, &self.sources, rate, self.project_sample_rate)
                    .map_err(|e| format!("snapshot unavailable: {e:?}"))?;
            let shared = Arc::new(snapshot);
            return Ok(RenderOutcome::Snapshots(vec![Arc::clone(&shared), shared]));
        };
        /*
         * 【顺序很重要】“没有音频内容”必须排在“region 为空”之前。
         *
         * 只有 MIDI 的工程两个条件同时成立；先判 region 会把常态的静音工程
         * 归到“等待宿主补 region”，10 秒后就是一条红字。
         */
        if !self.has_audio_content() {
            return Ok(RenderOutcome::Silence);
        }
        if self.regions.is_empty() {
            // 【为什么不是空快照】见 `RenderOutcome`：发布空快照会把上一份好快照换掉。
            return Ok(RenderOutcome::Nothing);
        }
        // 【"一条 clip 都没有"必须在这道校验**之前**收掉】下面 `validate_regions_with_fades`
        // 会按 region 逐个查源；拖动 clip 的那几秒里 region 还指着上一代的源，于是它报
        // `unsupported host region: MissingSource` —— 一句纯内部诊断，既不该进状态栏，
        // 也不该让这一轮变成失败。没有 clip 就没有活。
        if timeline.clips.is_empty() {
            // 走到这里说明 `has_audio_content` 已经为真（region 非空），
            // 而内核时间线是空的：宿主发布了 region 但模型还没装配好 —— 等下一轮。
            return Ok(RenderOutcome::Nothing);
        }
        // 只放行原kernel负责的真实正向时间拉伸；普通PCM mixer不放行，content-based fades另有契约。
        //
        // 【为什么用宿主工程率而不是写死的 44100】这个参数只把**播放域**秒换算成输出帧，
        // 96 kHz / 192 kHz 工程下写死 44.1k 会让 origin/end 算错，进而是整份快照错位。
        // `setupProcessing` 给出的就是权威工程率；缺席时退回 44100（既有默认档）。
        // 取整是因为这里只用它做秒→帧换算，与输出帧号同为整数域。
        let project_rate = self.project_rate();
        super::snapshot::validate_regions_with_fades(
            &self.regions,
            &self.sources,
            project_rate,
            true,
            true,
        )
        .map_err(|error| match error {
            // 【源还没发布 ≠ 宿主给了不支持的东西】它是**可重试**的暂时失败，措辞
            // 必须与 clip 层那条同一句（`host PCM unavailable`）。此前它被裹进
            // `unsupported host region: MissingSource` —— 一句纯内部诊断，用户既看不懂、
            // 前端也分不出该等还是该改。长文案进状态栏正是"一闪而过的红字"的来源。
            super::snapshot::SnapshotError::MissingSource => format!(
                "{}: a region still points at a source the host has not published yet",
                crate::editor::errors::HOST_PCM_UNAVAILABLE
            ),
            other => format!("unsupported host region: {other:?}"),
        })?;
        // 【为什么不能整份报错】此前这里对全部 clip 求 min/max，然后
        //     `if start < 0.0 || !start.is_finite() || !end.is_finite() { return Err("unsupported host position") }`
        // 一条坏 clip 就让整份渲染失败 —— 而调用方（自动应用）在 8 次重试后置 `settled`，
        // **永久停止自动渲染**，用户看到的是"声音停在旧版本、界面再也不更新"。
        // 更糟的是空列表也会命中：`fold(INFINITY, min)` 在空列表上得 `INFINITY`，
        // 于是"没有可渲染的片段"被报成了"宿主位置不支持"，日志指向完全错误的方向。
        //
        // 现在逐条降级：非有限几何的 clip 不进渲染（映射层已先按 `SkipReason` 跳过它们，
        // 这里只是兜底）；窗口起点夹到非负 —— 0 之前的部分本就发布不出去，夹掉它是保内容对齐的。
        // 一条片段都不剩时发布**空快照**，不是错误。
        let sanitized = timeline
            .clips
            .iter()
            .any(|clip| !clip.start_sec.is_finite() || !clip.length_sec.is_finite())
            .then(|| {
                let mut view = timeline.clone();
                view.clips
                    .retain(|clip| clip.start_sec.is_finite() && clip.length_sec.is_finite());
                view
            });
        let timeline = sanitized.as_ref().unwrap_or(timeline);
        // ── 源缺席只静音**那一条 clip** ──────────────────────────────────────────
        //
        // 见 `without_unpublished_sources`：判据与理由都在那里，这里只负责"一条都不剩
        // 就是真故障"这一条 —— 界面靠它继续报 `source_read_failed`。
        let (view, missing_source) = without_unpublished_sources(timeline, &self.sources);
        let timeline = view.as_ref().unwrap_or(timeline);
        // 【两条分支的含义完全不同】`Some(id)` 是"这条 clip 的 PCM 还没发布"，可重试，
        // 也是用户真该知道的一件事（短句已经写得清楚）；`None` 是"这一轮时间线里一条
        // clip 都没有"—— 那不是失败，是**这一轮没有活**（见 `RenderOutcome`）。
        if let Some(id) = missing_source {
            return Err(format!(
                "{}: {id}",
                crate::editor::errors::HOST_PCM_UNAVAILABLE
            ));
        }
        if timeline.clips.is_empty() {
            return Ok(RenderOutcome::Nothing);
        }
        if let Some(view) = &sanitized {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.render.nonfinite-clip",
                format_args!(
                    "[ara] dropped {} clip(s) with non-finite geometry from this render; \
                     the rest of the timeline is published",
                    self.timeline
                        .as_ref()
                        .map_or(0, |original| original.clips.len() - view.clips.len())
                ),
            );
        }
        let mut start = f64::INFINITY;
        let mut end = f64::NEG_INFINITY;
        for clip in &timeline.clips {
            start = start.min(clip.start_sec);
            end = end.max(clip.start_sec + clip.length_sec);
        }
        if !(start.is_finite() && end.is_finite()) || end <= start.max(0.0) {
            return Ok(RenderOutcome::Nothing);
        }
        let (mut start, mut end) = (start.max(0.0), end);
        // 【窗口夹取】只改渲染范围，不改时间线：clip 之外的帧照样是静音/未覆盖。
        if let Some((lo, hi)) = self.window {
            if lo.is_finite() && hi.is_finite() && hi > lo {
                start = start.max(lo.max(0.0));
                end = end.min(hi);
            }
        }
        if !(end.is_finite() && end > start) {
            return Ok(RenderOutcome::Nothing);
        }
        // 【源窗口：只取这一轮真的要读的那一段】
        //
        // `required` 只算「这一轮真的新分配的东西」：输出平面 + 工作区 + **没有被文档缓存
        // 覆盖的窗口**。旧实现把**整份源**算进来（而且每次渲染都真的复制一份），于是
        // 52 个实例 × 112 MiB 直接把 4 GiB 的显式预算打穿 —— 而每个实例真正要读的只有
        // 它那段 region 的切片（0.3 s ≈ 115 KB，约 1000 倍之差）。
        let mut input = HashMap::new();
        let mut source_bytes = 0_usize;
        for id in timeline
            .clips
            .iter()
            .filter_map(|clip| clip.source_path.as_ref())
            .collect::<BTreeSet<_>>()
        {
            let pcm = self
                .sources
                .get(id)
                .ok_or_else(|| format!("{}: {id}", crate::editor::errors::HOST_PCM_UNAVAILABLE))?;
            // 这一轮没有任何 clip 会读它 ⇒ 内核也在同一判据下跳过它，不必进输入表。
            let Some(want) = source_frame_window(timeline, id, pcm, (start, end)) else {
                continue;
            };
            // 【身份与窗口无关】它由 id + 代次 + 指纹唯一决定；两个实例拿同一份源的不同
            // 窗口时，DSP 缓存仍然认得出"这是同一代内容"（见 `SourceIdentity`）。
            let identity = SourceIdentity {
                version: pcm.version,
                stamp: source_content_stamp(pcm),
            };
            let (source, bytes) = match cache {
                Some(cache) => {
                    // 命中即零拷贝：与文档缓存共享同一份交错样本（预算已在文档里记过）。
                    let view = cache.view(id, pcm, want)?;
                    let source = MixdownPcm {
                        sample_rate: view.sample_rate,
                        channels: view.channels,
                        total_frames: view.total_frames,
                        origin_frame: view.origin_frame,
                        samples: Arc::clone(&view.samples),
                        identity,
                    };
                    (source, 0)
                }
                // 【没有缓存 = 这一轮真的要为这个窗口付一次】导出通路与用例走这里；它必须
                // 照常记账，否则「没有文档缓存」的形状会变成一条**不计费**的旁路。
                None => {
                    let (samples, bytes) = interleave_window(pcm, &want)?;
                    let source = MixdownPcm {
                        sample_rate: pcm.sample_rate,
                        channels: pcm.planes.len() as u16,
                        total_frames: pcm.planes.first().map_or(0, Vec::len),
                        origin_frame: want.start,
                        samples: Arc::new(samples),
                        identity,
                    };
                    (source, bytes)
                }
            };
            source_bytes = source_bytes
                .checked_add(bytes)
                .ok_or("host interleaved PCM size overflow")?;
            input.insert(id.clone(), source);
        }
        // 只预检**一档**最终PCM：第二档采样率不再物化（见 `native_sample_rate`）。
        let sample_rate = Self::native_sample_rate(project_rate);
        let frames = ((end - start) * sample_rate as f64).round();
        if !frames.is_finite() || frames < 0. || frames >= usize::MAX as f64 / 8. {
            return Err("snapshot size overflow".to_owned());
        }
        let frames = frames as usize;
        let frame_counts = [frames];
        let outputs = frame_counts
            .iter()
            .try_fold(0_usize, |total, frames| total.checked_add(frames * 8))
            .ok_or("snapshot size overflow")?;
        let working = frame_counts
            .iter()
            .copied()
            .max()
            .unwrap_or(0)
            .checked_mul(8)
            .and_then(|bytes| {
                bytes.checked_mul(
                    if self.clip_parameters.is_empty() || timeline.clips.len() == 1 {
                        1
                    } else {
                        2
                    },
                )
            })
            .ok_or("render working size overflow")?;
        let required = source_bytes
            .checked_add(outputs)
            .and_then(|bytes| bytes.checked_add(working))
            .ok_or("render memory size overflow")?;
        let budget = hifishifter_capture::budget::global_budget();
        let mut batch = budget.reserve(required).ok_or_else(|| {
            format!(
                "render PCM budget exceeded: required={required} used={} limit={}",
                budget.used(),
                budget.limit()
            )
        })?;
        let _source_working = batch
            .split_off(source_bytes)
            .ok_or("invalid render budget partition")?;
        let _working = batch
            .split_off(working)
            .ok_or("invalid render budget partition")?;
        let reservation = batch
            .split_off(frames * 8)
            .ok_or("invalid render budget partition")?;
        let samples = self.mix_interleaved(MixRequest {
            timeline,
            sources: &input,
            start_sec: start,
            end_sec: end,
            sample_rate,
            cancel: &cancel,
            progress: progress.clone(),
        })?;
        debug_assert_eq!(samples.len(), frames * 2);
        let mut snapshot = PlaybackSnapshot {
            sample_rate,
            origin_sample: (start * sample_rate as f64).round() as i64,
            left: samples.iter().step_by(2).copied().collect(),
            right: samples.iter().skip(1).step_by(2).copied().collect(),
            covered: snapshot_covered(timeline, &self.sources, start, end, sample_rate),
            _reservation: Some(reservation),
        };
        // 【归并必须发生在包装成 Arc 之前】`compact_mono` 会原地释放右平面并退额度；
        // 共享之后就没有唯一所有权了（见 `SnapshotPublisher::publish_shared`）。
        snapshot
            .compact_mono()
            .map_err(|error| format!("invalid prepared snapshot: {error:?}"))?;
        let snapshot = Arc::new(snapshot);
        // 两个发布器共享同一份 PCM：一次渲染、一份内存，换率不需要重渲。
        Ok(RenderOutcome::Snapshots(vec![
            Arc::clone(&snapshot),
            snapshot,
        ]))
    }

    /// 整段渲染大约需要多少字节（"整段能不能装下"的判定用）。
    ///
    /// 【为什么是估算】它只用来在"整段"与"窗口"之间做一次二选一；真正的预检仍由
    /// `render_with_progress` 的 `required` 负责。估算偏高只会让窗口提前生效，
    /// 偏低则由预检兜底（返回错误），不会静默出错。
    pub fn estimate_bytes(&self, span_sec: f64) -> usize {
        if !(span_sec.is_finite() && span_sec > 0.0) {
            return 0;
        }
        let rate = f64::from(Self::native_sample_rate(self.project_rate()));
        // 输出（left+right，8 字节/帧）+ 工作区（交错 samples，8 字节/帧）。
        //
        // 【源项为什么是 0】源的交错视图由**文档级缓存**持有并记过一次账
        // （`render::interleaved`），单次渲染只是借它的 `Arc`。这条估算必须与
        // `render_with_progress` 的 `required` **同口径** —— 口径不一致时
        // `plan_render_window` 会永远判「整段装得下」，于是窗口回退从不生效：
        // 真实 `required` 是 117 MB、估算是 345 KB（低估约 340 倍），而现场日志里
        // `[render] span=… does not fit in the PCM budget` **一行都没有**。
        let per_sec = rate * 8.0 + rate * 8.0;
        let bytes = per_sec * span_sec;
        if !bytes.is_finite() || bytes >= usize::MAX as f64 {
            return usize::MAX;
        }
        bytes as usize
    }

    /// 授权源 PCM → 混音器要的交错副本。
    fn interleaved_sources(
        &self,
        timeline: &TimelineState,
        window: (f64, f64),
    ) -> Result<HashMap<String, MixdownPcm>, String> {
        let mut sources = HashMap::new();
        // 【与 `render_with_progress` 同一条纪律】导出也按"源缺席=该 clip 静音"处理：
        // 导出比预览更不能因为同轨上一条还没授权的 clip 就整份失败。
        //
        // 【窗口同样按消费量取】导出跨度通常覆盖整条 clip，于是窗口往往就是整份媒体 ——
        // 与窗口化之前等价；而"只导出一小段"的请求现在只付那一小段。
        for id in timeline
            .clips
            .iter()
            .filter_map(|clip| clip.source_path.as_ref())
            .filter(|id| self.sources.contains_key(*id))
            .collect::<BTreeSet<_>>()
        {
            let pcm = self
                .sources
                .get(id)
                .ok_or_else(|| format!("{}: {id}", crate::editor::errors::HOST_PCM_UNAVAILABLE))?;
            let Some(want) = source_frame_window(timeline, id, pcm, window) else {
                continue;
            };
            let (samples, _bytes) = interleave_window(pcm, &want)?;
            sources.insert(
                id.clone(),
                MixdownPcm {
                    sample_rate: pcm.sample_rate,
                    channels: pcm.planes.len() as u16,
                    total_frames: pcm.planes.first().map_or(0, Vec::len),
                    origin_frame: want.start,
                    samples: Arc::new(samples),
                    identity: SourceIdentity {
                        version: pcm.version,
                        stamp: source_content_stamp(pcm),
                    },
                },
            );
        }
        Ok(sources)
    }

    /// 把一段工程范围混成**交错立体声**样本。
    ///
    /// 【为什么播放与导出必须共用这一条】逐 clip 用各自的源域参数渲染、再按宿主位置
    /// 累加，是"同一条轨道上有多个片段（含重叠）"唯一正确的算法。导出若另写一份，两份
    /// 迟早漂移 —— 症状是"导出的音频和听到的不一样"，那比不提供导出更糟。
    ///
    /// 【为什么读内核的解析器而不是写死 SoundTouch】拉伸算法是**用户设置**
    /// （插件通过 `update_project_stretch_overrides` 收下它，与独立 App 共用同一份
    /// 运行时设置）。此前这里硬编码 `SoundTouchDll`，于是用户在插件里改拉伸算法菜单
    /// **毫无效果** —— 一个看起来生效、实际被忽略的设置，比一个明确禁用掉的菜单更糟。
    fn mix_interleaved(&self, request: MixRequest<'_>) -> Result<Vec<f32>, String> {
        let MixRequest {
            timeline,
            sources,
            start_sec: start,
            end_sec: end,
            sample_rate,
            cancel,
            progress,
        } = request;
        let frames = ((end - start) * sample_rate as f64).round() as usize;
        let run = |view: &TimelineState, lo: f64, hi: f64| {
            let options = MixdownOptions {
                sample_rate,
                start_sec: lo,
                end_sec: Some(hi),
                stretch: hifishifter_kernel::time_stretch::resolved_external_stretch_algorithm(),
                apply_pitch_edit: true,
                output: hifishifter_kernel::encode::OutputSpec::wav_32f(),
                quality_preset: QualityPreset::Export,
                cancel_flag: Some(cancel.clone()),
                progress: progress.clone(),
                cache_stats: None,
                // ARA：三层增益都由宿主施加；Capture：时间线属于插件自己，
                // 必须由本进程施加三层。把这两个形态混成一个常量就会让
                // Capture 的推子/Clip 增益“看得见、听不见”。
                gain_scope: self.gain_scope,
            };
            render_mixdown_with_pcm(view, options, sources)
        };
        // 把一个 clip 的**局部**渲染结果按工程位置累加进窗口缓冲。
        //
        // 【为什么偏移是 i64 而不是 usize】clip 可能**早于窗口起点**开始（播放头拖进
        // 一条长 item 的中间、或按窗口分段渲染时）。此时 `clip.start - start` 是负数，
        // 而 `as usize` 会把它**饱和成 0** —— 那段内容就被贴到窗口起点上，整段右移。
        // 正确处置是跳过该 clip 前 `-delta` 帧，让窗口内的部分落在正确位置。
        let place = |mixed: &mut [f32], part: Vec<f32>, clip_start: f64| {
            let offset_frames = ((clip_start - start) * sample_rate as f64).round() as i64;
            let skip_frames = offset_frames.min(0).unsigned_abs() as usize;
            let dest = offset_frames.max(0) as usize * 2;
            let skip_samples = (skip_frames * 2).min(part.len());
            for (sum, value) in mixed
                .iter_mut()
                .skip(dest)
                .zip(part.into_iter().skip(skip_samples))
            {
                *sum += value;
            }
        };
        // 项目数组只负责GUI；每个区域用自己的源参数跑原kernel，再按宿主位置累加。
        // 所有track仍保留原全局solo/父链，不能因为拆region丢掉另一轨solo。
        let (channels, samples) = if self.clip_parameters.is_empty() {
            let (_, channels, _, samples) = run(timeline, start, end)?;
            (channels, samples)
        } else if timeline.clips.len() == 1 {
            // 单region直接保留原kernel结果，不另建全长mixed再从part复制一遍。
            // 参数仍从局部零点投影，所有track保留全局solo/父链；只省去加到零缓冲的复制。
            let clip = &timeline.clips[0];
            let mut view = timeline.clone();
            let local_params_present = self.clip_parameters.contains_key(&clip.id);
            let (lo, hi) = if let Some(params) = self.clip_parameters.get(&clip.id) {
                let root = view
                    .resolve_root_track_id(&clip.track_id)
                    .ok_or("unknown source parameter root")?;
                view.params_by_root_track.insert(root, params.clone());
                view.clips[0].start_sec = 0.;
                view.project_sec = clip.length_sec;
                (0., clip.length_sec)
            } else {
                (start, end)
            };
            let (_, channels, _, samples) = run(&view, lo, hi)?;
            // 【按窗口位置落位】参数分支渲染的是 `[0, clip.length]`（局部零点），
            // 而调用方要的是 `[start, end]` 这一段 —— 两者只在"窗口起点恰好等于
            // clip 起点"时重合。不落位就等于把整条 clip 贴到窗口起点上。
            if local_params_present {
                let mut mixed = vec![0_f32; frames * 2];
                place(&mut mixed, samples, clip.start_sec);
                (channels, mixed)
            } else {
                let mut samples = samples;
                // 保留旧累加语义的signed-zero位形，不改变已归档PCM的零样本身份。
                for sample in &mut samples {
                    *sample += 0_f32;
                }
                (channels, samples)
            }
        } else {
            let mut mixed = vec![0_f32; frames * 2];
            for clip in &timeline.clips {
                if cancel.load(Ordering::Acquire) {
                    return Err("host preparation cancelled".into());
                }
                // 【0 长度 clip 不是错误】宿主允许把 item 拖成 0 长度；它贡献静音，
                // 不该让整条时间线渲染失败（旧实现会走到长度校验报 invalid kernel output）。
                if clip.length_sec <= 0.0 {
                    continue;
                }
                let mut view = timeline.clone();
                view.clips = vec![clip.clone()];
                let local = self.clip_parameters.get(&clip.id);
                let (lo, hi) = if let Some(params) = local {
                    let root = view
                        .resolve_root_track_id(&clip.track_id)
                        .ok_or("unknown source parameter root")?;
                    view.params_by_root_track.insert(root, params.clone());
                    view.clips[0].start_sec = 0.;
                    view.project_sec = clip.length_sec;
                    (0., clip.length_sec)
                } else {
                    (start, end)
                };
                let part_frames = ((hi - lo) * sample_rate as f64).round() as usize;
                let (_, channels, _, mut part) = run(&view, lo, hi)?;
                if channels != 2 {
                    return Err("invalid region parameter output".into());
                }
                // 源尾被夹短时内核只会给出可读的那一段；缺的尾部按 ARA 的定义是静音。
                // 补齐而不是报错：一个越界的源窗口绝不该赔上整条时间线。
                if part.len() < part_frames * 2 {
                    part.resize(part_frames * 2, 0.0);
                }
                part.truncate(part_frames * 2);
                // 【落位与偏移同一份实现】见上面 `place` 的说明：负偏移必须**跳过**
                // 前 `-delta` 帧，而不是饱和成 0 把内容贴到窗口起点。
                if local.is_some() {
                    place(&mut mixed, part, clip.start_sec);
                } else {
                    for (sum, value) in mixed.iter_mut().zip(part) {
                        *sum += value;
                    }
                }
            }
            (2, mixed)
        };
        // 请求范围可能比"能读到的源"更长（0 长度 / 源尾越界）：缺的部分是静音。
        let mut samples = samples;
        if samples.len() < frames * 2 {
            samples.resize(frames * 2, 0.0);
        }
        samples.truncate(frames * 2);
        if channels != 2 || samples.iter().any(|v| !v.is_finite()) {
            return Err("invalid kernel output".into());
        }
        Ok(samples)
    }

    /// 把一段工程范围渲染并**编码到文件**。
    ///
    /// 【为什么插件里可行】ARA 对音频读取**没有角色限制**（`ARAInterface.h:1784-1789`），
    /// 授权 PCM 就在 `self.sources` 里；编码器在内核里（`encode::create_encoder`）。
    /// 此前 ARA 版**完全没有**这条路径 —— 用户在 Cubase 里做完处理却拿不出文件，
    /// 这是"ARA 版功能不全"里最大的一项。
    pub fn export_range_to_file(
        &self,
        request: ExportRequest<'_>,
    ) -> Result<hifishifter_kernel::encode::EncodeSummary, String> {
        let ExportRequest {
            start_sec,
            end_sec,
            output_path,
            spec,
            sample_rate,
            cancel,
            progress,
        } = request;
        let Some(timeline) = &self.timeline else {
            return Err("export requires a mapped host timeline".into());
        };
        if !(start_sec.is_finite() && end_sec.is_finite()) || end_sec <= start_sec {
            return Err("invalid export range".into());
        }
        if !matches!(sample_rate, 44_100 | 48_000) {
            return Err("unsupported export sample rate".into());
        }
        let sources = self.interleaved_sources(timeline, (start_sec, end_sec))?;
        let samples = self.mix_interleaved(MixRequest {
            timeline,
            sources: &sources,
            start_sec,
            end_sec,
            sample_rate,
            cancel: &cancel,
            progress,
        })?;
        let mut encoder = hifishifter_kernel::encode::create_encoder(
            output_path,
            spec,
            2,
            sample_rate,
            Some(cancel),
        )
        .map_err(|error| error.to_string())?;
        // 分块推送：编码器内部按块检查取消标志，也避免一次拷一份全长缓冲。
        for chunk in samples.chunks(8192) {
            encoder.push(chunk).map_err(|error| error.to_string())?;
        }
        encoder.finish().map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests;
