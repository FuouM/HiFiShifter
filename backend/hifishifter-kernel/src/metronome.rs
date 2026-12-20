//! 节拍器（Metronome）：跟随网格标尺与 Tempo Map 的点击声。
//!
//! 设计要点（与前端 `utils/tempoMap.ts` 的 Tempo Map 语义**逐段完全一致**）：
//! - **响点 = 时间标尺/背景网格画出的网格线（弱网格线 ∪ 小节线）**，
//!   与小节线重合的响点用重音。网格步长镜像前端 `gridStepBeats`（含附点
//!   ×1.5、三连音 ×2/3）；小节线独立于弱网格参与展开 —— 时间标尺同样会
//!   单独画出不落在弱网格上的小节线（如 7/8 段内 3.5 拍处），节拍器若
//!   只跟弱网格会丢失强拍；
//! - **每个 Tempo 变化点处重新对齐小节/节拍**（`buildTempoGridLines` 的
//!   "逐段局部对齐"规则）：弱网格线 = 段起点 + k×step×每拍秒数；小节线 =
//!   段起点 + k×beatsPerBar×每拍秒数。BPM 变化点同样重新对齐 —— 段起点本身
//!   就是一条小节线（段末尾不足一小节的余拍计为"不完整小节"，
//!   与 `beatToBarBeat` 一致）；
//! - **Swing 只作用于弱网格线的奇数格**（与 `swingAt` / `swingOffsetSec`
//!   同一公式），小节线永不偏移；
//! - 拍号 carry 语义镜像 `effectiveTimeSignatures`：null 跟随前点，种子为
//!   4/4（与 `DEFAULT_TIME_SIGNATURE` / `effective_time_signature_at` 一致）；
//! - 响点表（[`MetronomeClick`] 升序列表）在命令层预展开，经
//!   `EngineCommand::SetMetronomeSchedule` 换入 [`MetronomeRt::schedule`]；
//!   RT 回调只做二分查找 + 少量叠加合成，跨块尾音由 [`MetronomeVoices`]
//!   承接（换表时按世代整体清理，绝无新旧叠加）；
//! - 混音导出（离线 mixdown）不含节拍器 —— 本模块仅存在于实时回调路径。

use crate::sync::MutexExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwapOption;

use crate::rt_retirement::RetirementKeeper;

/// 单个响点：`frame` 相对工程 0 点（输出设备采样率域，升序），`accent` =
/// 该响点是否落在小节线（强网格）上。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetronomeClick {
    pub frame: u64,
    pub accent: bool,
}

/// 细分模式：跟随网格 / 仅每拍 / 仅小节首。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetronomeMode {
    #[default]
    Grid,
    Beat,
    Bar,
}

/// 音色（程序化合成，无资源文件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetronomeSound {
    #[default]
    Click,
    Woodblock,
    Beep,
}

impl MetronomeSound {
    pub fn to_u8(self) -> u8 {
        match self {
            MetronomeSound::Click => 0,
            MetronomeSound::Woodblock => 1,
            MetronomeSound::Beep => 2,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => MetronomeSound::Woodblock,
            2 => MetronomeSound::Beep,
            _ => MetronomeSound::Click,
        }
    }
}

/// 节拍器配置（命令线程构造，RT 侧经原子读取）。
///
/// 细分模式不在此处：响点表由命令层按模式预展开，RT 只消费响点表。
#[derive(Debug, Clone, Copy)]
pub struct MetronomeConfig {
    pub enabled: bool,
    /// 0..1（映射自前端 0..100%）。
    pub gain: f32,
    /// 关闭时全部响点使用非重音音色。
    pub accent_enabled: bool,
    pub sound: MetronomeSound,
}

/// RT 共享状态：worker（命令处理）写，音频回调读。所有字段无锁。
pub struct MetronomeRt {
    enabled: AtomicBool,
    gain_bits: AtomicU32,
    accent_enabled: AtomicBool,
    sound: AtomicU8,
    /// 响点表世代：schedule / config 每次 `store_*` 换入即 +1。RT 侧据此
    /// 丢弃跨换表的残留尾音——旧响点表的声音数据被**整体、立即**清理，
    /// 不会与换表后的新响点叠加。
    generation: AtomicU64,
    /// 响点表（升序）。None = 尚未构建 / 工程为空。
    schedule: ArcSwapOption<Vec<MetronomeClick>>,
    /// 被换下的响点表暂存区：见 [`crate::rt_retirement`]。**只被发布线程触碰**
    /// （`store_schedule` 的调用方），音频回调永远不读它 —— 因此这里的 `Mutex`
    /// 不在实时路径上。
    retired_schedules: Mutex<RetirementKeeper<Arc<Vec<MetronomeClick>>>>,
}

impl Default for MetronomeRt {
    fn default() -> Self {
        Self::new()
    }
}

impl MetronomeRt {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            gain_bits: AtomicU32::new(0.5f32.to_bits()),
            accent_enabled: AtomicBool::new(true),
            sound: AtomicU8::new(MetronomeSound::default().to_u8()),
            generation: AtomicU64::new(0),
            schedule: ArcSwapOption::from_pointee(Vec::new()),
            retired_schedules: Mutex::new(RetirementKeeper::new(2)),
        }
    }

    pub fn store_config(&self, config: &MetronomeConfig) {
        // 先存载荷再推进世代（Release）：RT 读到新世代必见新配置。
        // 换音色 / 换增益时旧的尾音一并作废。
        self.enabled
            .store(config.enabled, std::sync::atomic::Ordering::Relaxed);
        self.gain_bits
            .store(config.gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.accent_enabled
            .store(config.accent_enabled, std::sync::atomic::Ordering::Relaxed);
        self.sound
            .store(config.sound.to_u8(), std::sync::atomic::Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn store_schedule(&self, clicks: Arc<Vec<MetronomeClick>>) {
        // 先存表再推进世代（Release）：RT 读到新世代必见新表 —— 换表后
        // 绝无"修改前 + 修改后"的响点叠加。
        //
        // 用 `swap` 而不是 `store`：`store` 等价于 `drop(swap(v))`，会在**本线程**
        // 立刻丢掉旧表；而旧表此刻仍被音频回调持有（它要等到下一个块才发现世代
        // 变了），于是"最后一个持有者"就变成了回调 —— 数万条的响点表会在实时
        // 线程上析构。改为把旧表交给暂存区，由本线程稍后释放。详见
        // [`crate::rt_retirement`]。
        let previous = self.schedule.swap(Some(clicks));
        if let Some(previous) = previous {
            self.retired_schedules.lock_or_recover().retire(previous);
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    fn accent_enabled(&self) -> bool {
        self.accent_enabled.load(Ordering::Relaxed)
    }

    fn sound(&self) -> MetronomeSound {
        MetronomeSound::from_u8(self.sound.load(Ordering::Relaxed))
    }
}

// ─── RT 合成 ─────────────────────────────────────────────────────────────────

/// 单个音色的合成参数：基频 + 二次谐波比例 + 衰减时间常数。
#[derive(Debug, Clone, Copy)]
struct ClickTimbre {
    freq: f32,
    tau: f32,
    harm2: f32,
}

fn click_timbre(sound: MetronomeSound, accent: bool) -> ClickTimbre {
    match (sound, accent) {
        // 短促点击：重音高、非重音低。
        (MetronomeSound::Click, true) => ClickTimbre {
            freq: 1800.0,
            tau: 0.012,
            harm2: 0.0,
        },
        (MetronomeSound::Click, false) => ClickTimbre {
            freq: 1200.0,
            tau: 0.012,
            harm2: 0.0,
        },
        // 木鱼：更短促、带少量二次谐波增加"木质感"。
        (MetronomeSound::Woodblock, true) => ClickTimbre {
            freq: 1900.0,
            tau: 0.008,
            harm2: 0.35,
        },
        (MetronomeSound::Woodblock, false) => ClickTimbre {
            freq: 1250.0,
            tau: 0.008,
            harm2: 0.35,
        },
        // 蜂鸣：长尾、双音高。
        (MetronomeSound::Beep, true) => ClickTimbre {
            freq: 880.0,
            tau: 0.06,
            harm2: 0.2,
        },
        (MetronomeSound::Beep, false) => ClickTimbre {
            freq: 660.0,
            tau: 0.06,
            harm2: 0.2,
        },
    }
}

/// 包络衰减到 1e-4 的尾长上限（秒）。9.2·τ 已足够安静（−80 dB），
/// 上限只为防极端参数：Beep（τ=0.06）需 0.55 s 才自然衰减到底，
/// 封顶过低会在尾端留下可闻的幅度阶跃（截断咔哒声）。
const CLICK_MAX_TAIL_SEC: f32 = 0.6;

fn click_tail_frames(timbre: &ClickTimbre, sample_rate: u32) -> i64 {
    let tail = (timbre.tau * 9.21).clamp(0.001, CLICK_MAX_TAIL_SEC);
    (tail * sample_rate as f32).ceil() as i64
}

/// 峰值幅度系数：留出叠加余量，最终输出仍经 `clamp11`。
const CLICK_PEAK: f32 = 0.8;

/// 同时存在的响点尾音上限。极限情形（1/64 网格 @ 960 BPM ≈ 3.9 ms 步长，
/// beep 尾长 600 ms）约 150 个；超限时丢弃最旧的尾音。
const MAX_METRONOME_VOICES: usize = 64;

struct ActiveClick {
    start_frame: i64,
    end_frame: i64,
    timbre: ClickTimbre,
}

/// RT 本地（每音频回调线程一份）的响点尾音池：承接跨块边界的尾音。
pub struct MetronomeVoices {
    /// 上次混音时的响点表世代；失配即清空残留尾音（见 [`Self::mix`]）。
    generation: u64,
    /// 活跃尾音（生成顺序按 start_frame 升序；位置回退后不保证单调）。
    active: Vec<ActiveClick>,
}

impl Default for MetronomeVoices {
    fn default() -> Self {
        Self {
            generation: 0,
            active: Vec::with_capacity(MAX_METRONOME_VOICES),
        }
    }
}

impl MetronomeVoices {
    /// 将 `[pos0, pos1)` 块内需要发声的响点叠加进 stereo interleaved scratch。
    ///
    /// 调用约定与 `mix_into_scratch_stereo` 一致：仅在 `is_playing` 且快照
    /// 可渲染时调用（自动暂停等静音路径不响节拍器）。
    pub fn mix(
        &mut self,
        scratch: &mut [f32],
        metro: &MetronomeRt,
        pos0: u64,
        pos1: u64,
        sample_rate: u32,
    ) {
        // ① 世代失配（换响点表 / 换配置）→ 旧表的残留尾音整体丢弃，
        //    保证换表后绝无"修改前 + 修改后"的响点叠加。
        let generation_at_entry = metro.generation();
        if generation_at_entry != self.generation {
            self.active.clear();
            self.generation = generation_at_entry;
        }

        // ② 无条件剪枝：尾部已越过高水位线的尾音一律移除。
        let pos0_i64 = pos0 as i64;
        self.active.retain(|v| v.end_frame > pos0_i64);

        if !metro.enabled() {
            return;
        }
        let gain = metro.gain();
        if gain <= 1e-4 {
            return;
        }
        // ③ 成对读取世代与响点表（写侧先存表后推进世代，Release/Acquire）：
        //    校验窗口内世代未变 → 该表即该世代的表；窗口内恰逢又换表
        //    （罕见）→ 按新世代重读（读到新世代必见新表），并按新世代清空
        //    尾音，绝不在未清尾音的旧世代上混合新表。
        let g1 = metro.generation();
        let mut schedule = metro.schedule.load_full();
        let mut generation = g1;
        if metro.generation() != g1 {
            generation = metro.generation();
            schedule = metro.schedule.load_full();
        }
        if generation != self.generation {
            self.active.clear();
            self.generation = generation;
        }
        let Some(schedule) = schedule else {
            return;
        };
        let schedule: &[MetronomeClick] = &schedule;

        // 生成：块内新起的响点（schedule 升序，二分定位起点）。
        let accent_enabled = metro.accent_enabled();
        let sound = metro.sound();
        let mut idx = schedule.partition_point(|c| c.frame < pos0);
        while idx < schedule.len() && schedule[idx].frame < pos1 {
            let click = &schedule[idx];
            let start = click.frame as i64;
            // ④ 起振去重：该帧的尾音已在池中（位置回退 / 播放头回跳后
            //    重新覆盖同一帧区间）则跳过，绝不叠加第二次起振。
            if !self.active.iter().any(|v| v.start_frame == start) {
                let accent = click.accent && accent_enabled;
                let timbre = click_timbre(sound, accent);
                let end = start + click_tail_frames(&timbre, sample_rate);
                if end > pos0_i64 {
                    if self.active.len() >= MAX_METRONOME_VOICES {
                        self.active.remove(0);
                    }
                    self.active.push(ActiveClick {
                        start_frame: start,
                        end_frame: end,
                        timbre,
                    });
                }
            }
            idx += 1;
        }
        if self.active.is_empty() {
            return;
        }

        // 叠加合成：闭式公式直接按绝对相位取样，无需跨块相位状态。
        let sr = sample_rate.max(1) as f32;
        let two_pi = std::f32::consts::TAU;
        let frames = (pos1 - pos0).min((scratch.len() / 2) as u64) as usize;
        for voice in &self.active {
            let from = voice.start_frame.max(pos0_i64);
            let to = voice.end_frame.min(pos1 as i64);
            for f in from..to {
                let off = (f - pos0_i64) as usize;
                if off >= frames {
                    break;
                }
                let t = (f - voice.start_frame) as f32 / sr;
                let env = (-t / voice.timbre.tau).exp();
                let w = two_pi * voice.timbre.freq * t;
                let s = w.sin() + voice.timbre.harm2 * (2.0 * w).sin();
                let amp = gain * CLICK_PEAK * env * s;
                let i = off * 2;
                scratch[i] += amp;
                scratch[i + 1] += amp;
            }
        }
    }
}

// ─── 响点表构建（命令线程；逐段镜像前端 buildTempoGridLines 语义）───────────

/// Tempo Map 分段（镜像前端 `tempoMapSegments` 的节奏相关字段）。
#[derive(Debug, Clone, Copy)]
pub struct MetroSegment {
    /// 段起始时间（秒）= 变化点位置。
    pub start_sec: f64,
    /// 段结束时间（秒）= 下一变化点位置（末段 = 展开地平线）。
    pub end_sec: f64,
    /// 每拍秒数（60 / BPM，BPM 钳制 10..960）。
    pub sec_per_beat: f64,
    /// 每小节拍数（分子 × 4 ÷ 分母；允许小数，如 7/8 = 3.5）。
    pub beats_per_bar: f64,
}

/// 工程拍号 → 无 Tempo Map 时的每小节拍数。与前端 `buildTempoGridLines`
/// 无 Map 分支一致：`beatsPerBarOf({ numerator, denominator: 4 })` = 分子
/// （拍号 7/8 → 小节步长 7 拍，与时间标尺画出的 7/8 小节线一致）。
fn project_bar_beats(beats_per_bar: u32) -> f64 {
    if beats_per_bar >= 1 {
        beats_per_bar as f64
    } else {
        4.0
    }
}

/// 由工程 BPM / Tempo Map 构建展开分段。
///
/// - 无 Tempo Map：单段（工程 BPM + 工程拍号，小节步长 = 分子，与
///   `buildTempoGridLines` 无 Map 分支一致），网格从工程 0 点全局对齐；
/// - 有 Tempo Map：**每个变化点一段**，拍号按 `effectiveTimeSignatures`
///   carry（null 跟随前点，种子 4/4）。`normalize_tempo_map` 已保证点升序、
///   去重、首点位于 0 且显式携带拍号；此处仍做防御性规范化。
pub fn build_tempo_segments(
    bpm: f64,
    tempo_map: Option<&[crate::state::TempoPointData]>,
    project_beats_per_bar: u32,
    _project_denominator: u32,
    end_sec: f64,
) -> Vec<MetroSegment> {
    let end_sec = if end_sec.is_finite() && end_sec > 0.0 {
        end_sec
    } else {
        0.0
    };
    let fallback_spb = 60.0 / bpm.clamp(10.0, 960.0).max(1.0);
    let fallback_bpb = project_bar_beats(project_beats_per_bar);

    let Some(points) = tempo_map else {
        if end_sec <= 0.0 {
            return Vec::new();
        }
        return vec![MetroSegment {
            start_sec: 0.0,
            end_sec,
            sec_per_beat: fallback_spb,
            beats_per_bar: fallback_bpb,
        }];
    };

    // 防御性规范化（与 normalize_tempo_map / normalizeTempoMap 契约一致）：
    // 升序、去重（< 1e-6）、首点钉在 0。
    let mut points: Vec<crate::state::TempoPointData> = points.to_vec();
    points.sort_by(|a, b| {
        a.position_sec
            .partial_cmp(&b.position_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    points.dedup_by(|a, b| (a.position_sec - b.position_sec).abs() < 1e-6);
    if points.is_empty() {
        return Vec::new();
    }
    if points[0].position_sec > 1e-9 {
        // 首点不在 0：按 normalize 契约补一个工程基准点（BPM = 工程 BPM，
        // 拍号 4/4 —— 与 DEFAULT_TIME_SIGNATURE 的 carry 种子一致）。
        points.insert(
            0,
            crate::state::TempoPointData {
                id: String::new(),
                position_sec: 0.0,
                bpm: bpm.clamp(10.0, 960.0),
                numerator: Some(4),
                denominator: Some(4),
                scale: None,
            },
        );
    }

    // 逐段展开：拍号 carry（null 跟随前点，种子 4/4，镜像
    // `effectiveTimeSignatures` / `effective_time_signature_at`）。
    let mut segments: Vec<MetroSegment> = Vec::with_capacity(points.len());
    let mut carry: (u32, u32) = (4, 4);
    for (i, point) in points.iter().enumerate() {
        if let (Some(n), Some(d)) = (point.numerator, point.denominator) {
            carry = (n.clamp(1, 32), d);
        }
        let start_sec = point.position_sec.max(0.0);
        if start_sec > end_sec + 1e-9 {
            break;
        }
        let seg_end = match points.get(i + 1).map(|p| p.position_sec) {
            Some(next) if next.is_finite() => next.min(end_sec),
            _ => end_sec,
        };
        let seg_end = seg_end.max(start_sec);
        let point_bpm = if point.bpm.is_finite() {
            point.bpm.clamp(10.0, 960.0)
        } else {
            120.0
        };
        let bpb = carry.0 as f64 * 4.0 / carry.1.max(1) as f64;
        segments.push(MetroSegment {
            start_sec,
            end_sec: seg_end,
            sec_per_beat: 60.0 / point_bpm,
            beats_per_bar: bpb.max(1.0),
        });
        if start_sec >= end_sec {
            break;
        }
    }
    segments
}

/// 镜像前端 `gridStepBeats`（frontend/src/components/layout/timeline/grid.ts）：
/// 基础值按拍（1 拍 = 四分音符）计，附点 ×1.5、三连音 ×2/3。
pub fn grid_step_beats(grid: &str) -> Option<f64> {
    let (base_part, suffix) = match grid.rfind(['d', 't']) {
        Some(idx) if idx > 1 => (&grid[..idx], &grid[idx..]),
        _ => (grid, ""),
    };
    let base = match base_part {
        "1/1" => 4.0,
        "1/2" => 2.0,
        "1/4" => 1.0,
        "1/8" => 0.5,
        "1/16" => 0.25,
        "1/32" => 0.125,
        "1/64" => 0.0625,
        _ => return None,
    };
    let mult = match suffix {
        "d" => 1.5,
        "t" => 2.0 / 3.0,
        _ => 1.0,
    };
    let step: f64 = base * mult;
    (step.is_finite() && step > 0.0).then_some(step)
}

/// 由分段 + 步长展开响点表（升序，含重音标记）。
///
/// 逐段**局部对齐**，响点 = 时间标尺画出的网格线（镜像 `buildTempoGridLines`
/// 的 Tempo Map 分支，弱线与强线取并集）：
/// - 弱响点（`step_beats > 0`）：`段起点 + k×step×每拍秒数`，k = 0,1,2…
///   （变化点本身就是网格线）；奇数 k 施加 Swing 偏移
///   （`(swing/100) × 0.5 × step × 每拍秒数`，仅弱线且不与小节线重合时，
///   镜像 `swingAt`；小节线永不偏移）；
/// - 强响点（小节线）：`段起点 + k×beatsPerBar×每拍秒数`，全部重音、
///   不受 Swing 影响。小节线**独立于弱网格**参与展开（如 7/8 段内 3.5 拍
///   处不在 1/4 网格上，但时间标尺同样画出它）——否则强拍会丢失；
/// - 弱线与段内小节线重合时同样标记重音（`k×step` 是 `beats_per_bar`
///   的整数倍）；同帧响点在末尾合并（段边界 = 前段末线 + 后段 k=0）。
pub fn build_click_schedule(
    segments: &[MetroSegment],
    step_beats: f64,
    sample_rate: u32,
    duration_sec: f64,
    swing_percent: f64,
) -> Vec<MetronomeClick> {
    let mut clicks: Vec<MetronomeClick> = Vec::new();
    if !duration_sec.is_finite() || duration_sec <= 0.0 || sample_rate == 0 {
        return clicks;
    }
    let sr = sample_rate as f64;
    let eps = 1e-9;
    let swing = swing_percent.clamp(0.0, 100.0) / 100.0;
    let bar_only = !(step_beats.is_finite() && step_beats > eps);
    let step = if bar_only { 0.0 } else { step_beats };
    // 防御性上限：极端网格 × 时长组合下防止无界内存/排序耗时。
    // 命中即截断并告警（后段整段丢弃，不产生半张表）。
    const MAX_SCHEDULE_CLICKS: usize = 2_000_000;
    let mut truncated = false;

    'segments: for seg in segments {
        let seg_len = seg.end_sec - seg.start_sec;
        if seg_len <= eps {
            continue;
        }
        let bpb = seg.beats_per_bar.max(1.0);
        // 弱网格线（bar_only 模式跳过）。
        if !bar_only {
            let line_sec = step * seg.sec_per_beat;
            let line_count = (seg_len / line_sec + eps).floor().max(0.0) as u64;
            for k in 0..=line_count {
                // Swing：仅弱网格线的奇数格（镜像前端 swingAt：k % 2 == 1）；
                // 与段内小节线重合的弱线不再偏移 —— 小节线永不偏移，
                // 否则同一拍点出现"偏移的弱响 + 未偏移的小节响"双击。
                let r = (k as f64 * step) % bpb;
                let accent = r < 1e-4 || (bpb - r).abs() < 1e-4;
                let swing_sec = if k % 2 == 1 && !accent {
                    swing * 0.5 * step * seg.sec_per_beat
                } else {
                    0.0
                };
                let t = seg.start_sec + k as f64 * line_sec + swing_sec;
                if t > duration_sec + 1e-6 {
                    break;
                }
                let frame = (t * sr).round().max(0.0) as u64;
                clicks.push(MetronomeClick { frame, accent });
                if clicks.len() >= MAX_SCHEDULE_CLICKS {
                    truncated = true;
                    break 'segments;
                }
            }
        }
        // 强网格线（小节线，全部重音；永不偏移）。
        let bar_sec = bpb * seg.sec_per_beat;
        let bar_count = (seg_len / bar_sec + eps).floor().max(0.0) as u64;
        for k in 0..=bar_count {
            let t = seg.start_sec + k as f64 * bar_sec;
            if t > duration_sec + 1e-6 {
                break;
            }
            let frame = (t * sr).round().max(0.0) as u64;
            clicks.push(MetronomeClick {
                frame,
                accent: true,
            });
            if clicks.len() >= MAX_SCHEDULE_CLICKS {
                truncated = true;
                break 'segments;
            }
        }
    }
    if truncated {
        log::warn!("metronome click schedule truncated at {MAX_SCHEDULE_CLICKS} clicks");
    }

    // 段边界（下一变化点位置）同时是前段末线与后段 k=0 小节线：同帧合并，
    // 重音取并集（变化点本身总是小节线，与 beatToBarBeat 一致）。
    clicks.sort_by_key(|c| c.frame);
    let mut merged: Vec<MetronomeClick> = Vec::with_capacity(clicks.len());
    for click in clicks {
        match merged.last_mut() {
            Some(last) if last.frame == click.frame => last.accent |= click.accent,
            _ => merged.push(click),
        }
    }
    merged
}

#[cfg(test)]
mod tests;
