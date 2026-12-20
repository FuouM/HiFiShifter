//! 把捕获到的段投影成 [`TimelineState`]：解决覆盖关系、合并相邻片、生成片段。
//!
//! # 为什么这一层必须存在
//!
//! 音频线程只负责"把每一块写到它该在的工程位置上"（`capture.rs`）。段之间**可以
//! 重叠**：宿主 seek 回退、循环回卷、以及**再录一遍**都会让同一段工程时间被录到两次。
//! 合并是**视图**的事，不是音频线程的事 —— 那里既不能分配，也不该承担区间运算。
//!
//! # 覆盖规则：后来的胜出
//!
//! 段按**录制顺序**（take 号与 take 内段序）排序后依次铺开；每铺一段，就把它覆盖到的
//! 已有区间**剪掉**。take 号随每次录制递增，段序在一趟连续录制里递增。
//! 于是"第 2 圈覆盖第 1 圈"与"补录的那一句覆盖它盖住的部分"都是同一个规则的自然结果，
//! 不需要为循环或补录写任何特例。
//!
//! # 循环区域：先合成，再后来者胜出
//!
//! 同一个 `(loop_start, loop_end)` 里、工程时间上**互相重叠**的多圈录制，先按
//! 录制顺序合成一份 PCM（后一圈覆盖它实际录到的帧，没录到的保留前一圈），再作为
//! 一个整体参与覆盖。不同区域、或同区域但互不重叠的两段，仍然是两个 Clip ——
//! "用户在前边录一段、后边录一段"不能被误合成一段。
//!
//! # 素材带（[`Tape`]）—— 段是容器，带才是内容
//!
//! 段是**内存容器**（8 秒定长，见 `capture.rs`），而一次录制的内容是一条连续演奏。
//! 一个 clip 只能引用**一份源**与**一个连续源窗**，所以"跨段"的东西必须先有一个连续
//! 的源域 —— 那就是素材带：一个 take 的段按录制顺序首尾相接，段 k 的带内起点等于
//! 前面所有段的帧数之和。
//!
//! 这一层带来两件事，都是用户可见的：
//!
//! 1. **段边界对用户不存在**。40 秒录制在时间轴上是**一个**片段，不是五个。
//!    段容量是内存策略，不该漏到时间线上（它此前正是那样漏出去的：合并要求"同一个段"）。
//! 2. **片段的身份是 `(take, 带内偏移)`** —— "这是哪一次录制的哪一段音频"。它与
//!    "这片由几个段拼成""落在工程时间哪里"都无关，因此重投影不会让用户的编辑错位。
//!
//! # 静音不是洞
//!
//! 静音**留在片段里**（源窗含静音，波形上是一段平的）。它此前被逐片丢弃，于是
//! "这两秒我没出声"从时间轴上消失、后面的内容前移，工程时间与素材对不上。
//! 现在只有**真的没有数据**（宿主停播、位置跳跃）才会切断片段 —— 那时时间线上是
//! 一段**空**，而空是诚实的：那里确实什么都没录。
//!
//! 整段录音全静音时仍然**不产生片段**（素材为空的判据是"有没有可听内容"，
//! 见 [`MaterialSummary::is_silent`](crate::store::MaterialSummary::is_silent)）：一个全静音的
//! take 若算作"有素材"，插件就会把这条轨替换成静音 —— 那是"插件把我的轨道弄哑了"。
//!
//! # 单位
//!
//! 段是**工程采样域**的（`projectTimeSamples` 的域）。秒 = 帧 / 采样率，三个方向
//! 各自独立换算（段起点、段长、段内偏移），不合到一起算 —— 合起来写会掩盖
//! "用了哪个率"这个唯一重要的问题。

use crate::recorder::{ClosedReason, Segment, SegmentLoss, COVERAGE_SLOTS};
use crate::types::CaptureTape;
use hifishifter_kernel::state::TimelineState;
use serde_json::json;
use std::ops::Range;

/// Capture 时间轴上唯一的轨道 id。
///
/// 【为什么只有一条轨】Capture 捕获的是"到达本插件的混音"这一条流：宿主的输入总线
/// 不给逐轨素材（要逐轨就得多实例）。因此一条轨是诚实的形状，而"多次录制"表达成
/// **时间上的覆盖**（后录的胜出），不是并列的轨。
///
/// 【为什么是常量而不是按宿主派生】宿主连名字都没给我们（没有原生扩展），
/// 而且 Capture 形态下素材只有一条流。派生一个假名字进日志与工程文件，比一个
/// 诚实的固定名字更糟。
pub const CAPTURE_TRACK_ID: &str = "capture-track";
/// 轨道显示名。
pub const CAPTURE_TRACK_NAME: &str = "Capture";
/// 每个投影 clip 的外部边界淡化（秒）。
///
/// 【为什么需要】Capture 的 clip 起点/终点可能落在波形中间；硬切会产生"咔"。
/// 2 ms 在听感上不可闻，却足以消除阶跃。内部段边界在 `coalesce` 之后已经不存在，
/// 因此这个淡化只作用于真正的 take 边界。
const CAPTURE_EDGE_FADE_SEC: f64 = 0.002;

/// 投影的输入：一个 take 的 id 与它的段（按录制顺序）。
#[derive(Clone, Copy)]
pub struct ProjectionTake<'a> {
    pub id: u64,
    pub segments: &'a [Segment],
    /// 本 take 的内容指纹（BLAKE3 前 8 字节）。
    ///
    /// 【为什么由调用方给】内容哈希在 `promote` 时已经算过一次（`content_hash`）；
    /// 投影再扫一遍全部 PCM 是纯浪费。`None` 只出现在测试夹具 / 旧路径里，
    /// `build_tapes` 会对拼接平面回退计算。
    pub content_fingerprint: Option<u64>,
}

/// 素材带上的一段：借用原始段，或持有投影合成出来的段。
///
/// 【为什么需要 `Owned`】循环合成产生一份**新的** PCM，它的生命周期属于
/// `Tape`，不能伪装成输入切片的 `'a`。`Deref` 让所有读取点（拼接、覆盖、
/// 静音判定）对两种段一视同仁。
pub enum TapeSegment<'a> {
    Borrowed(&'a Segment),
    // 【为什么 Box】`Segment` 含两条 Vec、覆盖表与预算凭证（约 288 字节）；
    // 直接内联会让每个 `TapeSegment` 都占那么大，而绝大多数段是借用。
    Owned(Box<Segment>),
}

impl std::ops::Deref for TapeSegment<'_> {
    type Target = Segment;

    fn deref(&self) -> &Segment {
        match self {
            Self::Borrowed(segment) => segment,
            Self::Owned(segment) => segment,
        }
    }
}

/// 一个 take 的**素材带**：它的段按录制顺序首尾相接（见模块头）。
///
/// 【为什么普通带也保留被合成消费的段】`offsets` 与既有 Clip 的源窗口都以
/// "带内绝对帧"为坐标系。把消费掉的段从 `segments` 里删掉会让后面所有段的
/// 偏移前移 —— 用户已有的选择/编辑会错位到别的音频上。它们留在带里、
/// `active = false`，只是不再产生 Piece。
pub struct Tape<'a> {
    /// 录制序号（take 号；合成带取区域内**最大**的 take，作为 PCM 缓存代次）。
    pub take: u64,
    /// 本带的采样率。同一 take 内必然一致 —— 捕获在采样率变化时停止。
    pub sample_rate: u32,
    /// 参与本带的段（**已剔除**含 NaN/Inf 的那些）。
    segments: Vec<TapeSegment<'a>>,
    /// 每段在带上的起点（帧），与 `segments` 同序。
    offsets: Vec<usize>,
    /// 每段的**录制顺序**（全局单调）。`resolve` 用它排序，而不是 tape 下标。
    orders: Vec<u64>,
    /// 本段是否仍产生 Piece（false = 已被循环合成段取代）。
    active: Vec<bool>,
    /// 带的总帧数。
    frames: usize,
    /// 本带的内容身份（`sources_for` / Clip 的 `content_id`）。
    source_key: String,
    /// `Some` = 这是一条循环合成带。
    loop_region: Option<(i64, i64)>,
    /// 本带 PCM 的内容指纹（BLAKE3 前 8 字节）。
    content_fingerprint: u64,
}

impl<'a> Tape<'a> {
    /// 带的总帧数。
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// 内容身份。
    pub fn source_key(&self) -> String {
        self.source_key.clone()
    }

    /// 本带是否还有会产出 Piece 的段。
    pub fn has_active(&self) -> bool {
        self.active.iter().any(|active| *active)
    }

    /// 本带是否是循环合成带。
    pub fn is_composite(&self) -> bool {
        self.loop_region.is_some()
    }

    /// 本带内容指纹。
    pub fn content_fingerprint(&self) -> u64 {
        self.content_fingerprint
    }

    /// 本带上 `offset` 处 Piece 的稳定 id。
    ///
    /// 【为什么合成带用循环区域起点】一个循环区域只生成一个 Clip；新增一圈不会
    /// 让用户已有的选择/编辑错位。普通带继续用 `(take, 带内偏移)`。
    ///
    /// 【为什么 offset > 0 时加后缀】后录的非循环内容可能把合成带切成两片；
    /// 只按区域起点命名会让两片拿到同一个 id。第一片保持稳定键，后续片带上
    /// 带内偏移（它们本来就是被裁出来的新片）。
    pub fn clip_id(&self, offset: usize) -> String {
        match self.loop_region {
            Some((start, _)) if offset == 0 => format!("capture-loop-clip-{start}"),
            Some((start, _)) => format!("capture-loop-clip-{start}-{offset}"),
            None => clip_id(self.take, offset),
        }
    }

    /// 把带上 `[offset, offset + frames)` 这一段切成"每段一段"的切片。
    ///
    /// 产出 `(段, 段内起点, 段内终点)`，按带内顺序。落在带外的部分被裁掉 ——
    /// 调用方给的窗口永远应当落在带内，这里的裁剪是防御。
    fn slices(
        &self,
        offset: usize,
        frames: usize,
    ) -> impl Iterator<Item = (&Segment, usize, usize)> + '_ {
        let end = offset.saturating_add(frames);
        self.segments
            .iter()
            .zip(&self.offsets)
            .filter_map(move |(segment, base)| {
                let base = *base;
                let segment: &Segment = segment;
                let lo = offset.max(base);
                let hi = end.min(base + segment.filled);
                (lo < hi).then_some((segment, lo - base, hi - base))
            })
    }

    /// 带内这一段里，哪些帧是**真的从宿主样本拷过来的**。
    ///
    /// 【为什么渲染快照要问它】零不等于静音：起播窗口桥接、Gap 空洞、循环回卷裁缝
    /// 都会在带内留下我们没拿到的帧。把它们按权重 1.0 输出就会盖掉宿主真实播放的
    /// 原声 —— 那正是"起播 0.4~0.7 s 一次咔"的机理。
    ///
    /// 没有 coverage 的段（旧 sidecar / 测试夹具）按"整段都算录到了"处理，
    /// 那正是既有语义。
    fn covered_slices(
        &self,
        offset: usize,
        frames: usize,
    ) -> impl Iterator<Item = (&Segment, usize, usize, usize)> + '_ {
        let end = offset.saturating_add(frames);
        self.segments
            .iter()
            .zip(&self.offsets)
            .filter_map(move |(segment, base)| {
                let base = *base;
                let segment: &Segment = segment;
                let lo = offset.max(base);
                let hi = end.min(base + segment.filled);
                // 【为什么把 `base` 一起交出去】`lo` / `hi` 是**段内**下标，而调用方
                // 需要的是"这一帧在磁带上的绝对位置"。不给 `base`，调用方就只能用
                // "已经写了多少帧"去推 —— 而那个量在覆盖表有洞时**不再等于位置**：
                // 每出现一个洞，洞之后的全部内容都会左移一个洞长（实测 0.4~0.7 s）。
                (lo < hi).then_some((segment, base, lo - base, hi - base))
            })
            .flat_map(move |(segment, base, lo, hi)| {
                // 与 `covered_ranges` 同一口径：**只认我们真的拷过样本的帧**。
                let samples = segment_ranges(
                    &segment.coverage,
                    segment.coverage_len,
                    segment.coverage_overrun,
                    segment.filled,
                );
                samples
                    .into_iter()
                    .filter_map(move |range| {
                        let a = lo.max(range.start);
                        let b = hi.min(range.end);
                        (a < b).then_some((segment, base, a, b))
                    })
                    .collect::<Vec<_>>()
            })
    }

    /// 带上哪些帧是**真的从宿主样本里拷过来的**（带内帧域，升序、不重叠）。
    ///
    /// 【为什么需要它】`raw_tape` 一直把覆盖如实发布给播放侧（洞的位置回退宿主原声），
    /// 但**处理结果**读的是 `concat_planes()` —— 洞在那里就是数字零，覆盖信息**不随源
    /// 传递**。于是"我们没录到"在原始磁带里是"不是我们的"，在处理结果里却变成
    /// "我们录到的静音"，播放时既不回退也不淡化，洞的两侧各是一次硬切。
    ///
    /// 这份读数就是那条断链的接线端：它跟着源走到渲染输入，再走到发布快照。
    ///
    /// 空 = "整份都算录到了"（旧语义，也是没有覆盖记录的段的语义）。
    pub fn covered_ranges(&self) -> Vec<Range<usize>> {
        let mut covered: Vec<Range<usize>> = Vec::new();
        for (segment, base) in self.segments.iter().zip(&self.offsets) {
            let segment: &Segment = segment;
            let limit = *base + segment.filled;
            let samples = segment_ranges(
                &segment.coverage,
                segment.coverage_len,
                segment.coverage_overrun,
                segment.filled,
            );
            for range in samples {
                let start = (*base + range.start).min(limit);
                let end = (*base + range.end).min(limit);
                if start < end {
                    push_merged(&mut covered, start..end);
                }
            }
        }
        covered
    }

    /// 带上这一段是否**全部**为零（任一声道非零即不是）。
    ///
    /// 【为什么必须看全部声道】此前只看第一条平面 —— 于是"只有右声道有内容"的一段
    /// 会被判成静音而整片丢弃。那是最难排查的一类：用户明明录到了东西，时间轴却空着。
    fn is_silent(&self, offset: usize, frames: usize) -> bool {
        self.slices(offset, frames).all(|(segment, lo, hi)| {
            segment
                .planes
                .iter()
                .all(|plane| plane[lo..hi].iter().all(|sample| *sample == 0.0))
        })
    }

    /// 把整条带拼成可直接交给渲染的平面。
    ///
    /// 【为什么在这里拼而不是让消费方各拼一遍】源 PCM 是渲染与波形共用的输入，
    /// 而"带 = 段的顺序拼接"这条规则只能有一处实现 —— 两处实现必然漂移，
    /// 表现为"听到的和看到的不是同一段音频"。
    pub fn concat_planes(&self) -> Vec<Vec<f32>> {
        let channels = self
            .segments
            .iter()
            .map(|segment| segment.planes.len())
            .max()
            .unwrap_or(0);
        let mut planes = vec![vec![0.0_f32; self.frames]; channels];
        for (segment, base) in self.segments.iter().zip(&self.offsets) {
            let segment: &Segment = segment;
            for (channel, plane) in segment.planes.iter().enumerate() {
                planes[channel][*base..*base + segment.filled]
                    .copy_from_slice(&plane[..segment.filled]);
            }
        }
        planes
    }
}

/// 一张定长覆盖表 → `Vec`（`overrun` 或空表 ⇒ 整段）。
///
/// 【为什么空表要解释成"整段"】那是 `coverage` 的语义：没有记录 = 都算录到。
/// 旧 sidecar、测试夹具、槽位用尽三种情形都靠它退化成改动前的行为。
fn segment_ranges(
    ranges: &[Range<usize>],
    len: usize,
    overrun: bool,
    filled: usize,
) -> Vec<Range<usize>> {
    if overrun || len == 0 {
        // 只有一个区间，但返回类型是 `Vec`（其余分支是多个区间）。为特例单开一个
        // `Box<[T]>` 分支会让消费方多一次判断，因此保持 Vec。
        #[allow(clippy::single_range_in_vec_init)]
        return [0..filled].to_vec();
    }
    ranges[..len.min(ranges.len())]
        .iter()
        .filter(|range| range.start < range.end)
        .cloned()
        .collect()
}

/// 把一个区间并进**升序、不重叠**的列表（相邻或相交就合并）。
///
/// 【为什么只有一处实现】`raw_tape` 与 `Tape::covered_ranges` 必须给出**同一种形状**的
/// 覆盖：前者是播放侧读的那份，后者是渲染输入读的那份。两份实现必然漂移，而漂移的表现
/// 是"听到的"与"算出来的"在洞的位置上差几个采样 —— 那正是最难查的一类。
fn push_merged(covered: &mut Vec<Range<usize>>, range: Range<usize>) {
    if range.start >= range.end {
        return;
    }
    match covered.last_mut() {
        Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
        _ => covered.push(range),
    }
}

/// 一个 take 里一段有效段的投影元数据。
#[derive(Clone, Copy)]
struct SegmentMeta<'a> {
    take: u64,
    index: usize,
    /// 全局录制顺序（`(take, index)` 单调递增）。
    order: u64,
    segment: &'a Segment,
}

/// 由全部 take 建出素材带，并报出被剔除的段数。
///
/// 【为什么剔除段而不是整条 take】含 NaN/Inf 的段不能进渲染，但同一次录制里的其余段
/// 是好的 —— 让一段坏音频抹掉整次录制，与 `render/input.rs` 的既有纪律（逐条降级）不符。
pub fn build_tapes<'a>(takes: &[ProjectionTake<'a>]) -> (Vec<Tape<'a>>, usize) {
    build_tapes_with(takes, |bytes| crate::budget::global_budget().reserve(bytes))
}

/// 带预算注入的 `build_tapes`（测试用它验证"预算不足 ⇒ 退回多 Clip"）。
fn build_tapes_with<'a>(
    takes: &[ProjectionTake<'a>],
    mut reserve: impl FnMut(usize) -> Option<crate::budget::Reservation>,
) -> (Vec<Tape<'a>>, usize) {
    let mut dropped = 0_usize;
    // ── 1. 展开：每个 take 的每个有效段变成一条元数据 ─────────────────────
    let mut metas: Vec<SegmentMeta<'a>> = Vec::new();
    for take in takes {
        for (index, segment) in take.segments.iter().enumerate() {
            if segment.span().is_empty() || segment.has_nonfinite() {
                dropped += 1;
                continue;
            }
            metas.push(SegmentMeta {
                take: take.id,
                index,
                order: 0,
                segment,
            });
        }
    }
    // 【为什么按 (take, index) 排序而不是输入顺序】take 号随每次录制递增，index 是
    // take 内的录制顺序；两者合起来就是"谁录得晚"。输入 Vec 的顺序只是存储顺序，
    // 恢复清单时不一定等于录制顺序。
    metas.sort_by_key(|meta| (meta.take, meta.index));
    for (order, meta) in metas.iter_mut().enumerate() {
        meta.order = order as u64;
    }

    // ── 2. 分组：只对有循环身份的段，按 (loop_start, loop_end) 分组 ────────
    let mut groups: std::collections::BTreeMap<(i64, Option<i64>), Vec<usize>> =
        std::collections::BTreeMap::new();
    for (index, meta) in metas.iter().enumerate() {
        if let Some(loop_start) = meta.segment.loop_start {
            groups
                .entry((loop_start, meta.segment.loop_end))
                .or_default()
                .push(index);
        }
    }

    // ── 3/4. 聚簇 + 合成 ──────────────────────────────────────────────────
    let mut consumed = vec![false; metas.len()];
    let mut composites: Vec<(u64, u64, Segment, u64)> = Vec::new();
    for ((loop_start, loop_end), indices) in groups {
        let mut ordered = indices;
        ordered.sort_by_key(|index| metas[*index].order);
        // 旧 sidecar 没有 loop_end：组内最大段尾就是能确认的区域终点。
        let region_end = loop_end.unwrap_or_else(|| {
            ordered
                .iter()
                .map(|index| metas[*index].segment.span().end)
                .max()
                .unwrap_or(loop_start)
        });
        if region_end <= loop_start {
            continue;
        }
        for cluster in cluster_metas(&metas, &ordered) {
            // 【为什么不合成单段 cluster】单段没有覆盖关系要解决；保持原段可以让
            // 既有 Clip id、源窗口与偏移完全不变。
            if cluster.len() <= 1 {
                continue;
            }
            let Some((segment, fingerprint)) =
                compose_loop_cluster(&metas, &cluster, loop_start, region_end, &mut reserve)
            else {
                // 【可降级】预算不足时不消费这些段、不生成合成带，继续用现有
                // resolve 生成多个 Clip。用户至少能听到/看到全部素材。
                log::warn!(
                    "[capture] loop region {loop_start}..{region_end}: composition budget unavailable; \
                     keeping the per-pass clips instead"
                );
                continue;
            };
            for index in &cluster {
                consumed[*index] = true;
            }
            let order = cluster
                .iter()
                .map(|index| metas[*index].order)
                .max()
                .unwrap_or(0);
            // 【合成带的 take 取区域内最大的 take 号】`CapturePcm.version` 用它做
            // 缓存代次；新增一圈必须让版本前进，否则下游可能复用旧 PCM。
            let take = cluster
                .iter()
                .map(|index| metas[*index].take)
                .max()
                .unwrap_or(0);
            composites.push((take, order, segment, fingerprint));
        }
    }

    // ── 5. 建带：每个 take 一条普通带（含 inactive 段），每个 cluster 一条合成带 ─
    let mut tapes: Vec<Tape<'a>> = Vec::new();
    let mut take_fingerprints: std::collections::HashMap<u64, Option<u64>> =
        std::collections::HashMap::new();
    for take in takes {
        take_fingerprints
            .entry(take.id)
            .or_insert(take.content_fingerprint);
    }
    for take in takes {
        let indices: Vec<usize> = metas
            .iter()
            .enumerate()
            .filter(|(_, meta)| meta.take == take.id)
            .map(|(index, _)| index)
            .collect();
        if indices.is_empty() {
            continue;
        }
        let mut segments = Vec::with_capacity(indices.len());
        let mut offsets = Vec::with_capacity(indices.len());
        let mut orders = Vec::with_capacity(indices.len());
        let mut active = Vec::with_capacity(indices.len());
        let mut frames = 0usize;
        let mut sample_rate = 0u32;
        for index in indices {
            let meta = &metas[index];
            offsets.push(frames);
            frames = frames.saturating_add(meta.segment.filled);
            orders.push(meta.order);
            active.push(!consumed[index]);
            sample_rate = sample_rate.max(meta.segment.sample_rate);
            segments.push(TapeSegment::Borrowed(meta.segment));
        }
        let content_fingerprint = take_fingerprints
            .get(&take.id)
            .copied()
            .flatten()
            .unwrap_or_else(|| content_fingerprint_of_segments(&segments, sample_rate, frames));
        tapes.push(Tape {
            take: take.id,
            sample_rate,
            segments,
            offsets,
            orders,
            active,
            frames,
            source_key: source_id(take.id),
            loop_region: None,
            content_fingerprint,
        });
    }
    for (take, order, segment, fingerprint) in composites {
        let sample_rate = segment.sample_rate;
        let frames = segment.filled;
        // 【先取身份再移动段】`segment` 是 `Owned` 段，移进 `TapeSegment` 之后
        // 就不能再读它的字段；区域身份必须在移动前落成局部变量。
        let loop_region = (
            segment.loop_start.unwrap_or(0),
            segment.loop_end.unwrap_or(0),
        );
        let source_key = loop_source_id(loop_region.0, loop_region.1);
        tapes.push(Tape {
            take,
            sample_rate,
            segments: vec![TapeSegment::Owned(Box::new(segment))],
            offsets: vec![0],
            orders: vec![order],
            active: vec![true],
            frames,
            source_key,
            loop_region: Some(loop_region),
            content_fingerprint: fingerprint,
        });
    }
    (tapes, dropped)
}

/// 把一组按录制顺序排好的段聚成"工程时间上互相重叠"的 cluster。
///
/// 【为什么要求**重叠**而不是相邻】"只录了循环的前 10 秒和后 10 秒"是两次独立的
/// 补录，必须保持两个 Clip；只有后一圈真正盖住前一圈的一部分时，才需要合成
/// （后圈覆盖它走到的帧、前圈保留其余部分）。
fn cluster_metas(metas: &[SegmentMeta<'_>], ordered: &[usize]) -> Vec<Vec<usize>> {
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    let mut cluster_end = i64::MIN;
    for &index in ordered {
        let span = metas[index].segment.span();
        if let Some(last) = clusters.last_mut() {
            if span.start < cluster_end {
                last.push(index);
                cluster_end = cluster_end.max(span.end);
                continue;
            }
        }
        clusters.push(vec![index]);
        cluster_end = span.end;
    }
    clusters
}

/// 把一个 cluster 合成一份 PCM。
///
/// 【语义】后一圈只覆盖它**实际录到**的帧，没覆盖到的帧保留前一圈；coverage 是
/// 各圈真实覆盖区间的并集（洞不宣称）。返回 `(合成段, 内容指纹)`。
fn compose_loop_cluster(
    metas: &[SegmentMeta<'_>],
    cluster: &[usize],
    loop_start: i64,
    loop_end: i64,
    reserve: &mut impl FnMut(usize) -> Option<crate::budget::Reservation>,
) -> Option<(Segment, u64)> {
    let origin = cluster
        .iter()
        .map(|index| metas[*index].segment.span().start)
        .min()?;
    let end = cluster
        .iter()
        .map(|index| metas[*index].segment.span().end)
        .max()?;
    let filled = usize::try_from(end.checked_sub(origin)?).ok()?;
    if filled == 0 {
        return None;
    }
    let channels = cluster
        .iter()
        .map(|index| metas[*index].segment.planes.len())
        .max()
        .unwrap_or(0)
        .clamp(1, 2);
    let bytes = filled
        .checked_mul(channels)?
        .checked_mul(std::mem::size_of::<f32>())?;
    let reservation = reserve(bytes)?;
    let sample_rate = cluster
        .iter()
        .map(|index| metas[*index].segment.sample_rate)
        .max()
        .unwrap_or(0);
    let mut planes = vec![vec![0.0_f32; filled]; channels];
    let mut covered: Vec<Range<usize>> = Vec::new();
    // 【必须按录制顺序从旧到新】后一圈覆盖前一圈；反过来会把第一圈写在最上面。
    for &index in cluster {
        let segment = metas[index].segment;
        let offset = usize::try_from(segment.origin.checked_sub(origin)?).ok()?;
        for range in segment_ranges(
            &segment.coverage,
            segment.coverage_len,
            segment.coverage_overrun,
            segment.filled,
        ) {
            let start = offset.checked_add(range.start)?;
            let end = offset.checked_add(range.end)?.min(filled);
            if start >= end {
                continue;
            }
            let mut copied = false;
            for (channel, plane) in planes.iter_mut().enumerate().take(channels) {
                // 单声道段复制到两个输出平面（与 `raw_tape` 的展开一致）。
                let Some(source) = segment
                    .planes
                    .get(channel)
                    .or_else(|| segment.planes.first())
                else {
                    continue;
                };
                let len = end - start;
                if source.len() >= range.end {
                    plane[start..end].copy_from_slice(&source[range.start..range.start + len]);
                    copied = true;
                }
            }
            // 【只宣称真的拷到的帧】平面比声明短是畸形数据；把没拷到的区间
            // 记进 coverage 会让播放侧把零当成"我们录到的静音"。
            if copied {
                covered.push(start..end);
            }
        }
    }
    // 覆盖区间按坐标排序后再合并 —— 后一圈可能先写 0..40、前一圈再补 40..100，
    // 到达顺序不是坐标顺序；`push_merged` 只接受升序输入。
    covered.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in covered {
        push_merged(&mut merged, range);
    }
    let mut coverage = std::array::from_fn(|_| 0..0);
    let mut coverage_len = 0_usize;
    let mut coverage_overrun = false;
    for range in merged {
        if coverage_len >= COVERAGE_SLOTS {
            // 槽位用尽：语义退化为"整段都算录到"（与 Segment::coverage 的既有约定一致）。
            coverage_overrun = true;
            coverage_len = 0;
            break;
        }
        coverage[coverage_len] = range;
        coverage_len += 1;
    }
    let mut peak = [0.0_f32; 2];
    for (channel, plane) in planes.iter().enumerate() {
        peak[channel.min(1)] = plane.iter().fold(0.0_f32, |acc, value| {
            if value.is_finite() {
                acc.max(value.abs())
            } else {
                acc
            }
        });
    }
    let fingerprint = content_fingerprint_of_planes(&planes, sample_rate);
    Some((
        Segment {
            origin,
            sample_rate,
            planes,
            filled,
            loss: SegmentLoss::First,
            loop_start: Some(loop_start),
            loop_end: Some(loop_end),
            pass_id: 0,
            source_key: Some(loop_source_id(loop_start, loop_end)),
            peak,
            closed: ClosedReason::Stopped,
            coverage,
            coverage_len,
            coverage_overrun,
            _reservation: Some(reservation),
        },
        fingerprint,
    ))
}

/// 对一组带（普通 + 合成）计算内容指纹（BLAKE3 前 8 字节）。
///
/// 【为什么不是 `content_hash(segments)`】后者按段哈希，而一条带的内容是"段按
/// 顺序拼接"。同内容换一种段划分应当命中同一份分析缓存，所以哈希的是拼接后的
/// 平面。
fn content_fingerprint_of_segments(
    segments: &[TapeSegment<'_>],
    sample_rate: u32,
    frames: usize,
) -> u64 {
    let channels = segments
        .iter()
        .map(|segment| segment.planes.len())
        .max()
        .unwrap_or(0);
    let mut planes = vec![vec![0.0_f32; frames]; channels];
    let mut base = 0usize;
    for segment in segments {
        for (channel, plane) in segment.planes.iter().enumerate() {
            planes[channel][base..base + segment.filled].copy_from_slice(&plane[..segment.filled]);
        }
        base += segment.filled;
    }
    content_fingerprint_of_planes(&planes, sample_rate)
}

/// 平面的内容指纹（采样率 + 声道 + 帧数 + 逐样本 bit）。
fn content_fingerprint_of_planes(planes: &[Vec<f32>], sample_rate: u32) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hfs-capture-tape-v1");
    hasher.update(&sample_rate.to_le_bytes());
    hasher.update(&(planes.len() as u32).to_le_bytes());
    hasher.update(&(planes.first().map(Vec::len).unwrap_or(0) as u64).to_le_bytes());
    for plane in planes {
        for sample in plane {
            hasher.update(&sample.to_le_bytes());
        }
    }
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// 循环合成带的源 id（稳定身份 = 区域起点 + 终点）。
pub fn loop_source_id(loop_start: i64, loop_end: i64) -> String {
    format!("capture://loop/{loop_start}/{loop_end}")
}

/// 由素材带构造源 PCM 表（渲染与波形共用）。
///
/// 【为什么过滤 `has_active`】被循环合成完全消费的普通带不再被任何 Clip 引用；
/// 把它也发布出去只会让下游多持有一份永远不会被读的 PCM。
pub fn sources_from_tapes(
    tapes: &[Tape<'_>],
) -> std::collections::HashMap<String, std::sync::Arc<crate::types::CapturePcm>> {
    tapes
        .iter()
        .filter(|tape| tape.has_active())
        .map(|tape| {
            (
                tape.source_key(),
                std::sync::Arc::new(crate::types::CapturePcm {
                    // 【T-S1-1：覆盖跟着源一起走】`concat_planes` 把"我们没拿到样本"
                    // 的帧写成数字零；不带覆盖的话，下游无法把那段零与"用户真的安静"
                    // 分开，于是它按满幅输出、盖掉宿主原声 —— 洞的两侧各是一次硬切。
                    covered: tape.covered_ranges(),
                    sample_rate: tape.sample_rate,
                    planes: tape.concat_planes(),
                    version: tape.take,
                    _reservation: None,
                }),
            )
        })
        .collect()
}

/// 内容 id → 分析指纹。合成源的内容变化必须让缓存键变化。
pub fn fingerprints_from_tapes(tapes: &[Tape<'_>]) -> std::collections::HashMap<String, u64> {
    tapes
        .iter()
        .map(|tape| (tape.source_key(), tape.content_fingerprint()))
        .collect()
}

/// 工程区间的帧数。
///
/// 【为什么写成一个函数而不是到处 `(end - start) as usize`】`Range` 没有 `len()`，
/// 而减法在 `i64` 上写错顺序（`start - end`）会得到一个巨大的无符号数。一处定义。
fn frames_of(span: &Range<i64>) -> usize {
    (span.end - span.start).max(0) as usize
}

/// 一段已解决覆盖关系的工程区间，指向某条素材带上的一个连续窗口。
#[derive(Debug, Clone)]
struct Piece {
    /// 工程采样区间（左闭右开）。
    span: Range<i64>,
    /// 所属素材带（`tapes` 的下标）。
    tape: usize,
    /// 该区间起点在带内的帧偏移。
    offset: usize,
    /// 录制顺序（`resolve` 的唯一排序键）。
    ///
    /// 【为什么不用 `(tape, offset)`】普通带可能同时含有循环段之前和之后的
    /// 非循环段，而合成带的下标排在它们后面；只看 tape 下标会让合成带错误地
    /// 压过更晚录的非循环段。`order` 是段级的录制顺序，跨带可比。
    order: u64,
}

/// 把全部素材带里的段变成"待铺开的片"。
///
/// 【为什么跳过 `active = false`】它们已经被循环合成段取代；再铺一遍会让同一段
/// 音频以两个身份同时出现在时间线上。
fn pieces_from_tapes(tapes: &[Tape<'_>]) -> Vec<Piece> {
    let mut seeds = Vec::new();
    for (tape_index, tape) in tapes.iter().enumerate() {
        for (index, segment) in tape.segments.iter().enumerate() {
            if !tape.active[index] {
                continue;
            }
            if let Some(piece) = clamp_piece(Piece {
                span: segment.span(),
                tape: tape_index,
                offset: tape.offsets[index],
                order: tape.orders[index],
            }) {
                seeds.push(piece);
            }
        }
    }
    seeds
}

/// 投影与原始磁带共用的"最终片"入口。
fn resolved_pieces(tapes: &[Tape<'_>]) -> Vec<Piece> {
    coalesce(resolve(pieces_from_tapes(tapes)))
}

/// 一次投影的结果摘要（给状态栏与诊断用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineSummary {
    /// 生成的片段数。
    pub clips: usize,
    /// 片段覆盖的工程帧数（不含静音空洞）。
    pub covered_frames: u64,
    /// 整条时间线跨越的工程帧数（含空洞）。
    pub spanned_frames: u64,
    /// 被丢弃的倒放/非法段数。
    pub dropped_segments: usize,
    /// 带循环身份的段数（宿主给了 cycle 元数据，或捕获侧识别出回卷）。
    ///
    /// 【它是诊断读数】循环身份参与**分组与合成**（同一区域的重叠圈合成一份 PCM），
    /// 但最终的覆盖关系仍由录制顺序决定（见 [`resolved_pieces`]）。这个数回答
    /// "这段素材有几段是循环录出来的"，排查"为什么循环录制少了一段"时需要它。
    pub loop_passes: usize,
    /// 循环合成区域的个数（一个区域一个合成 Clip 的候选）。
    ///
    /// 【为什么与 `loop_passes` 分开】前者回答"有几段是循环录出来的"（诊断），
    /// 后者回答"有几份合成源"（投影结果）。一个区域可能有很多圈，也可能因为
    /// 预算不足而没有合成。
    pub loop_regions: usize,
}

/// 把**全部** take 的段投影成一条时间线。`bpm` 由调用方给出（宿主 tempo 未知时用默认值）。
///
/// 【为什么输入是全部 take 而不是"活动 take"】用户补录一句时的预期是"那一句被替换"，
/// 而不是"之前录的全没了"。把全部段放在同一张覆盖图上，这条语义就是规则本身的结果；
/// 而"活动 take 单选"会让第二次录制把整条时间轴换掉。
///
/// 【为什么非法段是"丢弃"而不是"报错"】一段含 NaN 的音频不该让整条时间线消失 ——
/// 其余段是好的，用户要能听见它们。丢弃并计数，与 `render/input.rs` 的既有纪律一致。
pub fn project(takes: &[ProjectionTake<'_>], bpm: f64) -> (TimelineState, TimelineSummary) {
    let (tapes, dropped_segments) = build_tapes(takes);
    project_tapes(&tapes, dropped_segments, bpm)
}

/// 由**已经建好的**素材带投影时间线。
///
/// 【为什么单独暴露】`CaptureStore` 要在一趟投影里同时得到时间线、源 PCM 与
/// 内容指纹；让它们各自调用 `project` 就会把循环合成（可能几十 MB）重复做几遍。
pub fn project_tapes(
    tapes: &[Tape<'_>],
    dropped_segments: usize,
    bpm: f64,
) -> (TimelineState, TimelineSummary) {
    let mut summary = TimelineSummary {
        dropped_segments,
        // 只数普通带里的原始段：合成段也带 `loop_start`，再数一遍就是双倍。
        loop_passes: tapes
            .iter()
            .filter(|tape| !tape.is_composite())
            .flat_map(|tape| tape.segments.iter())
            .filter(|segment| segment.loop_start.is_some())
            .count(),
        loop_regions: tapes.iter().filter(|tape| tape.is_composite()).count(),
        ..TimelineSummary::default()
    };

    let mut timeline = TimelineState {
        bpm: if bpm.is_finite() && bpm > 0.0 {
            bpm
        } else {
            120.0
        },
        ..TimelineState::default()
    };
    // 【为什么必须先清空】`TimelineState::default()` 自带一条 "Main" 轨（它服务于
    // 独立 App 的"新建工程"）。留着它会多出一条永远没有片段的轨道 —— 用户会看到
    // 一个空轨，并以为录制漏了一条。
    timeline.tracks.clear();
    timeline.selected_track_id = Some(CAPTURE_TRACK_ID.to_owned());
    let capture_track: hifishifter_kernel::state::Track = match serde_json::from_value(json!({
        "id": CAPTURE_TRACK_ID,
        "name": CAPTURE_TRACK_NAME,
        "order": 0,
        // 【为什么这条轨道默认开启合成】`compose_enabled` 是"要不要处理这条轨"的
        // 总开关：关着的时候 `hifigan_effect_flags` 一律返回全假、效果曲线被
        // `gate_hifigan_effect_curves` 整条剥掉（设计如此：听到未经改动的原音频）。
        // 而这条轨道**只为被处理而存在** —— 它是插件自己造出来的编辑轨，宿主那边
        // 没有任何"原声"语义需要保留。默认关着会让"画完参数线不生效"成为默认行为，
        // 而界面上只有一个不说原因的空结果。
        //
        // 【为什么默认开启不改变"还没画线时"的声音】`does_clip_need_processor_render`
        // 在没有曲线、没有效果、没有速率变化时返回假 —— 声码器根本不会跑。所以
        // 开启只让"画了线"生效，不让"没画线"变成另一种声音。
        "compose_enabled": true,
    })) {
        Ok(track) => track,
        Err(error) => {
            // 【降级而不是 panic】见片段那一处的说明：这条路径在宿主 UI 线程上。
            // 没有捕获轨道就没有可放的片段，如实返回一份空时间线而不是崩溃。
            log::error!("[capture] the capture track could not be built: {error}");
            return (timeline, summary);
        }
    };
    timeline.tracks.push(capture_track);

    let pieces = resolved_pieces(tapes);

    let mut index = 0_usize;
    for piece in pieces {
        let tape = &tapes[piece.tape];
        let rate = tape.sample_rate.max(1) as f64;
        let frames = frames_of(&piece.span);
        summary.spanned_frames += frames as u64;
        // 【为什么逐片判静音而不是逐段】一个段可以是"前半段有声、后半段静音"
        // （用户在某处停止演奏）。按段判定会把有声的部分一起丢掉。
        //
        // 【为什么判据是"整片"而不是"逐块"】静音**留在片段里**（见模块头）：只有整片
        // 都没有可听内容时才不产生片段，而那种片只可能出现在"两次录制之间"或
        // "整次录制都是静音"这两种场合 —— 前者那里本来就该是空的。
        if tape.is_silent(piece.offset, frames) {
            continue;
        }
        summary.covered_frames += frames as u64;
        index += 1;
        let source = tape.source_key();
        let start_sec = piece.span.start as f64 / rate;
        let length_sec = frames as f64 / rate;
        let source_start_sec = piece.offset as f64 / rate;
        let source_end_sec = (piece.offset + frames) as f64 / rate;
        let id = tape.clip_id(piece.offset);
        // 【为什么名字里是时长而不是起点】片段在时间轴上的**位置**已经画出来了，
        // 名字里再写一遍等于浪费一列宽度；用户从名字里想读到的是"这一段有多长"。
        // 索引仍然回答"这是第几片"，它与位置无关，因此保留。
        let name = format!("#{index} @ {length_sec:.3}s");
        // 短 clip 不能两侧各淡 2 ms（会叠在一起），按半长夹一下。
        let edge_fade = CAPTURE_EDGE_FADE_SEC.min(length_sec / 2.0);
        // 【T-A1-5】2 ms 边缘淡化只加在**这条 take 的真实外沿**上。
        //
        // 【为什么】洞把 take 切成两片时，中间那条边界不是"内容开始/结束"，而是
        // "我们没录到的那一段"。在那里再加一次 2 ms 淡化，会与覆盖边界的 20 ms
        // 等功率过渡叠在同一位置，形成"先掉到零、再爬回来"的双斜坡 —— 听感是
        // 一次被吞掉的 2 ms，而它还会污染诊断读数（看起来像覆盖边没接好）。
        // 内部边界交给 `edge_gain` 一份实现统一负责。
        let at_take_head = piece.offset == 0;
        let at_take_tail = piece.offset + frames >= tape.frames();
        let mut clip: hifishifter_kernel::state::Clip = match serde_json::from_value(json!({
            "id": id,
            "track_id": CAPTURE_TRACK_ID,
            "name": name,
            "start_sec": start_sec,
            "length_sec": length_sec,
            "fade_in_sec": if at_take_head { edge_fade } else { 0.0 },
            "fade_out_sec": if at_take_tail { edge_fade } else { 0.0 },
        })) {
            Ok(clip) => clip,
            Err(error) => {
                log::error!("[capture] clip {id} could not be built: {error}");
                continue;
            }
        };

        // 【为什么 `duration_*` 是整条带的长度】它是"这份媒体有多长"，而不是"这一片有多
        // 长"。片段自己的长度在 `length_sec` 里，两者此前混用同一个量，于是源窗一旦
        // 不等于整段（被切过之后就是如此）就自相矛盾。
        // 【降级而不是 panic】`build` 在 `capture_status` 路径上被调用，而那条路径
        // **在宿主 UI 线程上**、没有 `catch_unwind`：一次反序列化失败就穿过 C ABI
        // 变成宿主崩溃，且完全无法归因。与"逐条降级"的既有纪律一致 —— 记一条 error，
        // 跳过这一片，其余照常。
        let take: hifishifter_kernel::state::ClipTake = match serde_json::from_value(json!({
            "id": format!("{id}_take_1"),
            "name": name,
            "source_path": source,
            // 【内容身份 = 源键 + 指纹】`source` 是 `capture://{take}` 或
            // `capture://loop/{start}/{end}`；会话侧会把素材路径重写成**会话私有**的
            // 物化路径（`hfs-ui-{pid}-{N}-`），而分析缓存读的是 `content_id` 对应的
            // `content_fingerprints`（PCM 哈希）。源键稳定、指纹随内容变化，两者缺一不可。
            "content_id": source,
            "source_start_sec": source_start_sec,
            "source_end_sec": source_end_sec,
            "source_sample_rate": tape.sample_rate,
            "duration_sec": tape.frames() as f64 / rate,
            "duration_frames": tape.frames() as u64,
            "playback_rate": 1.0,
        })) {
            Ok(take) => take,
            Err(error) => {
                log::error!("[capture] take for clip {id} could not be built: {error}");
                continue;
            }
        };
        clip.takes.push(take);
        clip.active_take_id = Some(format!("{id}_take_1"));
        clip.normalize_takes();
        timeline.clips.push(clip);
    }
    timeline
        .clips
        .sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    summary.clips = timeline.clips.len();
    timeline.project_sec = timeline
        .clips
        .iter()
        .map(|clip| clip.start_sec + clip.length_sec)
        .fold(0.0_f64, f64::max);
    (timeline, summary)
}

/// 磁带帧 → 工程帧的分段映射（与投影同一份覆盖结果）。
///
/// 【为什么与投影共用 `resolved_pieces`】映射回答的是"这一帧磁带内容在工程哪里"，
/// 而"哪一帧属于哪一片"正是覆盖关系本身。另写一套区间运算，就会在"补录盖住前半段"
/// 这类形状上与投影分叉 —— 于是声音按一个位置读、界面按另一个位置画。
///
/// 【顺序】按 take 号、再按带内偏移排序。读方按磁带帧命中，顺序只影响日志可读性。
pub fn project_map(tapes: &[Tape<'_>]) -> Vec<crate::project_map::ProjectMapSegment> {
    let mut segments = Vec::new();
    for piece in resolved_pieces(tapes) {
        let tape = &tapes[piece.tape];
        let frames = frames_of(&piece.span);
        if frames == 0 {
            continue;
        }
        segments.push(crate::project_map::ProjectMapSegment {
            tape_start: piece.offset as i64,
            tape_end: (piece.offset + frames) as i64,
            project_start: piece.span.start,
            take: tape.take,
        });
    }
    segments.sort_by_key(|segment| (segment.take, segment.tape_start));
    segments.truncate(crate::project_map::PROJECT_MAP_SLOTS);
    segments
}

/// 从投影输入直接算一份映射（`CaptureStore` 在重建投影缓存时用）。
pub fn project_map_from_takes(
    takes: &[ProjectionTake<'_>],
) -> Vec<crate::project_map::ProjectMapSegment> {
    let (tapes, _) = build_tapes(takes);
    project_map(&tapes)
}

/// 素材的**未处理** PCM：把投影出的片段按工程位置原样铺成一份快照（"原始磁带"）。
///
/// 【为什么必须直接拷样本，而不是复用 `mix_plain_regions`】那个函数服务的是 **ARA** 通路，
/// 它的 `start_in_modification_time` 遵循**宿主**的单位约定（见该函数的说明与
/// `the_plain_path_converts_the_project_rate_before_indexing_the_source`）。
/// Capture 的区间用的是**我们自己的**单位（源速率秒），两者并不相同 —— 实测按它读时
/// 会把"秒"当成"样本下标"，铺出来是一段阶梯状的垃圾：**听感上就是噪音**。
///
/// 原始磁带要表达的东西极其简单："把捕获到的样本原样播一遍"。那就**直接拷样本**：
/// 没有单位换算、没有重采样、没有插值，因而不可能因为约定不一致而出错。
pub fn raw_tape(takes: &[ProjectionTake<'_>]) -> Option<CaptureTape> {
    let (tapes, _) = build_tapes(takes);
    let pieces = resolved_pieces(&tapes);
    if pieces.is_empty() {
        return None;
    }
    // 【为什么取最大采样率当输出域】捕获在采样率变化时会停止本次录制，因此同一批素材
    // 的率必然一致；取最大只是兜底，不改变语义。
    let rate = tapes
        .iter()
        .map(|tape| tape.sample_rate)
        .max()
        .filter(|rate| *rate > 0)?;
    let start = pieces.iter().map(|piece| piece.span.start).min()?;
    let end = pieces.iter().map(|piece| piece.span.end).max()?;
    let frames = usize::try_from(end.checked_sub(start)?).ok()?;
    if frames == 0 {
        return None;
    }
    let bytes = frames.checked_mul(8)?;
    let reservation = crate::budget::global_budget().reserve(bytes)?;
    let mut left = vec![0.0_f32; frames];
    let mut right = vec![0.0_f32; frames];
    // 【T1：宿主帧域的真实覆盖区间】只有"从宿主样本里拷过来"的帧才进这里。
    // 空表示"整份快照都算录到了"（旧 sidecar / ARA 通路的既有语义）。
    let mut covered: Vec<std::ops::Range<i64>> = Vec::new();
    for piece in pieces {
        let tape = &tapes[piece.tape];
        // 逐片按**它自己的**采样率换算到输出域（同率时是恒等，异率时按比例定位）。
        let scale = tape.sample_rate.max(1) as f64 / rate as f64;
        let base = ((piece.span.start - start) as f64 * scale).round() as i64;
        let count = frames_of(&piece.span);
        for (segment, segment_base, lo, hi) in tape.covered_slices(piece.offset, count) {
            let Some(source_left) = segment.planes.first() else {
                continue;
            };
            for local in lo..hi {
                // 【洞不得让后面的样本前移】目标位置由**这一帧在磁带上的绝对位置**
                // 决定（`segment_base + local`，再减掉片起点），而不是"已经写了多少帧"。
                // 此前用后者：覆盖表里每出现一个洞，洞之后的全部内容就左移一个洞长 ——
                // 实测 0.4~0.7 s 的整体错位，而且只在"有洞"的素材上出现。
                let tape_frame = (segment_base + local) as i64 - piece.offset as i64;
                let target = base + (tape_frame as f64 * scale).round() as i64;
                if target < 0 || target as usize >= frames {
                    continue;
                }
                let target = target as usize;
                left[target] = source_left[local];
                right[target] = match segment.planes.get(1) {
                    // 单声道捕获：两个输出平面同内容（与 `pass_through` 的展开一致）。
                    Some(plane) if plane.len() > local => plane[local],
                    _ => source_left[local],
                };
                // 记下"这一帧在宿主帧域属于我们"；相邻就地合并。
                let host = start.saturating_add(target as i64);
                match covered.last_mut() {
                    Some(last) if last.end == host => last.end = host.saturating_add(1),
                    _ => covered.push(host..host.saturating_add(1)),
                }
            }
        }
    }
    let mut snapshot = CaptureTape {
        sample_rate: rate,
        origin_sample: start,
        left,
        right,
        covered,
        reservation: Some(reservation),
    };
    // 与合成路径同一纪律：逐 bit 相同才归并，且归并会把额度退回去。
    let _ = snapshot.compact_mono();
    Some(snapshot)
}

/// 一次录制的**前导读数**：我们宣称拥有之前，有多少帧是我们没拿到的。
///
/// 【为什么这条读数值得存在】"起播 0.4~0.7 s 一次咔"这个症状的两种成因（覆盖表宣称了
/// 不可信的帧 / 覆盖表正确但回退目标为空）在**同一条日志**上就能分开：
///   * `synthetic_frames` > 0 且 `first_signal_sec` ≈ 它 ⇒ 覆盖表是对的，那一段确实
///     不是我们的 —— 咔若仍在，问题在回退（R2）；
///   * `synthetic_frames` == 0 而用户仍然听到 0.4~0.7 s 的咔 ⇒ 覆盖表**错误地**宣称了
///     那段（R1 没有被修掉）。
///
/// 两个读数都只读事实，不改任何行为。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LeadIn {
    /// 第一个"属于我们"的帧在带内的偏移（帧）。空 = 整条带都不属于我们。
    pub synthetic_frames: u64,
    /// 第一个**非零**样本在带内的偏移（秒）。`None` = 整条带都是零。
    pub first_signal_sec: Option<f64>,
    /// **假洞**：`synthetic_frames` 之前存在非零样点。
    ///
    /// 【为什么这条断言值得存在】覆盖表只该宣称"这一段我们拷过"。如果它把一段**真实
    /// 录音**排除在外，播放侧就会在那一段回退宿主原声（参数线不生效），并在边界处做
    /// 一次源切换 —— 那就是用户听到的"起播 0.4~0.7 s 一次咔"。
    ///
    /// round 23 就是这样：`trusted = [31568, …]` 把 0.658 s 的真实音乐声明成了洞。
    /// 当时唯一的发现途径是用户复听。这条断言把同一件事变成一行 ERROR。
    pub falsified: bool,
}

/// 量一次录制的前导（见 [`LeadIn`]）。**纯读**。
pub fn lead_in(segments: &[Segment]) -> LeadIn {
    let takes = [ProjectionTake {
        id: 0,
        segments,
        content_fingerprint: None,
    }];
    let (tapes, _) = build_tapes(&takes);
    let Some(tape) = tapes.first() else {
        return LeadIn::default();
    };
    let synthetic_frames = tape
        .covered_ranges()
        .first()
        .map(|range| range.start as u64)
        .unwrap_or(tape.frames() as u64);
    let rate = tape.sample_rate.max(1) as f64;
    let mut first_signal_sec = None;
    for (segment, base) in tape.segments.iter().zip(&tape.offsets) {
        let Some(plane) = segment.planes.first() else {
            continue;
        };
        if let Some(index) = plane.iter().position(|sample| *sample != 0.0) {
            first_signal_sec = Some((*base + index) as f64 / rate);
            break;
        }
    }
    // 【假洞】第一个非零样点落在"我们宣称不属于自己"的那一段里。
    //
    // 留 1 帧容差：`synthetic_frames` 与 `first_signal_sec` 都按帧取整，边界上的
    // 一个采样不应该被算成"整段都是我们的"。
    let falsified =
        first_signal_sec.is_some_and(|sec| (sec * rate).round() as u64 + 1 < synthetic_frames);
    LeadIn {
        synthetic_frames,
        first_signal_sec,
        falsified,
    }
}

/// 单个 take 的投影（便利入口；语义与 [`project`] 逐字段一致）。
pub fn build(segments: &[Segment], take_id: u64, bpm: f64) -> (TimelineState, TimelineSummary) {
    project(
        &[ProjectionTake {
            id: take_id,
            segments,
            content_fingerprint: None,
        }],
        bpm,
    )
}

/// 素材 id：**一个 take 一份源**。
///
/// 【为什么不是一段一份】片段可以跨段（见模块头），而一个片段只能引用一份源 ——
/// 段一份源会让跨段片段无法表达。带上 take 号是必须的：两次录制的内容不同，
/// 共用一个 id 会让"上一次 take 的源"被这一次引用。
pub fn source_id(take_id: u64) -> String {
    format!("capture://{take_id}")
}

/// 片段 id。**稳定**：同一个 take 的同一段带内音频永远是同一个 id。
///
/// 【为什么键是 `(take, 带内偏移)` 而不是投影序号或段号】补录一次会让后面的片整体
/// 后移，序号随之全变 —— 用户在那个片段上的选择与编辑会在重新投影后错位到别的片段上。
/// 段号则会随**内存容器**的划分变化（8 秒一段），而容器与内容无关。
/// `(take, 带内偏移)` 只描述"这是哪一次录制的哪一段音频"：没被覆盖的片保持 id 不变，
/// 被覆盖的片本来就该换一个身份。
pub fn clip_id(take_id: u64, offset: usize) -> String {
    format!("capture-clip-{take_id}-{offset}")
}

/// 把一条**已经组装好的** Capture 时间线里的负起点 clip 夹到工程 0。
///
/// 【为什么投影之外还要这一层】旧工程/旧会话可能在本次修复之前就投影出了负起点
/// clip。渲染器拿到负起点时只会把窗口起点夹到 0，**不会**平移源窗口；这里在
/// Capture 的渲染输入上做同样的裁剪（窗口 + 源偏移 + 淡入/吸附偏移同时移动），
/// 于是即使投影这一层被绕过，raw 与 processed 也不会相差一个 pre-roll。
///
/// 返回被裁剪的 clip 数（调用方据此记一次限流日志）。
pub fn clamp_timeline_to_project(timeline: &mut TimelineState) -> usize {
    let mut trimmed = 0_usize;
    timeline.clips.retain_mut(|clip| {
        if !clip.start_sec.is_finite() || clip.start_sec >= 0.0 {
            return true;
        }
        let pre = -clip.start_sec;
        if !pre.is_finite() || !clip.length_sec.is_finite() || clip.length_sec <= pre {
            return false;
        }
        clip.start_sec = 0.0;
        clip.length_sec -= pre;
        let rate = if clip.playback_rate.is_finite() && clip.playback_rate > 0.0 {
            clip.playback_rate as f64
        } else {
            1.0
        };
        let source_shift = pre * rate;
        if clip.reversed {
            clip.source_end_sec -= source_shift;
        } else {
            clip.source_start_sec += source_shift;
        }
        // 淡入与吸附偏移都相对 clip 起点；起点前移了 pre，它们也前移同样的量。
        clip.fade_in_sec = (clip.fade_in_sec - pre).max(0.0);
        clip.snap_offset_sec = (clip.snap_offset_sec - pre).max(0.0);
        trimmed += 1;
        true
    });
    if trimmed > 0 {
        timeline.project_sec = timeline
            .clips
            .iter()
            .map(|clip| clip.start_sec + clip.length_sec)
            .fold(0.0_f64, f64::max);
    }
    trimmed
}

/// 把负的工程区间夹到素材域 `[0, ∞)`。
///
/// 【为什么投影也要做一次】捕获侧已经不再写负起点（pre-roll 在进入捕获时夹掉），
/// 但旧工程从 sidecar 恢复的 take 仍可能带负 origin。渲染侧把窗口起点夹到 0 时
/// **不会**同步平移源窗口 —— 于是内容会整体前移一个 pre-roll。这里在**唯一的**
/// 投影入口把区间和源偏移一起裁剪，`project` 与 `raw_tape` 因此看到同一份域。
fn clamp_piece(piece: Piece) -> Option<Piece> {
    if piece.span.start >= 0 {
        return Some(piece);
    }
    let frames = frames_of(&piece.span);
    if frames == 0 {
        return None;
    }
    let skip = piece
        .span
        .start
        .saturating_neg()
        .min(i64::try_from(frames).unwrap_or(i64::MAX)) as usize;
    if skip >= frames {
        return None;
    }
    Some(Piece {
        span: 0..piece.span.end,
        offset: piece.offset.saturating_add(skip),
        ..piece
    })
}

/// 按"后来的胜出"把片铺成互不相交的区间。
fn resolve(mut seeds: Vec<Piece>) -> Vec<Piece> {
    // 【排序键是段级录制顺序 `order` 而不是工程位置】"后来者胜出"里的"后来"
    // 指的是**录制顺序**。按位置排序会把规则弄反：位置靠前但录得晚的片会先被铺下，
    // 再被位置靠后但录得早的片覆盖 —— 于是循环录制的**最后一圈反而输给第一圈**，
    // 补录的一句也会输给它替换掉的那一句。
    //
    // 【为什么不是 `(tape, offset)`】普通带可能同时含有循环段之前和之后的非循环段，
    // 而合成带的下标排在它们后面；只看 tape 下标会让合成带错误地压过更晚录的段。
    seeds.sort_by_key(|piece| piece.order);
    let mut pieces: Vec<Piece> = Vec::new();
    for seed in seeds {
        let span = seed.span.clone();
        let mut next: Vec<Piece> = Vec::with_capacity(pieces.len() + 1);
        for piece in pieces.drain(..) {
            if piece.span.end <= span.start || piece.span.start >= span.end {
                next.push(piece);
                continue;
            }
            // 左残段：偏移不变（它离带起点还是那么远）。
            if piece.span.start < span.start {
                next.push(Piece {
                    span: piece.span.start..span.start,
                    ..piece.clone()
                });
            }
            // 右残段：偏移要加上被切掉的那一段长度。
            if piece.span.end > span.end {
                let consumed = (span.end - piece.span.start) as usize;
                next.push(Piece {
                    span: span.end..piece.span.end,
                    offset: piece.offset + consumed,
                    ..piece.clone()
                });
            }
        }
        next.push(seed);
        next.sort_by_key(|piece| piece.span.start);
        pieces = next;
    }
    pieces
}

/// 合并工程方向与**带内方向**都首尾相接的片：它们是同一段连续音频。
///
/// 【为什么不再要求"同一个段"】那是把**内存容器**的边界当成了内容边界 —— 一次 40 秒
/// 录制（5 个段）在时间轴上会变成 5 个片段，而"为什么被切成 5 段"对用户毫无意义。
/// 带（[`Tape`]）已经让跨段的偏移连续，因此那一条限制自然消失了。
///
/// 【为什么要求**两个**方向都连续】只要求工程方向连续会把"工程上相邻但带上跳了"
/// 的两段拼成一个 clip，而 clip 的源窗是**连续**区间 —— 那样源窗会跨过一段不存在的
/// 素材，渲染出错误的内容。
///
/// 【为什么还要求同一个 take】不同 take 的段是两次不同的录制，即使工程上首尾相接、
/// 带内偏移也连续，把它们拼成一个 clip 会让"这是哪一次录的"消失 —— 而 take 号是
/// 曲线上与清单里的身份。
fn coalesce(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for piece in pieces {
        match out.last_mut() {
            Some(last)
                if last.tape == piece.tape
                    && last.span.end == piece.span.start
                    && last.offset + frames_of(&last.span) == piece.offset =>
            {
                last.span.end = piece.span.end;
            }
            _ => out.push(piece),
        }
    }
    out
}

#[cfg(test)]
mod tests;
