//! 不可变播放快照；实时读者仅进入原子读区，退役缓冲由非实时发布线程安全回收。

use super::source::SourcePcm;
use hifishifter_ara::mapping::AraPlaybackRegion;
use hifishifter_plugin_core::sync::MutexExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// `reclaim` 等待 `registering` 归零的自旋上限（见 [`SnapshotPublisher::reclaim`]）。
/// 该窗口只有几条指令；仅在非实时线程使用，不阻塞音频线程。
const RECLAIM_SPIN_LIMIT: u32 = 4096;

#[derive(Debug)]
pub struct PlaybackSnapshot {
    pub sample_rate: u32,
    pub origin_sample: i64,
    pub left: Vec<f32>,
    /// worker逐bit校验相同后可省去右平面；空右平面表示读取左平面，不是右侧静音。
    pub right: Vec<f32>,
    /// 本快照**真的录到/渲染出**的宿主帧区间（升序、不重叠）。
    ///
    /// 【为什么必须有它】旧契约是"`[origin, origin+len)` 全属于我们"，于是快照里的
    /// 任何零都按权重 1.0 盖掉宿主原声。而零的来源只有一半是"录到了静音"，另一半是
    /// "我们根本没拿到样本"（起播窗口桥接、Gap 空洞、循环回卷裁缝）。后者必须回退
    /// 宿主原声 —— 那正是那段时间里真实播放的内容。
    ///
    /// **空 = 整份快照都算覆盖**（旧语义，供 ARA 通路与既有测试保持行为）。
    pub covered: Vec<std::ops::Range<i64>>,
    pub _reservation: Option<hifishifter_capture::budget::Reservation>,
}

impl PlaybackSnapshot {
    /// 只在非实时准备/发布线程执行。真正立体声与有符号零不同的平面绝不合并。
    pub fn compact_mono(&mut self) -> Result<(), SnapshotError> {
        if self.right.is_empty() {
            return Ok(());
        }
        if self.left.len() != self.right.len() {
            return Err(SnapshotError::InvalidGeometry);
        }
        if !self
            .left
            .iter()
            .zip(&self.right)
            .all(|(left, right)| left.to_bits() == right.to_bits())
        {
            return Ok(());
        }
        let bytes = self
            .right
            .len()
            .checked_mul(4)
            .ok_or(SnapshotError::BudgetExceeded)?;
        let refund = match &mut self._reservation {
            Some(reservation) => Some(
                reservation
                    .split_off(bytes)
                    .ok_or(SnapshotError::BudgetExceeded)?,
            ),
            None => None,
        };
        // 先释放实际缓冲再退额度，另一worker不能借已经退还但尚未释放的额度越过峰值。
        drop(std::mem::take(&mut self.right));
        drop(refund);
        Ok(())
    }
    /// 【本份快照"是什么内容"的指纹】只由采样率、起点与样本值决定，
    /// **与发布了几次无关**。
    ///
    /// 【为什么不能再用 `generation` 判断"输出源变了"】`generation` 回答的是
    /// "发布过几次"。同一份素材被重新合成一次（曲线没变、只是版本号动了），
    /// `generation` 会前进，于是音频线程以为换源、装填一次 64 帧接缝 —— 用户
    /// 听到的就是那个周期性的"咔"。真正的判据是内容：内容相同 ⇒ 不必淡化。
    ///
    /// 【为什么抽样就够】它只回答"这两份是不是同一段音频"。任何真实的编辑都会
    /// 让成片的样本变化，抽样到 65536 个点不可能全部相同；而代价与素材长度无关。
    fn content_fingerprint(&self) -> u64 {
        // FNV-1a：无需依赖，逐点累加即可。
        fn fold(hash: &mut u64, value: u64) {
            *hash ^= value;
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        fold(&mut hash, u64::from(self.sample_rate));
        fold(&mut hash, self.origin_sample as u64);
        fold(&mut hash, self.left.len() as u64);
        fold(&mut hash, self.right.len() as u64);
        let len = self.left.len().max(self.right.len());
        let step = (len / 65_536).max(1);
        let mut index = 0;
        while index < len {
            if let Some(value) = self.left.get(index) {
                fold(&mut hash, u64::from(value.to_bits()));
            }
            if let Some(value) = self.right.get(index) {
                fold(&mut hash, u64::from(value.to_bits()));
            }
            index += step;
        }
        hash
    }
    /// 实际平面占用；mono归并和退役快照均按存储字节而不是固定stereo倍率计费。
    fn storage_bytes(&self) -> Option<usize> {
        self.left
            .len()
            .checked_add(self.right.len())?
            .checked_mul(4)
    }
}

/// 一次分层拷贝的**覆盖读数**：这一块里有多少帧不属于我们、宿主输入在那一段有没有信号。
///
/// 【为什么由混音循环报告而不是调用方另算一遍】"哪一帧属于快照"这件事只在这里知道
/// （覆盖表在快照域、而块在宿主帧域，换算只有一处）。调用方若自己再算一遍，就是
/// 第二份实现 —— 两份实现必然漂移，而漂移的表现是"日志说没有洞、耳朵听到咔"。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LayeredProbe {
    /// 本块里**不属于我们**的帧数（未覆盖，或整块没有快照）。
    pub uncovered: usize,
    /// 那些帧上宿主输入的峰值；`None` = 本块没有未覆盖帧。
    pub input_peak: Option<f32>,
    /// 覆盖边（覆盖 ↔ 未覆盖的翻转点）是否落在本块内。
    pub edge: bool,
}

impl LayeredProbe {
    /// 把另一段（循环切分的第 2 段）的读数并进来。
    ///
    /// 【为什么需要】一个宿主块可以按循环边界切成两段，两段各自做一次分层拷贝。
    /// "这一块有多少帧不属于我们"是两段之和；"覆盖边在不在块内"是或；峰值取大。
    pub(crate) fn merge(&mut self, other: Self) {
        self.uncovered = self.uncovered.saturating_add(other.uncovered);
        self.edge |= other.edge;
        self.input_peak = match (self.input_peak, other.input_peak) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
}

#[derive(Debug, PartialEq)]
pub enum SnapshotError {
    InvalidGeometry,
    MissingSource,
    UnsupportedTransform,
    BudgetExceeded,
}

/// 共享几何/授权PCM校验；允许拉伸只用于真正kernel渲染入口，plain混音仍拒绝变速。
pub(crate) fn validate_regions(
    regions: &[AraPlaybackRegion],
    sources: &HashMap<String, Arc<SourcePcm>>,
    sample_rate: u32,
    allow_stretch: bool,
) -> Result<(i64, usize), SnapshotError> {
    validate_regions_with_fades(regions, sources, sample_rate, allow_stretch, false)
}
/// 原kernel已实现委托的包络；plain路径仍必须拒绝content fade，不暗中重复宿主处理。
pub(crate) fn validate_regions_with_fades(
    regions: &[AraPlaybackRegion],
    sources: &HashMap<String, Arc<SourcePcm>>,
    sample_rate: u32,
    allow_stretch: bool,
    allow_fades: bool,
) -> Result<(i64, usize), SnapshotError> {
    if sample_rate == 0 {
        return Err(SnapshotError::InvalidGeometry);
    }
    let mut origin = i64::MAX;
    let mut end = i64::MIN;
    for region in regions {
        let geometry = [
            region.start_in_modification_time,
            region.duration_in_modification_time,
            region.start_in_playback_time,
            region.duration_in_playback_time,
        ];
        if geometry.iter().any(|value| !value.is_finite())
            || region.start_in_modification_time < 0.0
            || region.duration_in_modification_time <= 0.0
            || region.duration_in_playback_time <= 0.0
        {
            return Err(SnapshotError::InvalidGeometry);
        }
        if (!allow_stretch
            && (region.duration_in_modification_time - region.duration_in_playback_time).abs()
                > 1e-9)
            || !allow_fades
                && (region.has_content_based_fade_at_head || region.has_content_based_fade_at_tail)
        {
            return Err(SnapshotError::UnsupportedTransform);
        }
        let source = sources
            .get(&region.audio_source_persistent_id)
            .ok_or(SnapshotError::MissingSource)?;
        if source.sample_rate == 0
            || !(1..=2).contains(&source.planes.len())
            || source.planes[0].is_empty()
            || source
                .planes
                .iter()
                .any(|plane| plane.len() != source.planes[0].len())
        {
            return Err(SnapshotError::InvalidGeometry);
        }
        // 【为什么源窗口越界不再是错误】源窗口超出源本身是**宿主可以合法给出**的：素材
        // 采样率与工程采样率不同时，宿主按工程速率折算修改时长（实测 Cubase 15：48kHz
        // 素材进 44.1kHz 工程，`durationMod=34.610703`，而 34.610703 × 44100 恰好等于源
        // 帧数；乘源速率 48000 则凭空多出 8.2%）。此前这里回 `InvalidGeometry`，代价是
        // **整条时间线一条片段都发布不出来**，用户只看到
        // "尚未应用：unsupported host region: InvalidGeometry"。
        //
        // ARA 对"读到源尾之后"的定义就是静音（宿主自己的 reader 也这么返回），所以越界
        // 只需读成静音，不必赔上整条时间线。映射层已在源头把窗口夹到源长度并记下现场
        // 数字（`ara/mapping.rs`），这里不再复算一遍 —— 越界的兜底在 `mix_plain_regions`
        // 的取点处（越界记静音），内核路径则由 `formant_cache` 夹到 `total_sec`。
        // 分配量取自播放域，与源窗口是否越界无关。
        let start = region.start_in_playback_time * sample_rate as f64;
        let stop =
            (region.start_in_playback_time + region.duration_in_playback_time) * sample_rate as f64;
        if start.abs() >= i64::MAX as f64 || stop.abs() >= i64::MAX as f64 {
            return Err(SnapshotError::InvalidGeometry);
        }
        origin = origin.min(start.round() as i64);
        end = end.max(stop.round() as i64);
    }
    if regions.is_empty() {
        return Ok((0, 0));
    }
    let frames = end
        .checked_sub(origin)
        .and_then(|span| usize::try_from(span).ok())
        .ok_or(SnapshotError::BudgetExceeded)?;
    if frames
        .checked_mul(8)
        .is_none_or(|bytes| bytes > hifishifter_capture::budget::global_budget().limit())
    {
        return Err(SnapshotError::BudgetExceeded);
    }
    Ok((origin, frames))
}

/// 普通/裁切的纯PCM混音不能用重采样冒充保调拉伸；后者由原kernel管线承担。
///
/// 【`project_rate` 是干什么的】`startInModificationTime` 的**单位由宿主决定**：素材率与
/// 工程率不同时，宿主按**工程**速率折算它（实测 Cubase 15：48 kHz 素材进 44.1 kHz 工程，
/// `durationMod` 是工程速率秒）。所以从"工程时间"定位到"源样本"必须除以一个速率比值，
/// 而不是直接用 `source.sample_rate` —— 后者隐含假设了"修改时长是源速率秒"。
///
/// 传 `None` 表示拿不到工程速率（宿主没通报、也无法从 ARA 本体取得），此时按宿主的原始
/// 单位直读，与改动前完全一致。这条路径只在**没有内核渲染**时使用（`RenderInput.timeline`
/// 为 `None`），而有内核渲染的那条已经由 `ara::mapping` 折算过。
pub(crate) fn mix_plain_regions(
    regions: &[AraPlaybackRegion],
    sources: &HashMap<String, Arc<SourcePcm>>,
    sample_rate: u32,
    project_rate: Option<f64>,
) -> Result<PlaybackSnapshot, SnapshotError> {
    let (origin, frames) = validate_regions(regions, sources, sample_rate, false)?;
    if regions.is_empty() {
        return Ok(PlaybackSnapshot {
            sample_rate,
            origin_sample: 0,
            left: vec![],
            right: vec![],
            covered: Vec::new(),
            _reservation: None,
        });
    }
    let reservation = hifishifter_capture::budget::global_budget()
        .reserve(frames * 8)
        .ok_or(SnapshotError::BudgetExceeded)?;
    let mut snapshot = PlaybackSnapshot {
        sample_rate,
        origin_sample: origin,
        left: vec![0.0; frames],
        right: vec![0.0; frames],
        covered: Vec::new(),
        _reservation: Some(reservation),
    };
    for region in regions {
        let source = &sources[&region.audio_source_persistent_id];
        // 【为什么是 `project / source` 而不是 `source`】宿主给的修改时长是**工程**速率秒，
        // 要先折回源自己的秒，再乘源速率换算成样本下标。工程速率缺席时退回旧行为。
        let rate = match project_rate {
            Some(rate) if rate.is_finite() && rate > 0.0 && source.sample_rate > 0 => {
                (source.sample_rate as f64 / rate).max(0.0)
            }
            _ => source.sample_rate as f64,
        };
        let begin = (region.start_in_playback_time * sample_rate as f64).round() as i64;
        let finish = ((region.start_in_playback_time + region.duration_in_playback_time)
            * sample_rate as f64)
            .round() as i64;
        for sample in begin..finish {
            let position = (region.start_in_modification_time + sample as f64 / sample_rate as f64
                - region.start_in_playback_time)
                * rate;
            let index = position.max(0.0).floor() as usize;
            let fraction = (position - index as f64) as f32;
            let output = (sample - origin) as usize;
            for (channel, target) in [&mut snapshot.left, &mut snapshot.right]
                .into_iter()
                .enumerate()
            {
                let plane = &source.planes[channel.min(source.planes.len() - 1)];
                // 【为什么越界要记静音，而不是重复最后一个样本】宿主可以合法给出超出源尾的
                // 修改时长（素材与工程采样率不同时按工程速率折算，见 `validate_regions`）。
                // 旧写法把 `first`/`second` 都夹到 `len()-1`，于是越界段会**一直重复最后一个
                // 样本** —— 一段直流，听感上是咔哒或嗡鸣。ARA 对"读到源尾之后"的定义是静音。
                if index >= plane.len() {
                    continue;
                }
                let first = index;
                let second = (first + 1).min(plane.len() - 1);
                target[output] += plane[first] + (plane[second] - plane[first]) * fraction;
            }
        }
    }
    Ok(snapshot)
}

/// 已发布快照 + **它自己的**读者计数。
///
/// 【为什么读者计数必须逐快照，而不是一个全局计数】退役快照只有在"读过**它**的读者"
/// 全部退出后才能释放。全局计数做不到这一点：播放时音频线程几乎总在读**当前**快照，
/// 全局计数因此恒非零，退役快照永远收不回来 ⇒ 预算被撑满 ⇒ 后续 `publish` 直接
/// `BudgetExceeded`，表现为"播放中改不动任何东西"。逐快照计数把"读当前"与"读退役"
/// 分开：退役快照的计数一归零就能回收，不必等整个音频线程静默。
struct RetainedSnapshot {
    readers: AtomicUsize,
    /// 【为什么是 `Arc`】一次渲染只产出一份 PCM，而**两个**发布器（44.1k / 48k 档）
    /// 都要能读到它。用 `Arc` 共享同一份缓冲，既不用复制，也不用把其中一档留空 ——
    /// 后者会让"宿主换了工程率"变成一段静音。见 `publish_shared`。
    snapshot: Arc<PlaybackSnapshot>,
}

pub struct SnapshotPublisher {
    retained: Mutex<(Vec<Box<RetainedSnapshot>>, usize)>,
    current: AtomicPtr<RetainedSnapshot>,
    /// 正在"载入当前指针并登记到该快照"的读者数。
    ///
    /// 【为什么需要它】`enter` 是"载入指针 → 递增该快照的读者数"两步，中间有一个极短
    /// 窗口。回收若只看逐快照计数，就可能在这个窗口里判定"无人读"而释放一个刚被载入
    /// 指针的快照。`registering` 把窗口封住：`reclaim` 只在它为 0 时才判定可释放。
    /// 它只覆盖**几条指令**（不是整个读取区），所以等待它归零是真正短暂的。
    registering: AtomicUsize,
    limit: usize,
    pub misses: AtomicU64,
    /// 有多少个音频块的**请求区间越过了**当前快照的末尾（快照在、但这一段不在里面）。
    ///
    /// 【为什么它与 `misses` 必须分开】`misses` 只在"完全没有快照"时前进；而"快照
    /// 有、播放头已经走出它的覆盖范围"是另一回事：那一块逐样本返回 `0.0`，听起来
    /// 就是一次静音断点，却在旧读数里**完全不存在**。两者混在一起，现场只能猜
    /// "是没算完还是走过头了"。
    pub past_end: AtomicU64,
    /// 快照内容代次：每次 `publish` / `clear` 前进。
    ///
    /// 【它回答的是"发布过几次"，不是"内容变了没有"】需要后者时用 `content`。
    generation: AtomicU64,
    /// 音频线程最后一次请求的工程样本位置（`i64::MIN` = 还没请求过）。
    ///
    /// 【为什么记在发布器上】窗口渲染要回答"播放头现在在哪"，而唯一知道答案的是
    /// `copy_block_at`。音频线程只做一次 relaxed store（无锁、无分配），真正的
    /// 判断留给会话 actor。
    last_sample: AtomicI64,
    /// 当前快照的内容指纹（见 `PlaybackSnapshot::content_fingerprint`）。
    ///
    /// 【为什么它与 `generation` 并存】`generation` 仍要表达"发布过"（版本闸、
    /// `is_ready` 的收敛判断都依赖它单调前进）；而"要不要为这次换版做一次接缝
    /// 淡化"必须问内容。把两者合成一个数会让"重新合成同一份内容"看起来像换源。
    content: AtomicU64,
}
impl Default for SnapshotPublisher {
    /// 【为什么从全局预算派生而不是写死 512 MiB】每个 owner 有 **2 个** publisher（两个
    /// 输出率），folder 轨多实例下"每个 512 MiB"会让人误以为天花板是 N × 1 GiB。事实上
    /// 唯一权威是 [`hifishifter_capture::budget::global_budget`]：`publish` 每次都要向它 `reserve`，
    /// 进程级总和恒被它夹住。这里的 per-publisher 限额只是本地理智上限，取全局上限即
    /// "一个 publisher 不可能比全局预算还大"，不再制造第二套可叠加的额度。
    fn default() -> Self {
        Self::new(hifishifter_capture::budget::global_budget().limit())
    }
}

impl SnapshotPublisher {
    /// IPC/诊断线程有界读当前实际发布的PCM；不复制音频、不调用宿主、不在实时回调执行。
    ///
    /// 【为什么是 `#[cfg(test)]`】原有的生产消费者（host-link 诊断 IPC）已随
    /// "workspace 导出收口到 Capture 会话"一并移除，本方法目前只剩集成测试在
    /// 断言失败消息里用它报告发布器状态。按 `-D warnings` 的门禁，非测试构建
    /// 携带这段无人调用的代码会直接判死（dead_code）；把它整体钉在测试构建里，
    /// 既保留失败诊断的现场还原，又不让发布产物携带死代码。日后若再出现诊断
    /// IPC，恢复为 `pub(crate)` 即可。
    #[cfg(test)]
    pub(crate) fn diagnose(&self, ranges: &[(String, f64, f64)]) -> serde_json::Value {
        let read = self.enter();
        // SAFETY: 与 copy_block 相同读区契约；本读区登记的快照在返回前不会被释放。
        let Some(snapshot) = read.snapshot() else {
            return serde_json::json!({"ready":false,"misses":self.misses.load(Ordering::Relaxed)});
        };
        let clips=ranges.iter().take(8).map(|(id,start,duration)| {
            let lo=((*start*snapshot.sample_rate as f64).round() as i64).checked_sub(snapshot.origin_sample);
            let frames=(*duration*snapshot.sample_rate as f64).round().max(0.).min(snapshot.sample_rate as f64*2.) as usize;
            let mut energy=0.;let mut peak=0_f32;let mut nonzero=0;let mut covered=0;
            for frame in 0..frames {
                let Some(index)=lo.and_then(|lo|lo.checked_add(frame as i64)).and_then(|n|usize::try_from(n).ok()) else {continue;};
                let Some(left)=snapshot.left.get(index) else {continue;};
                let right=snapshot.right.get(index).unwrap_or(left);covered+=1;
                peak=peak.max(left.abs()).max(right.abs());energy+=(*left as f64).powi(2)+(*right as f64).powi(2);
                if *left!=0.||*right!=0. {nonzero+=1;}
            }
            serde_json::json!({"clip_id":id,"covered_frames":covered,"inspected_frames":frames,"nonzero_frames":nonzero,
                "peak":peak,"rms":(energy/(covered.max(1)*2) as f64).sqrt()})
        }).collect::<Vec<_>>();
        serde_json::json!({"ready":true,"sample_rate":snapshot.sample_rate,"origin_sample":snapshot.origin_sample,
            "frames":snapshot.left.len(),"misses":self.misses.load(Ordering::Relaxed),"clips":clips})
    }
    /// 只读原子指针，不解引用/持锁，用于离线setup在版本事务内核对两输出率。
    pub fn is_ready(&self) -> bool {
        !self.current.load(Ordering::SeqCst).is_null()
    }
    /// 发布前在非实时线程预检，两个采样率必须都可容纳才替换编辑状态。
    pub fn has_capacity(&self, snapshot: &PlaybackSnapshot) -> bool {
        let mut retained = self.retained.lock_or_recover();
        self.reclaim(&mut retained);
        snapshot
            .storage_bytes()
            .and_then(|bytes| retained.1.checked_add(bytes))
            .is_some_and(|n| n <= self.limit)
    }
    /// 预算包含所有退役快照，避免原子替换时在音频线程析构大缓冲。
    pub fn new(limit: usize) -> Self {
        Self {
            retained: Mutex::new((Vec::new(), 0)),
            current: AtomicPtr::new(std::ptr::null_mut()),
            registering: AtomicUsize::new(0),
            limit,
            misses: AtomicU64::new(0),
            past_end: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            content: AtomicU64::new(0),
            last_sample: AtomicI64::new(i64::MIN),
        }
    }

    /// 音频线程最后一次请求的工程样本位置（帧）。`i64::MIN` = 还没请求过。
    ///
    /// 【为什么原始帧也要取出来】`[click]` 账本要给每块标出"这一下在第几秒"，而
    /// 它同时需要帧号去判"这块与上一块接不接得上"。秒只给人看，帧才是判据。
    pub(crate) fn last_sample_position(&self) -> i64 {
        self.last_sample.load(Ordering::Relaxed)
    }
    /// 音频线程最后一次请求的工程样本位置（秒）。`None` = 还没请求过。
    pub(crate) fn last_sample_seconds(&self, rate: f64) -> Option<f64> {
        let sample = self.last_sample.load(Ordering::Relaxed);
        if sample == i64::MIN || !(rate.is_finite() && rate > 0.0) {
            return None;
        }
        Some(sample as f64 / rate)
    }
    /// 当前快照代次（测试断言用；接缝淡化问的是下面的 `content`）。
    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    /// 当前快照的**内容**指纹；音频线程无锁读取。
    ///
    /// 【用途】接缝淡化问的是"这一块要写的内容与上一块是不是同一段音频"。
    /// 用 `generation` 回答这个问题会把"重新合成了一次"误判成换源。
    pub(crate) fn content(&self) -> u64 {
        self.content.load(Ordering::Acquire)
    }
    /// 非实时发布。
    pub fn publish(&self, mut snapshot: PlaybackSnapshot) -> Result<(), SnapshotError> {
        if (!snapshot.right.is_empty() && snapshot.left.len() != snapshot.right.len())
            || snapshot.sample_rate == 0
        {
            return Err(SnapshotError::InvalidGeometry);
        }
        snapshot.compact_mono()?;
        // 【在移动进 RetainedSnapshot 之前取指纹】之后 `snapshot` 就不再被本栈帧独占。
        let content = snapshot.content_fingerprint();
        let bytes = snapshot
            .storage_bytes()
            .ok_or(SnapshotError::BudgetExceeded)?;
        let mut retained = self.retained.lock_or_recover();
        self.reclaim(&mut retained);
        let total = retained
            .1
            .checked_add(bytes)
            .filter(|total| *total <= self.limit)
            .ok_or(SnapshotError::BudgetExceeded)?;
        if snapshot._reservation.is_none() {
            snapshot._reservation = Some(
                hifishifter_capture::budget::global_budget()
                    .reserve(bytes)
                    .ok_or(SnapshotError::BudgetExceeded)?,
            );
        }
        let mut entry = Box::new(RetainedSnapshot {
            readers: AtomicUsize::new(0),
            snapshot: Arc::new(snapshot),
        });
        let pointer = &mut *entry as *mut RetainedSnapshot;
        retained.0.push(entry);
        retained.1 = total;
        self.current.store(pointer, Ordering::SeqCst);
        self.content.store(content, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.reclaim(&mut retained);
        Ok(())
    }
    /// 发布一份**已经被别处持有**的快照（两个发布器共享同一份 PCM）。
    ///
    /// 【为什么需要独立入口】`publish` 要 `compact_mono`（会原地改缓冲），而共享
    /// 的 `Arc` 只能有一份所有权。调用方（渲染入口）在包装成 `Arc` **之前**已经
    /// `compact_prepared` 过，因此这里只做几何校验与记账。
    pub fn publish_shared(&self, snapshot: Arc<PlaybackSnapshot>) -> Result<(), SnapshotError> {
        if (!snapshot.right.is_empty() && snapshot.left.len() != snapshot.right.len())
            || snapshot.sample_rate == 0
        {
            return Err(SnapshotError::InvalidGeometry);
        }
        let content = snapshot.content_fingerprint();
        let bytes = snapshot
            .storage_bytes()
            .ok_or(SnapshotError::BudgetExceeded)?;
        let mut retained = self.retained.lock_or_recover();
        self.reclaim(&mut retained);
        let total = retained
            .1
            .checked_add(bytes)
            .filter(|total| *total <= self.limit)
            .ok_or(SnapshotError::BudgetExceeded)?;
        let mut entry = Box::new(RetainedSnapshot {
            readers: AtomicUsize::new(0),
            snapshot,
        });
        let pointer = &mut *entry as *mut RetainedSnapshot;
        retained.0.push(entry);
        retained.1 = total;
        self.current.store(pointer, Ordering::SeqCst);
        self.content.store(content, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.reclaim(&mut retained);
        Ok(())
    }
    /// 撤销只切换原子指针，不在音频线程释放存储。
    ///
    /// 【什么时候才该调用】只有"这个实例从此不再渲染"（文档关闭、编辑器停止）。
    /// 宿主编辑造成的失效用 [`Self::invalidate_generation`]，否则清空 `current`
    /// 会让 bound 实例的每一个音频块都写出纯零 —— 用户听到的就是间歇性完全无声。
    pub fn clear(&self) {
        self.current.store(std::ptr::null_mut(), Ordering::SeqCst);
        // 撤掉快照之后"内容"不再存在：归零让下一个真实内容必然被当作一次换源，
        // 而不是与某个已经消失的旧指纹相等。
        self.content.store(0, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// 只推进代次，**不**动 `current`。
    ///
    /// 【为什么需要它】revision 门（`processed_ready` / `raw_tape_ready`、以及 ARA 侧
    /// `PreparedVersion`）通过比较代次判断"这份快照是不是当前内容"。宿主编辑时需要
    /// 让这个比较失效以触发重排，但**不能**同时把可听的快照撤掉：撤掉之后
    /// `copy_block_at` 逐样本写零，而 bound 实例固定 `layered == false`，没有兜底。
    pub(crate) fn invalidate_generation(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
    /// 必须持发布锁且仅在非实时线程调用。
    ///
    /// 【回收判据】退役快照只在**读过它的**读者全部退出（逐快照计数归零）后释放，
    /// 而不再等整个音频线程静默 —— 播放时音频线程几乎总在读**当前**快照，用全局计数
    /// 会让退役缓冲永不回收、预算被撑满，表现为"播放中改不动任何东西"。等 `registering`
    /// 归零只是封住 `enter` 的极短窗口（几条指令），不是等一整个读取区。
    ///
    /// 【为什么仍是有界等待】`registering` 只在 `enter` 的两条指令之间非零，正常情况
    /// 一两次自旋即可；万一读者被抢占在窗口内，超限就直接返回、把回收留给下一次调用
    /// （不阻塞、不分配，也不释放任何仍有读者的快照）。
    fn reclaim(&self, retained: &mut (Vec<Box<RetainedSnapshot>>, usize)) {
        let current = self.current.load(Ordering::SeqCst);
        let mut spins = 0u32;
        while self.registering.load(Ordering::SeqCst) != 0 {
            if spins >= RECLAIM_SPIN_LIMIT {
                return;
            }
            spins += 1;
            std::hint::spin_loop();
            if spins.is_multiple_of(64) {
                std::thread::yield_now();
            }
        }
        retained.0.retain(|entry| {
            std::ptr::eq(&**entry, current) || entry.readers.load(Ordering::SeqCst) != 0
        });
        // 【为什么未知时**保留旧总量**而不是写 `usize::MAX`】`storage_bytes()` 只在字节数
        // 溢出 `usize` 时返回 `None`（实际不可能发生）。这里不能 `unwrap` —— 这条路径在
        // 每次 `publish`/`has_capacity` 上，一次 panic 会毒化发布器的锁、把整个音频链路
        // 卡死。但也不能写 `usize::MAX`：`publish` 用 `retained.1 + bytes <= limit` 判容量，
        // 一旦写成 MAX 就**永久**拒绝任何后续发布，而且没有任何复位路径 —— 一次理论上的
        // 溢出会变成"播放中再也改不动任何东西"。保留上一次的有效总量，语义是"这次算不出
        // 变化"，容量判据退回上一次的读数。
        let total = retained.0.iter().try_fold(0usize, |total, entry| {
            entry
                .snapshot
                .storage_bytes()
                .and_then(|bytes| total.checked_add(bytes))
        });
        if let Some(total) = total {
            retained.1 = total;
        } else {
            log::warn!(
                "[ara] snapshot byte accounting is unknown (size overflow); keeping the previous                  total so publishing is not wedged permanently"
            );
        }
    }
    /// 分配下一批音频前回收已退役缓冲，避免全局预算已满时无法进入publish回收。
    pub fn collect_retired(&self) {
        let mut retained = self.retained.lock_or_recover();
        self.reclaim(&mut retained);
    }
    /// 实时guard只增减计数，不分配、不释放、不等待mutex。
    ///
    /// 【顺序】先取当前指针、再递增该快照的读者数，两步之间用 `registering` 标记；
    /// `reclaim` 只在这个标记为 0 时才判定可释放，因此不存在"载入指针后、登记前被回收"。
    fn enter(&self) -> ReadSection {
        self.registering.fetch_add(1, Ordering::SeqCst);
        let pointer = self.current.load(Ordering::SeqCst);
        if !pointer.is_null() {
            // SAFETY: 指针来自 `retained` 中存活的 Box；`registering` 非零期间不会被回收。
            unsafe { (*pointer).readers.fetch_add(1, Ordering::SeqCst) };
        }
        self.registering.fetch_sub(1, Ordering::SeqCst);
        ReadSection { snapshot: pointer }
    }
    /// 按项目绝对 sample 时间读取，seek/loop 不使用累计 playhead。
    ///
    /// 【支持的输出形状】1 或 2 声道。内部快照恒为立体声：立体声输出逐轨取，单声道
    /// 输出取左右**平均**（丢掉右声道是有损的，平均才是正确的下混）。此前只认 2 声道
    /// ⇒ 单声道轨道上 `process` 失败 ⇒ 宿主**静默旁路**插件 —— 而人声轨单声道极常见。
    ///
    /// 【为什么按比例重采样】内部快照只有 44.1/48k 两种率。宿主用别的率（96k/192k
    /// 工程）时，此前 `sample_rate` 不等即判"没有快照"⇒ 整条插件**静默输出静音**。
    /// 这里用线性插值把快照重采样到宿主率：这是**降级路径**（线性插值在高采样率下
    /// 有可闻的高频镜像），但"能听见、略有染色"远好于"什么都听不见"。真正的多率
    /// 渲染管线是独立一期工作（见 `vst3.rs` 的 `setupProcessing` 注释）。
    ///
    /// # Safety
    /// output 为已校验 f32 SDK 缓冲（1 或 2 声道），非空 plane 至少含 frames 个样本。
    pub unsafe fn copy_block(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        frames: usize,
    ) -> bool {
        // SAFETY: 与 `copy_block_at` 相同；输出偏移为 0。
        unsafe { self.copy_block_at(sample, rate, output, 0, frames) }
    }

    /// 把快照的一段写到输出缓冲的 `out_offset` 处。
    ///
    /// 【为什么需要偏移】宿主可以不按循环边界切块；一个块的后半段要写到输出缓冲的
    /// 对应偏移上，而不是从 0 开始覆盖前半段。
    ///
    /// # Safety
    /// 非空输出 plane 至少含 `out_offset + frames` 个可写样本。
    pub unsafe fn copy_block_at(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        out_offset: usize,
        frames: usize,
    ) -> bool {
        // 【为什么接受任意声道数】宿主可能给 5.1 / 7.1 总线（见 `audio_abi::validate_bus`）。
        // 我们只处理**前两个**声道，其余保持调用方（`clear_outputs`）已经写好的静音，
        // 并把它们记进静音掩码 —— 拒绝整条总线会让宿主把插件踢出插槽。
        if output.num_channels == 0 {
            return false;
        }
        // 【窗口渲染的锚点】只做一次 relaxed store：无锁、无分配、不碰任何快照。
        self.last_sample.store(sample, Ordering::Relaxed);
        let read_guard = self.enter();
        // SAFETY: 本读区登记的快照在 `read_guard` 存活期间不会被回收（逐快照读者计数非零）。
        let snapshot = read_guard.snapshot();
        if snapshot.is_none() {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        // 实际写入的声道数：单声道（平均 L/R）或立体声；更宽的总线只写前两个。
        let declared = output.num_channels;
        let channels = declared.min(2);
        // 静音掩码：先假定**所有**声明声道都静音（未写入的第 3..N 个由 `clear_outputs`
        // 清零，确实静音），再按实际写入的非零值逐位清除。
        // 【为什么不能写成 `1 << declared.min(64)`】`declared >= 64` 时那是 `1u64 << 64`，
        // 在 debug 下直接 panic（移位溢出）、release 下是未定义结果。宿主给超过 64 声道的
        // 总线极罕见，但这条路径在**音频线程**上 —— 一次 panic 会带走整个 DAW 会话。
        // 全静音掩码用 `u64::MAX` 表达，语义上也正好是"所有声道都静音"。
        let mut silence: u64 = if declared >= 64 {
            u64::MAX
        } else {
            (1_u64 << declared) - 1
        };
        // 源率/目标率之比：把宿主帧号换算成快照帧号。
        let ratio = snapshot
            .map(|snapshot| snapshot.sample_rate as f64 / rate.max(1) as f64)
            .unwrap_or(1.0);
        let resampling = (ratio - 1.0).abs() > 1e-9;
        // 【T21：宿主帧与快照帧必须在同一个域里比较】
        //
        // `sample` 是**宿主**帧（工程秒 × 宿主率），而 `origin_sample` 是**快照**帧
        // （工程秒 × 快照率，见 `render/input.rs`）。旧写法直接相减，偏差是
        // `origin × (1 - ratio)` 帧：44.1/48 kHz 下 ratio 为 1 看不出来，96 kHz 工程
        // （REAPER 很常见）里整条 take 会**整体偏移**。先统一到快照域再比较，
        // 与 `copy_block_layered_at` 同口径 —— 两个函数对同一个字段的解释必须一致。
        let read = |channel: usize, offset: usize| -> f32 {
            snapshot
                .and_then(|snapshot| {
                    let global = sample.checked_add(offset as i64)?;
                    let position = global as f64 * ratio - snapshot.origin_sample as f64;
                    let at = |position: f64| -> Option<f32> {
                        if position < 0.0 {
                            return None;
                        }
                        let index = usize::try_from(position as u64).ok()?;
                        if channel == 0 || snapshot.right.is_empty() {
                            snapshot.left.get(index).copied()
                        } else {
                            snapshot.right.get(index).copied()
                        }
                    };
                    if !resampling {
                        return at(position);
                    }
                    let base = position.floor();
                    let frac = (position - base) as f32;
                    let a = at(base)?;
                    // 末尾一帧没有后继：保持最后一个采样（不外推、不补零）。
                    let b = at(base + 1.0).unwrap_or(a);
                    Some(a + (b - a) * frac)
                })
                .unwrap_or(0.0)
        };
        for channel in 0..channels {
            // 允许 inactive（空指针）声道：跳过即可，其余声道照常写。
            let plane = output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            for offset in 0..frames {
                let value = if channels == 1 {
                    // 立体声快照 → 单声道总线：平均，而不是丢掉右声道。
                    (read(0, offset) + read(1, offset)) * 0.5
                } else {
                    read(channel, offset)
                };
                // SAFETY: 宿主提供至少 out_offset + frames 个可写样本。
                unsafe { plane.add(out_offset + offset).write(value) };
                if value != 0.0 {
                    silence &= !(1 << channel);
                }
            }
        }
        output.set_silence_flags(silence);
        // 【越界读的一处记账】见 `past_end` 的说明：快照在、但本块的末尾越过了它。
        if let Some(snapshot) = snapshot {
            let last = (sample.saturating_add(frames as i64)) as f64 * ratio
                - snapshot.origin_sample as f64;
            if last > snapshot.left.len() as f64 {
                self.past_end.fetch_add(1, Ordering::Relaxed);
            }
        }
        snapshot.is_some()
    }

    /// 与 [`Self::copy_block`] 相同，但快照覆盖范围**之外**的帧取输入总线。
    ///
    /// 【为什么必须区分"范围内静音"与"范围外"】`copy_block` 把范围外也写成 0，调用方
    /// 无法在事后补救 —— 写完之后两种零一模一样。Capture 要的是"录过的那一段被替换成
    /// 处理结果、其余保持宿主原声"，这个区别只能在写之前知道。
    ///
    /// 【为什么按帧判断而不是整段替换】快照与宿主的块并不对齐：一段录制可以在任何一帧
    /// 开始和结束，宿主块的首帧也一样。
    ///
    /// 【没有快照时怎么办】整块取输入 —— 于是"刚录完、合成还没好"这一段是宿主原声，
    /// 而不是静音。这是本函数存在的另一个理由：它让"没有输出"不可能发生。
    ///
    /// # Safety
    /// 与 [`Self::copy_block`] 相同；`planes` 中每个非空切片至少含 `frames` 帧。
    #[allow(dead_code)]
    pub unsafe fn copy_block_layered(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        frames: usize,
        planes: &[Option<&[f32]>; 2],
    ) -> bool {
        // SAFETY: 与 `copy_block_layered_at_probed` 相同；输入/输出偏移均为 0。
        unsafe {
            self.copy_block_layered_at_probed(
                sample,
                rate,
                output,
                0,
                frames,
                planes,
                0,
                &mut LayeredProbe::default(),
            )
        }
    }

    /// [`Self::copy_block_layered`] 的带偏移版本（不关心覆盖读数）。
    ///
    /// `out_offset` = 写到输出缓冲的哪里；`input_offset` = 从输入平面读的起点。
    /// 循环切分的第 2 段两者都等于第一段的帧数。
    ///
    /// # Safety
    /// 与 [`Self::copy_block_layered_at_probed`] 相同。
    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn copy_block_layered_at(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        out_offset: usize,
        frames: usize,
        planes: &[Option<&[f32]>; 2],
        input_offset: usize,
    ) -> bool {
        // SAFETY: 由调用方保证（与 `copy_block_layered_at_probed` 相同）。
        unsafe {
            self.copy_block_layered_at_probed(
                sample,
                rate,
                output,
                out_offset,
                frames,
                planes,
                input_offset,
                &mut LayeredProbe::default(),
            )
        }
    }

    /// [`Self::copy_block_layered`] 的带偏移版本，并把覆盖读数写进 `probe`。
    ///
    /// `out_offset` = 写到输出缓冲的哪里；`input_offset` = 从输入平面读的起点。
    /// 循环切分的第 2 段两者都等于第一段的帧数。
    ///
    /// # Safety
    /// 与 [`Self::copy_block_layered`] 相同，且非空输入平面至少含
    /// `input_offset + frames` 帧、非空输出平面至少含 `out_offset + frames` 个样本。
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn copy_block_layered_at_probed(
        &self,
        sample: i64,
        rate: u32,
        output: &mut crate::audio_block::OutputBus<'_>,
        out_offset: usize,
        frames: usize,
        planes: &[Option<&[f32]>; 2],
        input_offset: usize,
        probe: &mut LayeredProbe,
    ) -> bool {
        if output.num_channels == 0 {
            return false;
        }
        // 【窗口渲染的锚点】与 `copy_block_at` 同一份记账：分层拷贝也是"音频线程读了
        // 某个工程位置"，漏记会让账本的位置读数在这条通路上停在上一块。
        self.last_sample.store(sample, Ordering::Relaxed);
        let read_guard = self.enter();
        // SAFETY: 本读区登记的快照在 `read_guard` 存活期间不会被回收（逐快照读者计数非零）。
        let snapshot = read_guard.snapshot();
        if snapshot.is_none() {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        let declared = output.num_channels;
        let channels = declared.min(2);
        let mut silence: u64 = if declared >= 64 {
            u64::MAX
        } else {
            (1_u64 << declared) - 1
        };
        let ratio = snapshot
            .map(|snapshot| snapshot.sample_rate as f64 / rate.max(1) as f64)
            .unwrap_or(1.0);
        let resampling = (ratio - 1.0).abs() > 1e-9;
        // 输入是单声道时两个输出声道取同一个平面（与 `pass_through` 的展开一致）。
        let input_channels = planes.iter().filter(|plane| plane.is_some()).count();
        let input_at = |channel: usize, offset: usize| -> Option<f32> {
            let index = if input_channels <= 1 { 0 } else { channel };
            planes
                .get(index)
                .copied()
                .flatten()
                .and_then(|plane| plane.get(input_offset + offset))
                .copied()
        };
        // 【为什么把"快照读取"与"宿主输入"分开】覆盖边界需要把两者**同时**取到
        // 才能做交叉淡化。旧实现的 `read` 在快照外直接返回输入，调用方无法再区分
        // "这里没有快照"与"快照值恰好等于输入"。
        // 【T21：宿主帧与快照帧**必须在同一个域里比较**】
        //
        // `sample` 是**宿主**帧（工程秒 × 宿主率），而 `origin_sample` 是**快照**帧
        // （工程秒 × 快照率，见 `render/input.rs`）。旧写法 `(sample - origin) * ratio`
        // 把两个域直接相减，偏差是 `origin * (1 - ratio)` 帧 —— 44.1/48 kHz 下 ratio 为 1
        // 看不出来，96 kHz 工程（REAPER 很常见）里整条 take 会**整体偏移**，
        // 而且覆盖边带落在错误的帧上（于是边界处是一次硬切）。
        //
        // 正确做法：先把宿主帧换算成快照帧，再与快照自己的坐标相减；覆盖范围
        // 与边带因此全部落在快照域里（`[0, left.len())`）。
        let snapshot_position = |offset: usize| -> Option<f64> {
            let global = sample.checked_add(offset as i64)?;
            let origin = snapshot?.origin_sample;
            Some(global as f64 * ratio - origin as f64)
        };
        let snapshot_at = |channel: usize, offset: usize| -> Option<f32> {
            let snapshot = snapshot?;
            let position = snapshot_position(offset)?;
            let at = |position: f64| -> Option<f32> {
                if position < 0.0 {
                    return None;
                }
                let index = usize::try_from(position as u64).ok()?;
                if channel == 0 || snapshot.right.is_empty() {
                    snapshot.left.get(index).copied()
                } else {
                    snapshot.right.get(index).copied()
                }
            };
            // 快照的覆盖范围是 `[0, left.len())` 帧（已经换到快照域）。
            let inside = |position: f64| position >= 0.0 && position < snapshot.left.len() as f64;
            if !resampling {
                return inside(position).then(|| at(position).unwrap_or(0.0));
            }
            if !inside(position) {
                return None;
            }
            let base = position.floor();
            let frac = (position - base) as f32;
            let a = at(base).unwrap_or(0.0);
            // 末尾一帧没有后继：保持最后一个采样（不外推、不补零）。
            let b = at(base + 1.0).unwrap_or(a);
            Some(a + (b - a) * frac)
        };
        // 【T-S1-2：覆盖边界一律在**快照帧域**里算，且锚在真实的第一个/最后一个覆盖帧】
        //
        // 快照外沿是"宿主原声 ↔ 处理结果"的切换点；它可能落在任意块中间，必须在边界
        // 带内交叉淡化，否则就是一次波形阶跃。
        //
        // 【为什么不再用宿主帧】`origin_sample` 是快照帧，而 `global` 是宿主帧。此前
        // 把两者直接相减/相加，非原生率下边带整体错位 `origin*(1-ratio)` 帧 —— 覆盖
        // 边沿因此是一次硬切。现在整块逻辑统一在快照帧域：`snapshot_frame(offset)`
        // 把宿主帧换算成快照帧，覆盖表、空洞、边带全部用它。
        //
        // 【为什么锚点必须是"第一个覆盖帧"而不是"快照起点"】起播窗口的桥接会在素材
        // 开头留下一段**我们没录到**的洞。那时快照起点离第一个覆盖帧已有 0.4~0.7 s，
        // 按快照起点算的上升斜坡**早就走完**了 —— 用户听到的仍是内容起点那一下硬起。
        // 锚在第一个覆盖帧上，斜坡才真正落在"原声 → 处理结果"的切换处。
        let snapshot_frame = |offset: usize| -> i64 {
            let global = sample.saturating_add(offset as i64);
            (global as f64 * ratio).round() as i64
        };
        let (coverage_start, coverage_end) = snapshot.map_or((i64::MAX, i64::MIN), |snapshot| {
            let origin = snapshot.origin_sample;
            let mut start = origin;
            let mut end = origin.saturating_add(snapshot.left.len() as i64);
            // 有覆盖表时进一步收到真实的第一个/最后一个覆盖帧（表已升序不重叠）。
            if let (Some(first), Some(last)) = (snapshot.covered.first(), snapshot.covered.last()) {
                start = start.max(first.start);
                end = end.min(last.end);
            }
            (start, end)
        });
        // 【T16：两条边用**不同的宽度**与**等功率**权重】
        //
        // 起点边是"宿主原声 → 处理结果"的切换点，两侧是**互不相干**的信号（干声 vs
        // 神经声码器输出）。线性混合在中间点的能量只有 −3.9 dB —— 那不是一个淡化，
        // 那是一次可听见的能量凹陷（用户描述为"咔"）。等功率（cos/sin）才是两个
        // 不相关信号正确的叠加方式。
        //
        // 宽度也不同：起点边允许 20 ms（一条 take 只有一次），而结束边与内部边保持
        // 64 帧 —— 把内部边也放宽等于用更大的模糊掩盖位置错误，是本文明确不做的事。
        let span = coverage_end.saturating_sub(coverage_start).max(0);
        let short = span <= SHORT_SNAPSHOT_FRAMES;
        // 【为什么起点边还要按快照长度夹一次】极短快照（测试夹具、被裁到几十帧的
        // 片段）若用固定的 20 ms 淡化，整段都会落在过渡带里 —— 那等于把内容整体
        // 衰减。夹到半长保证"过渡带 + 稳定段"始终成立。
        let start_edge = COVERAGE_START_FADE_FRAMES.min(span / 2).max(1);
        // 【结束边为什么夹到 1/4 而不是 1/2】起点边与结束边都要留出"稳定段"，否则
        // 两条斜坡会连成一条三角包络（整段内容被衰减）。各取 1/4 保证中间至少有一半
        // 是满电平。
        let end_edge = COVERAGE_EDGE_FADE_FRAMES.min(span / 4).max(1);
        // 【T1：真实覆盖边】没有 coverage 时只有首尾两条边（旧语义）；有 coverage 时
        // 每个"未覆盖 → 覆盖"的翻转点都是边。空洞的两侧都是宿主原声，本身不混合；
        // 要淡化的只有"原声 → 处理结果"这一种翻转。
        // 【为什么是定长栈缓冲而不是 `Vec`】这里是**音频线程**：每块一次 `Vec` 分配就是
        // 一次不可预测的延迟尖峰（而素材有洞时必然发生）。洞的个数有硬上界：
        // `covered` 来自记录器的 `COVERAGE_SLOTS = 8` 个区间，最多 7 个洞。
        const MAX_HOLES: usize = 8;
        let mut holes: [std::ops::Range<i64>; MAX_HOLES] = std::array::from_fn(|_| 0..0);
        let mut hole_count = 0_usize;
        if let Some(snapshot) = snapshot {
            for pair in snapshot.covered.windows(2) {
                let (left, right) = (&pair[0], &pair[1]);
                if left.end < right.start && hole_count < MAX_HOLES {
                    holes[hole_count] = left.end..right.start;
                    hole_count += 1;
                }
            }
        }
        let edge_gain = |position: i64| -> (f32, f32) {
            let start = start_edge;
            let end = end_edge;
            if coverage_start == i64::MAX {
                return (1.0, 0.0);
            }
            if short {
                // 快照短于两条淡化带：没有"中间稳定段"可保留，整段淡化等于把
                // 内容整体衰减。短快照（测试夹具/极短片段）按原样硬切。
                //
                // 【为什么不在这里补一条淡化】试过：`span/4` 的等功率带会让 2~4 帧的
                // 快照整段落在过渡带里，`layered_copy_substitutes_only_the_snapshot_span`
                // 等用例立刻回归 —— 而那条契约（"录到的那一段被替换、其余保持原声"）
                // 比这个边角更值钱。短快照的实际影响面是**短于 128 帧（48 kHz 下 2.7 ms）**
                // 的 take，人耳不可闻；硬切仍是这里正确的取舍。
                return if position >= coverage_start && position < coverage_end {
                    (0.0, 1.0)
                } else {
                    (1.0, 0.0)
                };
            }
            // 【为什么淡化带**向内**而不是横跨边界】覆盖之外根本没有快照采样
            // （`snapshot_at` 返回 `None`），所以边界之外只能是宿主原声。要让
            // "快照 → 原声"不产生阶跃，淡化必须发生在**覆盖范围之内**：
            // 在 `coverage_start` 处从 0 起、到 `coverage_start + start` 满；
            // 在 `coverage_end` 处降到 0、从 `coverage_end - END` 开始降。
            // 边界之外一律 (1, 0)（纯原声）—— 这正是"不宣称我们没录到的覆盖"。
            if position < coverage_start || position >= coverage_end {
                return (1.0, 0.0);
            }
            if position < coverage_start + start {
                let t = ((position - coverage_start) as f32 / start as f32).clamp(0.0, 1.0);
                // 等功率：out² + in² = 1。
                return crate::render::crossfade::equal_power(t);
            }
            if position >= coverage_end - end {
                let t = ((coverage_end - position) as f32 / end as f32).clamp(0.0, 1.0);
                return crate::render::crossfade::equal_power(t);
            }
            // 【B4：空洞的**两侧**都要淡化】
            //
            // 洞的出口（`hole.end`）此前有斜坡，入口（`hole.start`）没有 ——
            // 于是"处理结果 → 宿主原声"在洞的开头是一次硬切。洞出现在素材中间时
            // 两侧都是满电平音乐，那一下就是用户听到的"播放中途随机咔"。
            //
            // 【为什么入口的斜坡在洞**之前**】覆盖之外没有快照采样，边界之外只能是
            // 宿主原声；所以淡化必须发生在覆盖范围**之内** —— 在 `hole.start - end`
            // 处还是纯处理结果，到 `hole.start` 降到纯原声。
            for hole in &holes[..hole_count] {
                let width = hole.end - hole.start;
                // 【T-A1-3：洞宽决定用几条斜坡】
                //
                // 宽洞（>= 2 个淡化带）两侧各一条斜坡，中间留出稳定段 —— 那是"停止、
                // 再开始"的正确形状。
                //
                // 窄洞（2 帧 ~ 2 个淡化带）**不能**用两条独立斜坡：出口那条还没升到
                // 满，入口那条已经开始降，两条在洞里叠成一个深谷 —— 一个 1~5 ms 的
                // 记录空洞会因此变得比硬切还响（用户听到的"随机咔"）。这种洞改用
                // 一条跨过整个洞的 U 形等功率曲线：处理 → 原声 → 处理，全程连续。
                //
                // 1 帧及以下的洞不做任何淡化：两个采样之间的阶跃人耳不可闻，而两次
                // 乘法反而会在块边界上制造一个 dibit。
                if width <= 1 {
                    continue;
                }
                if width >= end.saturating_mul(2) {
                    if position >= hole.end && position < hole.end + end {
                        let t = ((position - hole.end) as f32 / end as f32).clamp(0.0, 1.0);
                        return crate::render::crossfade::equal_power(t);
                    }
                    if position >= hole.start - end && position < hole.start {
                        // 与出口同一条等功率曲线，方向相反：`t = 0` 处满内容、`t = 1` 处满原声。
                        let t = ((hole.start - position) as f32 / end as f32).clamp(0.0, 1.0);
                        return crate::render::crossfade::equal_power(t);
                    }
                } else {
                    let half = (end / 2).max(1);
                    let from = hole.start - half;
                    let to = hole.end + half;
                    if position >= from && position < to {
                        let span = (to - from).max(1) as f32;
                        let t = ((position - from) as f32 / span).clamp(0.0, 1.0);
                        // `w` 是快照权重：两端 1、洞心 0，用正弦保持导数连续。
                        let w = 1.0 - (t * std::f32::consts::PI).sin();
                        return (1.0 - w, w);
                    }
                }
            }
            (0.0, 1.0)
        };
        // 【T1：这一帧真的属于我们吗】区间未覆盖 ⇒ 直接返回宿主原声。
        //
        // 未覆盖的三种来源都不会有可听内容：起播窗口桥接、Gap 空洞、循环回卷裁缝。
        // 快照里那些位置是零（防御性清零），按旧契约会被当成"录到的静音"输出 ——
        // 于是用户听到"音乐消失 -> 静音 -> 硬起"这一下"咔"。
        //
        // **空 covered = 整份覆盖**（旧语义）：ARA 通路零改动，旧 sidecar 与测试夹具
        // 也照旧。
        let is_covered = |frame: i64| -> bool {
            let Some(snapshot) = snapshot else {
                return false;
            };
            if snapshot.covered.is_empty() {
                return true;
            }
            // 区间升序不重叠 ⇒ 二分。
            let index = snapshot.covered.partition_point(|range| range.end <= frame);
            snapshot
                .covered
                .get(index)
                .is_some_and(|range| range.start <= frame)
        };
        let mix = |channel: usize, offset: usize| -> f32 {
            // 这里曾有一个 `let global = sample + offset`，算完从未被读过 ——
            // 帧号由下面的 `snapshot_frame(offset)` 统一换算（覆盖表与快照都在
            // **快照帧域**），再算一次原始帧号只会让人以为有第二套坐标系。
            let old = input_at(channel, offset).unwrap_or(0.0);
            if snapshot.is_none() {
                return old;
            }
            // 【T1】先问覆盖，再问快照：没有覆盖 ⇒ 宿主原声。
            // 覆盖表在**快照帧域**，所以这一帧也要先换算（见 `snapshot_frame`）。
            let frame = snapshot_frame(offset);
            if !is_covered(frame) {
                return old;
            }
            // 【为什么没有快照时必须**直接**返回输入，而不是"用输入当 current 再混合"】
            // 等功率的两个增益之和不是 1（中点处是 √2）。若在这一帧没有快照采样，
            // `current` 会回退成输入，于是 `old*(a) + old*(b)` = `old*(a+b)` —— 在
            // 过渡带中点把宿主原声放大到 1.41 倍。线性混合没有这个陷阱（a+b≡1），
            // 所以这是换成等功率之后**必须**同时改的一处。
            let Some(current) = snapshot_at(channel, offset) else {
                return old;
            };
            let (out_gain, in_gain) = edge_gain(frame);
            if in_gain <= 0.0 {
                old
            } else if out_gain <= 0.0 {
                current
            } else {
                old * out_gain + current * in_gain
            }
        };
        // 【B0】覆盖读数：这一块里哪些帧**不属于我们**，宿主输入在那一段有没有信号。
        //
        // 【为什么在混音循环之外单独扫一遍】"哪一帧属于快照"由 `is_covered` 按**帧**
        // 判定，与声道无关；放进内层循环会让同一次判定被两个声道各做一遍，而且只能
        // 数到一半的帧（`uncovered` 会凭空翻倍/减半）。
        probe.uncovered = 0;
        probe.input_peak = None;
        probe.edge = false;
        if snapshot.is_some() {
            let mut peak = 0.0_f32;
            let mut previous: Option<bool> = None;
            for offset in 0..frames {
                let covered = is_covered(snapshot_frame(offset));
                if !covered {
                    probe.uncovered += 1;
                    if let Some(value) = input_at(0, offset) {
                        peak = peak.max(value.abs());
                    }
                }
                if previous.is_some_and(|known| known != covered) {
                    probe.edge = true;
                }
                previous = Some(covered);
            }
            if probe.uncovered > 0 {
                probe.input_peak = Some(peak);
            }
        } else {
            // 没有快照 ⇒ 整块都是宿主原声。这里没有"覆盖边"可言（每一帧都是未覆盖）。
            probe.uncovered = frames;
            // 【为什么这里也必须给峰值】此前这一支把 `input_peak` 留在 `None`，于是
            // `[click]` 行永远打 `input_peak=n/a` —— 而"整块都不是我们"恰恰是最需要
            // 知道"宿主那一段到底有没有信号"的场合：有信号说明我们把它换掉了（真问题），
            // 没信号说明本来就是静音（假阳性）。缺了这一半读数，`ratio` 只能做相对判断。
            let mut peak = 0.0_f32;
            for offset in 0..frames {
                if let Some(value) = input_at(0, offset) {
                    peak = peak.max(value.abs());
                }
            }
            probe.input_peak = Some(peak);
        }
        for channel in 0..channels {
            // 允许 inactive（空指针）声道：跳过即可，其余声道照常写。
            let plane = output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            for offset in 0..frames {
                // 单声道总线取左右平均（与 `copy_block_at` 的下混口径一致）。
                let value = if channels == 1 {
                    (mix(0, offset) + mix(1, offset)) * 0.5
                } else {
                    mix(channel, offset)
                };
                // SAFETY: 宿主提供至少 out_offset + frames 个可写样本。
                unsafe { plane.add(out_offset + offset).write(value) };
                if value != 0.0 {
                    silence &= !(1 << channel);
                }
            }
        }
        output.set_silence_flags(silence);
        // 【越界读的记账与 `copy_block_at` 同一口径】`layered` 对 bound 实例恒为真
        // （见 `capture_stage`），越界帧回退宿主输入而不是零；读数仍要如实记下
        // "这一块越过了已发布快照的末尾"，否则包尾那一段会从读数里彻底消失。
        if let Some(snapshot) = snapshot {
            let last = (sample.saturating_add(frames as i64)) as f64 * ratio
                - snapshot.origin_sample as f64;
            if last > snapshot.left.len() as f64 {
                self.past_end.fetch_add(1, Ordering::Relaxed);
            }
        }
        snapshot.is_some()
    }
}

/// 快照覆盖边界（快照首/尾、覆盖洞的两侧）的淡化长度（宿主帧）。48 kHz 下 20 ms。
///
/// 【为什么从 64 帧改成 960 帧】这些边界的两侧都是**互不相干**的信号：一侧是本插件
/// 渲染出来的内容，另一侧是宿主原声（我们没录到的那一段）。1.3 ms 的线性混合对两个
/// 不相关信号不是淡化，是一次能量凹陷（线性中点 −3.9 dB）—— 听感就是"咔"。
///
/// 【为什么之前只放宽起点边】当时的理由是"结束边之外就是宿主原声，宿主自己通常有
/// 淡出"。那只在片段**末尾**成立；覆盖洞出现在素材**中间**时，洞的两侧都是满电平
/// 音乐，而那条边界只有 1.3 ms —— 用户听到的"播放中途随机咔"里有一份就是它。
///
/// 【为什么不担心"用更大的模糊掩盖位置错误"】这里的边界位置来自**覆盖事实**
/// （这一帧到底录没录到），不是来自猜测；模糊不掩盖任何错误，只是让真实的信号切换
/// 不以阶跃的形式出现。
const COVERAGE_EDGE_FADE_FRAMES: i64 = 960;

/// 快照**起点**边的混合宽度（宿主帧）。48 kHz 下 20 ms。
///
/// 【为什么与结束边同宽】两者都是"宿主原声 → 处理结果"的切换，没有理由不同。
/// 保留成独立常量是因为起点边还要按快照长度夹一次（见 `edge_gain` 的 `start_edge`）。
const COVERAGE_START_FADE_FRAMES: i64 = 960;

/// 短于这个长度（宿主帧）的快照没有"稳定段"可留，按原样硬切。
///
/// 【为什么是 128】它是 48 kHz 下 2.7 ms —— 比任何可听的乐句都短，只可能来自测试夹具
/// 或被裁到几十帧的片段。给这类快照套 20 ms 淡化会把整段内容衰减成一条斜坡，
/// 反而破坏"录到的那一段被替换、其余保持原声"这条更值钱的契约。
const SHORT_SNAPSHOT_FRAMES: i64 = 128;
/// 一个实时读区的 guard：持有它期间，它登记的那份快照不会因回收而释放。
struct ReadSection {
    snapshot: *const RetainedSnapshot,
}
impl ReadSection {
    /// 本读区登记的不可变快照；`None` = 进入读区时没有已发布快照。
    fn snapshot(&self) -> Option<&PlaybackSnapshot> {
        if self.snapshot.is_null() {
            return None;
        }
        // SAFETY: 本 guard 存活期间 `snapshot` 指向的 Box 因读者计数非零不会被回收。
        Some(unsafe { (*self.snapshot).snapshot.as_ref() })
    }
}
impl Drop for ReadSection {
    fn drop(&mut self) {
        if !self.snapshot.is_null() {
            // SAFETY: `enter` 登记过该快照；guard 只析构一次。
            unsafe { (*self.snapshot).readers.fetch_sub(1, Ordering::SeqCst) };
        }
    }
}

#[cfg(test)]
mod tests;
