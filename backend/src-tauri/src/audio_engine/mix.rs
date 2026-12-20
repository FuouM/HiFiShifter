use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use arc_swap::ArcSwap;

use super::metronome::MetronomeRt;
use super::metronome::MetronomeVoices;
use super::types::EngineClip;
use super::types::EngineSnapshot;
use super::types::LiveCurve;
use super::types::LiveGainFrame;
use super::types::LiveGainRampState;
use super::util::clamp11;

/// 快照切换时新旧渲染的交叉淡化时长（毫秒）。
///
/// 【为什么按时间而不是固定帧数】固定 256 帧在 44.1k 只有 5.8ms，在 48k 更短。
/// 新旧渲染之间可能存在直流 / 相位 / 增益差（编辑后重渲染必然如此），太短的
/// 淡化遮不住，残留台阶就是咔哒。20ms 足以把这类差异摊平，又短到听不出
/// "两段叠在一起"。
const SNAPSHOT_XFADE_MS: f32 = 20.0;

/// 冻结（等待渲染）时的淡出、以及恢复出声时的淡入时长（毫秒）。
///
/// 未就绪时若硬切到数字静音，就是一次教科书式的爆音 —— 而这恰恰是"每 6s
/// 一次杂音"里最响的那一类。用一小段淡出把**已经播出的内容**收尾，恢复时
/// 再用同样长度淡入。
const WAIT_RAMP_MS: f32 = 5.0;

/// 拖动静态增益时的线性斜坡时长（毫秒）。
///
/// 与 WAIT_RAMP_MS 同量级：足够消除阶跃，又短到听不出“滞后”。跨音频块精确
/// 保持总时长（见 LiveGainRampState::gain_at）。
const LIVE_GAIN_RAMP_MS: f32 = 5.0;

/// 毫秒 → 帧数（至少 1 帧，避免斜坡长度为 0 时退化成硬切）。
#[inline]
fn ms_to_frames(ms: f32, sample_rate: u32) -> usize {
    ((ms / 1000.0) * sample_rate.max(1) as f32).round().max(1.0) as usize
}

/// Unsigned 16-bit silence level (0x8000), keeping the waveform centered.
// u16 输出格式的静音样本（f32 0.0 → i16/u16 中点）。pub 供 engine.rs 的
// panic 恢复路径复用，保证与正常静音同值（32767 会产生 1 LSB 阶跃）。
pub(crate) const U16_SILENCE: u16 = 32768;

/// Map a [-1, 1] sample to unsigned 16-bit with 0x8000 as the zero point.
#[inline]
fn f32_to_u16(v: f32) -> u16 {
    ((v * 32768.0) + 32768.0).round().clamp(0.0, 65535.0) as u16
}

#[derive(Default)]
pub(crate) struct SnapshotTransitionState {
    current_snapshot: Option<Arc<EngineSnapshot>>,
    fade_from_snapshot: Option<Arc<EngineSnapshot>>,
    fade_remaining_frames: usize,
    /// 本次交叉淡化的**总**帧数（按采样率换算），`fade_remaining_frames` 的初值。
    fade_total_frames: usize,
    /// 冻结前最后一个"就绪"块的尾部样本（立体声交错）。
    ///
    /// 【为什么要留这一小段】冻结时不能硬切到静音。把刚播出的尾部按斜坡收到 0
    /// 一次，是标准的"停止去咔哒"手法；它**不是**播放陈旧内容 —— 位置不推进、
    /// 也绝不使用编辑前的旧快照。见 `mix_into_scratch_stereo` 的冻结分支。
    hold_tail: Vec<f32>,
    /// `hold_tail` 是否有效（false 时冻结直接输出静音）。
    hold_valid: bool,
    /// 恢复淡入已完成的帧数。
    resume_done_frames: usize,
    /// 恢复淡入的总帧数（0 表示当前不在恢复中）。
    resume_total_frames: usize,
}

/// RT-local per-track meter scratch. Lives entirely inside the audio
/// callback thread: `track_peaks` holds the running max amplitude per
/// track slot (index = `snap.track_ids` position) for the current block.
#[derive(Default)]
pub(crate) struct TrackMeterScratch {
    track_peaks: Vec<f32>,
}

impl TrackMeterScratch {
    fn reset(&mut self, track_count: usize) {
        if self.track_peaks.len() < track_count {
            // Grows only when the project gains tracks; rare and bounded.
            self.track_peaks.resize(track_count, 0.0);
        }
        for p in self.track_peaks.iter_mut() {
            *p = 0.0;
        }
    }
}

/// RT 侧登记、meter 线程输出的故障码。
///
/// 【为什么要有它】cpal 的流错误回调与 `catch_unwind` 的 panic 分支都在**音频
/// 线程**上执行。若在那里直接 `log::error!`，就会取全局日志限流锁、再取 stderr
/// 锁并写管道 —— 而这条路恰好在音频已经出问题时才会走，tee 线程一旦阻塞、
/// 管道写满，音频线程就被拖住，把一次故障放大成一次卡死。因此回调里**只写一个
/// 原子量**，字符串与 I/O 全部留给 meter 线程（它本就是为此存在的，见本模块
/// 顶部对 `TrackMeterBus` 的说明）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RtFault {
    /// f32 流的音频回调 panic。
    PanicF32,
    /// i16 流的音频回调 panic。
    PanicI16,
    /// u16 流的音频回调 panic。
    PanicU16,
    /// cpal 上报的流错误。
    StreamError,
}

impl RtFault {
    fn code(self) -> u64 {
        match self {
            Self::PanicF32 => 1,
            Self::PanicI16 => 2,
            Self::PanicU16 => 3,
            Self::StreamError => 4,
        }
    }

    fn from_code(raw: u64) -> Option<Self> {
        match raw {
            1 => Some(Self::PanicF32),
            2 => Some(Self::PanicI16),
            3 => Some(Self::PanicU16),
            4 => Some(Self::StreamError),
            _ => None,
        }
    }

    /// meter 线程上的日志文本。
    pub(crate) fn log_message(self) -> &'static str {
        match self {
            Self::PanicF32 => "AudioEngine: panic in audio callback (f32); silencing output",
            Self::PanicI16 => "AudioEngine: panic in audio callback (i16); silencing output",
            Self::PanicU16 => "AudioEngine: panic in audio callback (u16); silencing output",
            Self::StreamError => "AudioEngine: stream error reported by the audio backend",
        }
    }
}

/// Lock-free handoff of per-track block peaks from the audio callback to
/// the meter thread. The RT side only writes fixed atomic slots (no locks,
/// no allocation); the meter thread polls `generation` and publishes the
/// values into the shared `meter_state` map, keeping stderr logging and
/// map rebuilds off the RT thread.
pub(crate) struct TrackMeterBus {
    /// f32 bits of each track slot's latest block peak.
    slots: Vec<AtomicU32>,
    generation: AtomicU64,
    /// Position of the block that entered "transport waiting for render"
    /// （原地等待后台渲染：位置冻结、静音输出，0 = none）。
    /// Drained + logged by the meter thread.
    transport_wait_pos: AtomicU64,
    /// Position of the last block that rendered silence while a clip was
    /// still pending synthesis. Debug aid, drained by the meter thread.
    pending_pos: AtomicU64,
    /// RT 侧登记的故障码（0 = 无）；见 [`RtFault`]。Drained + logged by the
    /// meter thread.
    rt_fault: AtomicU64,
}

impl TrackMeterBus {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            generation: AtomicU64::new(0),
            transport_wait_pos: AtomicU64::new(0),
            pending_pos: AtomicU64::new(0),
            rt_fault: AtomicU64::new(0),
        }
    }

    /// RT 侧：登记一次故障。**不分配、不加锁、不写 I/O** —— 只有一次原子写。
    pub(crate) fn record_rt_fault(&self, fault: RtFault) {
        self.rt_fault.store(fault.code(), Ordering::Relaxed);
    }

    /// meter 线程：取走故障码（取走即清零，同一次故障只记一条日志）。
    pub(crate) fn take_rt_fault(&self) -> Option<RtFault> {
        RtFault::from_code(self.rt_fault.swap(0, Ordering::Relaxed))
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    pub(crate) fn slot_peak(&self, slot: usize) -> f32 {
        f32::from_bits(
            self.slots
                .get(slot)
                .map(|s| s.load(Ordering::Relaxed))
                .unwrap_or(0),
        )
    }

    /// Drain the recorded transport-wait position (0 if none recorded).
    pub(crate) fn take_transport_wait_pos(&self) -> u64 {
        self.transport_wait_pos.swap(0, Ordering::Relaxed)
    }

    /// Drain the recorded pending-clip position (0 if none recorded).
    pub(crate) fn take_pending_pos(&self) -> u64 {
        self.pending_pos.swap(0, Ordering::Relaxed)
    }

    /// RT side: publish one block of per-track peaks (0.0 for silent slots).
    fn publish_block(&self, peaks: &[f32], track_count: usize) {
        for (slot, peak) in peaks.iter().take(track_count).enumerate() {
            if let Some(s) = self.slots.get(slot) {
                s.store(peak.to_bits(), Ordering::Relaxed);
            }
        }
        for slot in peaks.len()..track_count {
            if let Some(s) = self.slots.get(slot) {
                s.store(0.0f32.to_bits(), Ordering::Relaxed);
            }
        }
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
}

/// 在绝对帧处采样一条自动化曲线。
///
/// **越界语义 = hold-last**（保持末值）。这是渲染侧
/// `renderer::chain::sample_curve_at_abs_sec` 的对照实现：两者处理同一条
/// `breath_gain` 曲线（预览走本函数、导出走 chain 的那个），越界语义必须一致，
/// 否则会出现"预览保持末值、导出弹回默认增益"的分裂听感。
/// 由 `renderer::chain` 的一致性测试跨模块调用，故为 `pub(crate)`。
pub(crate) fn sample_automation_curve(
    curve: Option<&[f32]>,
    abs_frame: u64,
    sample_rate: u32,
    frame_period_ms: f64,
    default_value: f32,
) -> f32 {
    let Some(curve) = curve else {
        return default_value;
    };
    if curve.is_empty() {
        return default_value;
    }

    let fp = frame_period_ms.max(0.1);
    let abs_sec = abs_frame as f64 / sample_rate.max(1) as f64;
    let idx_f = (abs_sec * 1000.0) / fp;
    if !idx_f.is_finite() {
        return default_value;
    }
    let i0 = (idx_f.floor().max(0.0) as usize).min(curve.len().saturating_sub(1));
    let i1 = (i0 + 1).min(curve.len().saturating_sub(1));
    let frac = (idx_f - i0 as f64).clamp(0.0, 1.0) as f32;
    let a = curve.get(i0).copied().unwrap_or(default_value);
    let b = curve.get(i1).copied().unwrap_or(a);
    a + (b - a) * frac
}

/// 线性平衡式声像：center 保持两声道均为 1.0，硬左/硬右时关闭对侧声道。
#[inline]
fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    if pan <= 0.0 {
        (1.0, 1.0 + pan)
    } else {
        (1.0 - pan, 1.0)
    }
}

/// 采样动态（DYN）曲线在绝对帧处的增益。
///
/// 语义：`增益 = 目标电平 / max(原声电平, 静音下限)`（两者同处倍率域），
/// 并带三类保护 ——
/// - **曲线不存在** → 1.0（该轨道组根本没在用动态）；
/// - **原声基线不存在**（分析未就绪）→ 1.0，绝不凭空造增益；
/// - 原声低于静音下限 → 分母钳到下限，增益**有界**（不放大无内容帧）；衰减/
///   静音照常生效（见 `compute_dyn_gain`）；
/// - 目标为 `DYN_FOLLOW_ORIG` 哨兵 → 1.0（**防御性兜底**：正常路径下曲线已在
///   装配期解析（见 `resolve_dyn_sentinels_for_audio`），引擎不该再看到哨兵）。
///
/// 采样规则与 volume/pan 完全一致（`sample_automation_curve`，越界钳制到末值），
/// 保证三者在同一时间轴上对齐。
#[inline]
fn dyn_gain_at(
    clip: &EngineClip,
    abs_frame: u64,
    live: Option<&hifishifter_kernel::renderer::common_params::AudioDynCurves>,
) -> f32 {
    let (target_curve, orig_curve) = match live {
        Some(curves) if !curves.target.is_empty() => (
            Some(curves.target.as_slice()),
            Some(curves.baseline.as_slice()),
        ),
        Some(_) => return 1.0,
        None => (
            clip.dyn_curve.as_deref().map(|v| v.as_slice()),
            clip.dyn_orig_curve.as_deref().map(|v| v.as_slice()),
        ),
    };
    if target_curve.is_none_or(|c| c.is_empty()) {
        return 1.0;
    }
    // 用 DYN 专用采样器：越界回落到"沿用原声"哨兵，而不是持有末值 ——
    // 否则用户画的最后一个目标电平会被 hold 到曲线尽头，对后续所有音频
    // 逐帧强加同一个目标电平（末点污染）。
    let target = hifishifter_kernel::renderer::common_params::sample_dyn_curve_at_frame(
        target_curve,
        abs_frame,
        clip.src.sample_rate,
        clip.dyn_curve_frame_period_ms,
    );
    // 哨兵：沿用原声，不做任何改变（无需再采样原声曲线）。
    if target < 0.0 {
        return 1.0;
    }
    // 基线缺失（或空曲线）时不得推导增益：采样器的兜底默认值只是占位，
    // 拿它去算 目标 / 兜底 会产生一个凭空的增益（曾表现为 max gain）。
    let Some(orig_curve) = orig_curve.filter(|c| !c.is_empty()) else {
        return 1.0;
    };
    let orig = sample_automation_curve(
        Some(orig_curve),
        abs_frame,
        clip.src.sample_rate,
        clip.dyn_curve_frame_period_ms,
        // 0.0 = "该帧无基线数据"（与 DYN_FOLLOW_ORIG 同名不同域：这是分母侧）。
        // 不能用 DYN_SILENCE_FLOOR：那会让"无数据帧"被当成无内容帧，于是任何
        // 超过 −60 dBFS 的目标都被读成放大请求而被拒绝 —— 曲线在基线缺口处
        // 会静默失效。
        0.0,
    );
    hifishifter_kernel::renderer::common_params::compute_dyn_gain(target, orig)
}

/// 对一帧 PCM 应用共通音量/声像/动态自动化。
#[cfg(test)]
#[inline]
fn apply_mix_automation(clip: &EngineClip, abs_frame: u64, l: f32, r: f32) -> (f32, f32) {
    apply_mix_automation_with_live(clip, abs_frame, l, r, None, None)
}

#[inline]
fn apply_mix_automation_with_live(
    clip: &EngineClip,
    abs_frame: u64,
    l: f32,
    r: f32,
    live_dyn: Option<&hifishifter_kernel::renderer::common_params::AudioDynCurves>,
    live_volume: Option<&LiveCurve>,
) -> (f32, f32) {
    let vol = match live_volume {
        Some(curve) => sample_automation_curve(
            Some(curve.curve.as_slice()),
            abs_frame,
            clip.src.sample_rate,
            curve.frame_period_ms,
            1.0,
        ),
        None => sample_automation_curve(
            clip.volume_curve.as_deref().map(|v| v.as_slice()),
            abs_frame,
            clip.src.sample_rate,
            clip.volume_curve_frame_period_ms,
            1.0,
        ),
    };
    let pan = sample_automation_curve(
        clip.pan_curve.as_deref().map(|v| v.as_slice()),
        abs_frame,
        clip.src.sample_rate,
        clip.pan_curve_frame_period_ms,
        0.0,
    );
    let dyn_gain = dyn_gain_at(clip, abs_frame, live_dyn);
    let (left_gain, right_gain) = pan_gains(pan);
    let gain = vol * dyn_gain;
    (l * gain * left_gain, r * gain * right_gain)
}

/// Take 声道模式的实时采样映射（与离线 `condition_take_channels` 语义一致）。
/// 仅用于**源 PCM** 读取路径；Swap/MonoLeft/MonoRight 是纯平面选择，
/// MonoMix 为每样本一次加法 —— 均为零分配。
fn apply_take_channel_mode(
    left: f32,
    right: f32,
    mode: hifishifter_kernel::channel_mode::TakeChannelMode,
) -> (f32, f32) {
    match mode {
        hifishifter_kernel::channel_mode::TakeChannelMode::Normal => (left, right),
        hifishifter_kernel::channel_mode::TakeChannelMode::Swap => (right, left),
        hifishifter_kernel::channel_mode::TakeChannelMode::MonoMix => {
            let v = (left + right) * 0.5;
            (v, v)
        }
        hifishifter_kernel::channel_mode::TakeChannelMode::MonoLeft => (left, left),
        hifishifter_kernel::channel_mode::TakeChannelMode::MonoRight => (right, right),
    }
}

/// 采样 clip 在 local 帧处的原始 PCM（不含 gain/fade，但含 volume/pan 自动化）。
/// 返回 None 表示该帧应静音（越界、leading silence 等）。
#[cfg(test)]
#[inline]
fn sample_clip_pcm(clip: &EngineClip, local: u64, local_adj: f64) -> Option<(f32, f32)> {
    sample_clip_pcm_with_live(clip, local, local_adj, None, None)
}

#[inline]
fn sample_clip_pcm_with_live(
    clip: &EngineClip,
    local: u64,
    local_adj: f64,
    live_dyn: Option<&hifishifter_kernel::renderer::common_params::AudioDynCurves>,
    live_volume: Option<&LiveCurve>,
) -> Option<(f32, f32)> {
    let abs_frame = clip.start_frame.saturating_add(local);
    let raw = if let Some(ref rendered) = clip.rendered_pcm {
        let idx = (local as usize) * 2;
        if idx + 1 >= rendered.len() {
            // rendered_pcm 存在但越界时返回静音
            None
        } else {
            let mut left = rendered[idx];
            let mut right = rendered[idx + 1];
            if let Some(ref breath_noise) = clip.breath_noise_pcm {
                if idx + 1 < breath_noise.len() {
                    let gain = sample_automation_curve(
                        clip.breath_curve.as_deref().map(|v| v.as_slice()),
                        abs_frame,
                        clip.src.sample_rate,
                        clip.breath_curve_frame_period_ms,
                        1.0,
                    );
                    left += breath_noise[idx] * gain;
                    right += breath_noise[idx + 1] * gain;
                }
            }
            Some((left, right))
        }
    } else {
        // 若该 clip 需要合成（pitch edit）但尚未渲染完成，按调用约定渲染分支
        // 已经返回；此处仅处理“无需合成，直接采样源 PCM”的路径。
        let src_frame_f = local_adj * clip.playback_rate;
        let src_frame = src_frame_f.round();

        // ── Loop（循环源）：对整个媒体缓冲做模运算回绕 ─────────────────────
        // 语义：src(t) = floor_mod(anchor ± t·rate, D)。正放从 source_start
        // 向上、倒放从 source_end 向下；越过文件边界后环绕到另一侧继续 ——
        // 即"循环原始音频文件"（对齐 REAPER 的 Loop source 行为）。
        if let Some(anchor) = clip.loop_anchor_frame {
            let total = clip.src.frames.max(1) as i64;
            let idx_i = if clip.reversed {
                anchor - src_frame as i64
            } else {
                anchor + src_frame as i64
            };
            let idx = idx_i.rem_euclid(total) as usize;
            let base = idx * 2;
            if base + 1 < clip.src.pcm.len() {
                Some(apply_take_channel_mode(
                    clip.src.pcm[base],
                    clip.src.pcm[base + 1],
                    clip.channel_mode,
                ))
            } else {
                None
            }
        } else {
            let src_frame_u = if src_frame >= 0.0 {
                src_frame as u64
            } else {
                0
            };
            let range = clip.src_end_frame.saturating_sub(clip.src_start_frame);
            if range == 0 {
                return None;
            }
            let src_abs = if clip.reversed {
                if src_frame_u >= range {
                    clip.src_end_frame
                } else {
                    clip.src_end_frame
                        .saturating_sub(1)
                        .saturating_sub(src_frame_u)
                }
            } else {
                src_frame_u.saturating_add(clip.src_start_frame)
            };
            if src_abs >= clip.src_end_frame {
                if clip.repeat {
                    let src_off = src_frame_u % range;
                    let looped = if clip.reversed {
                        clip.src_end_frame.saturating_sub(1).saturating_sub(src_off)
                    } else {
                        clip.src_start_frame + src_off
                    };
                    let idx = (looped as usize) * 2;
                    if idx + 1 < clip.src.pcm.len() {
                        Some(apply_take_channel_mode(
                            clip.src.pcm[idx],
                            clip.src.pcm[idx + 1],
                            clip.channel_mode,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                let idx = (src_abs as usize) * 2;
                if idx + 1 < clip.src.pcm.len() {
                    Some(apply_take_channel_mode(
                        clip.src.pcm[idx],
                        clip.src.pcm[idx + 1],
                        clip.channel_mode,
                    ))
                } else {
                    None
                }
            }
        }
    };

    raw.map(|(left, right)| {
        apply_mix_automation_with_live(clip, abs_frame, left, right, live_dyn, live_volume)
    })
}

/// RT 侧一次试听帧播放所需的借用。
pub(crate) struct LiveGainPlayback<'a> {
    pub(crate) frame: &'a LiveGainFrame,
    pub(crate) ramp: &'a mut LiveGainRampState,
}

impl LiveGainRampState {
    /// 快照换代：把 current 重置成新快照的权威增益。只在 worker 发布新快照后
    /// 的第一块发生，且不做任何分配。
    fn prepare(&mut self, snap: &EngineSnapshot) {
        let ptr = snap as *const EngineSnapshot as usize;
        if ptr == self.snapshot_ptr {
            return;
        }
        self.snapshot_ptr = ptr;
        if snap.clips.len() > self.current.len() {
            self.enabled = false;
            return;
        }
        self.enabled = true;
        for (index, clip) in snap.clips.iter().enumerate() {
            self.current[index] = clip.gain;
            self.step[index] = 0.0;
            self.remaining[index] = 0;
        }
        for index in snap.clips.len()..self.current.len() {
            self.remaining[index] = 0;
        }
    }

    /// 推进一帧并返回本帧实际使用的增益。
    ///
    /// 【中途换目标的语义】斜坡进行中（remaining > 0）来的新目标**不打断**当前段：
    /// 先走完手头这段 5ms（落到旧目标），下一帧再从那里对新目标起一段。于是目标
    /// 变化的生效延迟最多一段 5ms —— 拖动试听下不可闻；remaining 跨块保留，总时长
    /// 不会因为分块而被拉长。
    #[inline]
    fn gain_at(&mut self, index: usize, target: f32, sample_rate: u32) -> f32 {
        if !self.enabled || index >= self.current.len() {
            return target;
        }
        if self.remaining[index] == 0 {
            let current = self.current[index];
            if target == current {
                return target;
            }
            let frames = ms_to_frames(LIVE_GAIN_RAMP_MS, sample_rate).min(u16::MAX as usize);
            self.remaining[index] = frames.max(1) as u16;
            self.step[index] = (target - current) / frames.max(1) as f32;
        }
        self.current[index] += self.step[index];
        self.remaining[index] = self.remaining[index].saturating_sub(1);
        if self.remaining[index] == 0 {
            self.current[index] = target;
        }
        self.current[index]
    }
}

#[cfg(test)]
pub(crate) fn mix_snapshot_clips_into_scratch(
    frames: usize,
    snap: &EngineSnapshot,
    pos0: u64,
    pos1: u64,
    scratch: &mut [f32],
    meter: Option<&mut TrackMeterScratch>,
) {
    mix_snapshot_clips_into_scratch_with_live(frames, snap, pos0, pos1, scratch, meter, None);
}

fn mix_snapshot_clips_into_scratch_with_live(
    _frames: usize,
    snap: &EngineSnapshot,
    pos0: u64,
    pos1: u64,
    scratch: &mut [f32],
    meter: Option<&mut TrackMeterScratch>,
    live: Option<LiveGainPlayback<'_>>,
) {
    let (live_frame, mut live_ramp) = match live {
        Some(live) => (Some(live.frame), Some(live.ramp)),
        None => (None, None),
    };
    if let Some(ramp) = live_ramp.as_deref_mut() {
        ramp.prepare(snap);
    }
    let mut meter = meter;
    let has_meter = meter.is_some();

    for (clip_index, clip) in snap.clips.iter().enumerate() {
        let clip_start = clip.start_frame;
        let clip_end = clip.start_frame.saturating_add(clip.length_frames);
        if clip_end <= pos0 || clip_start >= pos1 {
            continue;
        }

        let overlap_start = clip_start.max(pos0);
        let overlap_end = clip_end.min(pos1);
        if overlap_end <= overlap_start {
            continue;
        }

        // Meter slot lookup happens once per clip (not per frame); it only
        // costs a few short string compares against snap.track_ids.
        let meter_slot = if has_meter {
            snap.track_ids.iter().position(|id| id == &clip.track_id)
        } else {
            None
        };
        if let (Some(m), Some(slot)) = (meter.as_deref_mut(), meter_slot) {
            if m.track_peaks.len() <= slot {
                m.track_peaks.resize(slot + 1, 0.0);
            }
        }

        let out_off = (overlap_start - pos0) as usize;
        let clip_off = overlap_start - clip_start;
        let mix_frames = (overlap_end - overlap_start) as usize;

        let live_gain_target = live_frame
            .and_then(|frame| frame.gains.get(clip_index))
            .copied()
            .filter(|gain| gain.is_finite())
            .unwrap_or(clip.gain);
        let live_dyn = live_frame
            .and_then(|frame| frame.dyn_curves.get(clip_index))
            .and_then(|curves| curves.as_deref());
        let live_volume = live_frame
            .and_then(|frame| frame.volume_curves.get(clip_index))
            .and_then(|curve| curve.as_deref());
        let live_fade = live_frame
            .and_then(|frame| frame.fades.get(clip_index))
            .and_then(|fade| fade.as_ref());

        // 淡出（端点锁定 + 内容耗尽收缩）：
        // - 端点锁定：N 帧区间的最后一帧（clip 末帧）进度恰为 1 → 增益精确
        //   0。旧公式 `1-remain/N` 让末帧进度停在 1-1/N，对“先慢后快”
        //   曲线（e<1）留下 (1/N)^e 级增益阶跃 → Click。
        // - 内容耗尽：深拉伸（播放速率 0.3~0.5）的 clip 被拉长到超出源窗口
        //   时，源内容会在淡出区之前/内部耗尽（sample_clip_pcm 返回 None）。
        //   若直接静音，会在增益还很大时硬切（与曲线形状无关）。处理：
        //   淡出区间收缩为 [E-N, L]（E=内容末端），内容末端之后按淡出增益
        //   保持末帧衰减 —— 全程无阶跃。
        let fade_in_frames = live_fade
            .map(|fade| fade.fade_in_frames)
            .unwrap_or(clip.fade_in_frames);
        let fade_out_frames = live_fade
            .map(|fade| fade.fade_out_frames)
            .unwrap_or(clip.fade_out_frames);
        let default_zone_start = clip.length_frames.saturating_sub(fade_out_frames);
        let content_end = clip_content_end_frame(clip);
        let fade_zone_start = match content_end {
            Some(end) if end < default_zone_start => end.saturating_sub(fade_out_frames),
            _ => default_zone_start,
        };
        // 淡化应用收口在内核 fade_curves::ClipFade（帧中心淡入、端点锁定淡出、
        // 内容耗尽收缩），与导出（mixdown.rs）逐位同源 —— "预览 ≠ 导出"那类漂移
        // 在这里结构上不可能再发生。逐帧不变的参数在循环外构造一次。
        let fade_in_lut = live_fade
            .and_then(|fade| fade.fade_in_lut.as_deref())
            .map(|lut| lut.as_slice())
            .or(clip.fade_in_lut.as_deref().map(|lut| lut.as_slice()));
        let fade_out_lut = live_fade
            .and_then(|fade| fade.fade_out_lut.as_deref())
            .map(|lut| lut.as_slice())
            .or(clip.fade_out_lut.as_deref().map(|lut| lut.as_slice()));
        let fade = hifishifter_kernel::fade_curves::ClipFade {
            fade_in_frames,
            fade_in_lut,
            fade_zone_start,
            fade_out_frames,
            fade_out_lut,
            clip_total_frames: clip.length_frames,
        };
        let mut last_l: f32 = 0.0;
        let mut last_r: f32 = 0.0;
        let mut has_last: bool = false;

        for f in 0..mix_frames {
            let local = clip_off + f as u64;

            let local_i64 = if local > i64::MAX as u64 {
                continue;
            } else {
                local as i64
            };
            let local_adj_i64 = local_i64.saturating_add(clip.local_src_offset_frames);
            if local_adj_i64 < 0 {
                continue;
            }
            let local_adj = local_adj_i64 as f64;

            let base_gain = match live_ramp.as_deref_mut() {
                Some(ramp) => ramp.gain_at(clip_index, live_gain_target, snap.sample_rate),
                None => live_gain_target,
            };
            let g = base_gain * fade.gain_at(local);
            if g == 0.0 {
                continue;
            }

            let oi = (out_off + f) * 2;
            let Some((l, r)) =
                sample_clip_pcm_with_live(clip, local, local_adj, live_dyn, live_volume)
            else {
                // 内容耗尽：淡出激活时保持末帧内容按淡出增益继续衰减（E
                // 处及其后增益从 ~1 平滑走到 0），杜绝“增益还很大时内容
                // 硬切”的 Click。淡出未激活时维持越界静音语义。
                // 【判据必须与 fade_zone_start 同源】两者都读**生效**淡出
                // （`fade_out_frames`，含实时拖拽覆盖）。此前这里读持久
                // `clip.fade_out_frames`，实时把淡出拖到 0 时会以满增益保持
                // 末帧（恒定偏移），实时拖出淡出而持久为 0 时会在增益高位
                // 硬切（Click）。
                if fade_out_frames > 0
                    && local >= fade_zone_start
                    && local < clip.length_frames
                    && has_last
                {
                    let mixed_l = last_l * g;
                    let mixed_r = last_r * g;
                    scratch[oi] += mixed_l;
                    scratch[oi + 1] += mixed_r;
                    if let (Some(m), Some(slot)) = (meter.as_deref_mut(), meter_slot) {
                        let peak = &mut m.track_peaks[slot];
                        let l_abs = mixed_l.abs();
                        let r_abs = mixed_r.abs();
                        if l_abs > *peak {
                            *peak = l_abs;
                        }
                        if r_abs > *peak {
                            *peak = r_abs;
                        }
                    }
                }
                continue;
            };
            last_l = l;
            last_r = r;
            has_last = true;
            let mixed_l = l * g;
            let mixed_r = r * g;
            scratch[oi] += mixed_l;
            scratch[oi + 1] += mixed_r;
            if let (Some(m), Some(slot)) = (meter.as_deref_mut(), meter_slot) {
                let peak = &mut m.track_peaks[slot];
                let l_abs = mixed_l.abs();
                let r_abs = mixed_r.abs();
                if l_abs > *peak {
                    *peak = l_abs;
                }
                if r_abs > *peak {
                    *peak = r_abs;
                }
            }
        }
    }
}

/// 估算 clip 内容末端（输出帧域，第一个"无内容"帧；deep-stretch 等造成
/// 内容不足时 < clip.length_frames）。`None` = 内容不会在此 clip 内耗尽
/// （repeat / Loop 回绕 / 内容覆盖整条 clip）。
fn clip_content_end_frame(clip: &EngineClip) -> Option<u64> {
    if clip.repeat {
        return None;
    }
    if clip.loop_anchor_frame.is_some() {
        return None;
    }
    if let Some(pcm) = clip.rendered_pcm.as_ref() {
        // 合成（pitch edit）clip：渲染缓冲即内容源。
        return Some((pcm.len() / 2) as u64);
    }
    let window = clip.src_end_frame.saturating_sub(clip.src_start_frame);
    if window == 0 {
        return Some(0);
    }
    let rate = if clip.playback_rate.is_finite() && clip.playback_rate > 0.0 {
        clip.playback_rate
    } else {
        1.0
    };
    // 映射：src_frame = round((local + offset) * rate)，内容为 src 域 [0, window)。
    // 首个越界帧 ≈ window/rate - offset（±1 帧误差由主循环 hold 兜底）。
    // offset 为负（前导静音，snapshot 的既有约定）时内容末端应后移 |offset|。
    let end = ((window as f64) / rate).floor() as u64;
    let offset = clip.local_src_offset_frames;
    Some(if offset >= 0 {
        end.saturating_sub(offset as u64)
    } else {
        end.saturating_add(offset.unsigned_abs())
    })
}

fn snapshot_has_pending_clip(snap: &EngineSnapshot, pos0: u64, pos1: u64) -> bool {
    snap.clips.iter().any(|clip| {
        // 0 增益是合法静音（试听可以从 0 拉起来），不得因为“未渲染”把
        // 传输层卡进 play_start_wait。真正需要等的是会出声的 clip。
        if clip.gain == 0.0 || !clip.needs_synthesis || clip.rendered_pcm.is_some() {
            return false;
        }
        let clip_end = clip.start_frame.saturating_add(clip.length_frames);
        clip.start_frame < pos1 && clip_end > pos0
    })
}

fn render_snapshot_window(
    frames: usize,
    snap: &EngineSnapshot,
    pos0: u64,
    pos1: u64,
    scratch: &mut Vec<f32>,
    meter: Option<&mut TrackMeterScratch>,
) -> bool {
    render_snapshot_window_with_live(frames, snap, pos0, pos1, scratch, meter, None)
}

fn render_snapshot_window_with_live(
    frames: usize,
    snap: &EngineSnapshot,
    pos0: u64,
    pos1: u64,
    scratch: &mut Vec<f32>,
    meter: Option<&mut TrackMeterScratch>,
    live: Option<LiveGainPlayback<'_>>,
) -> bool {
    if scratch.len() == frames * 2 {
        scratch.fill(0.0);
    } else {
        scratch.clear();
        scratch.resize(frames * 2, 0.0);
    }

    if snapshot_has_pending_clip(snap, pos0, pos1) {
        return false;
    }

    mix_snapshot_clips_into_scratch_with_live(
        frames,
        snap,
        pos0,
        pos1,
        scratch.as_mut_slice(),
        meter,
        live,
    );
    // 试听只叠加在实时播放混音上；导出/离线路径不经过本函数（二者直接读 PCM）。
    hifishifter_kernel::midi_preview::mix_into_interleaved(
        scratch.as_mut_slice(),
        &snap.midi_preview,
        pos0,
        pos1,
        snap.sample_rate,
    );
    true
}
fn blend_snapshot_windows_in_place(
    current_and_out: &mut [f32],
    from: &[f32],
    fade_remaining_frames: usize,
    fade_total_frames: usize,
) {
    let total = fade_total_frames.max(1);
    let already_blended = total.saturating_sub(fade_remaining_frames);
    let frames = (current_and_out.len() / 2).min(from.len() / 2);

    for frame in 0..frames {
        let t = ((already_blended + frame + 1).min(total) as f32) / total as f32;
        let from_gain = 1.0 - t;
        let to_gain = t;
        let base = frame * 2;
        // 在 current_and_out 内部完成读取与复写
        current_and_out[base] = from[base] * from_gain + current_and_out[base] * to_gain;
        current_and_out[base + 1] =
            from[base + 1] * from_gain + current_and_out[base + 1] * to_gain;
    }
}

/// 记住一个就绪块的尾部 `ramp_frames` 帧，供冻结时淡出收尾。
fn record_hold_tail(scratch: &[f32], hold: &mut Vec<f32>, ramp_frames: usize) {
    let frames = scratch.len() / 2;
    let n = frames.min(ramp_frames);
    hold.clear();
    hold.extend_from_slice(&scratch[(frames - n) * 2..]);
}

/// 冻结时把上一块的尾部按线性斜坡收到 0，写进本块（本块原本已清零）。
///
/// `hold` 比块短时，斜坡只覆盖开头部分，其余保持静音 —— 那正是想要的：
/// 淡出结束后就是静音。
fn apply_hold_tail_fade_out(scratch: &mut [f32], hold: &[f32], valid: bool) {
    if !valid {
        return;
    }
    let frames = scratch.len() / 2;
    let hold_frames = hold.len() / 2;
    let n = frames.min(hold_frames);
    if n == 0 {
        return;
    }
    // 取 `hold` 的**末尾** n 帧（最接近冻结时刻的内容）。
    let src_base = (hold_frames - n) * 2;
    for f in 0..n {
        let t = (f as f32 + 0.5) / n as f32;
        let g = 1.0 - t;
        let src = src_base + f * 2;
        scratch[f * 2] = hold[src] * g;
        scratch[f * 2 + 1] = hold[src + 1] * g;
    }
}

/// 冻结恢复后，按斜坡把本块从 0 拉到 1。
///
/// `done` 是此前已完成的帧数，`total` 是斜坡总长。返回更新后的 `done`。
fn apply_resume_fade_in(scratch: &mut [f32], done: usize, total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    let frames = scratch.len() / 2;
    let mut cursor = done;
    for f in 0..frames {
        let g = ((cursor + 1).min(total) as f32) / total as f32;
        scratch[f * 2] *= g;
        scratch[f * 2 + 1] *= g;
        cursor = cursor.saturating_add(1);
    }
    if cursor >= total {
        0
    } else {
        cursor
    }
}

fn advance_playback_position(
    frames: usize,
    is_playing: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
) {
    let pos0 = position_frames.load(Ordering::Relaxed);
    let new_pos = pos0.saturating_add(frames as u64);
    position_frames.store(new_pos, Ordering::Relaxed);

    let dur = duration_frames.load(Ordering::Relaxed);
    if dur > 0 && new_pos >= dur {
        is_playing.store(false, Ordering::Relaxed);
    }
}

/// Outcome of one callback block, consumed by the RT-side meter publish.
/// Blocks muted while waiting on a pending render carry zeroed peaks, so
/// publishing them keeps the meters at silence for the duration.
pub(crate) struct BlockRender {
    snapshot: Arc<EngineSnapshot>,
}

fn mix_into_scratch_stereo(
    frames: usize,
    snapshot: &Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &Arc<ArcSwap<LiveGainFrame>>,
    live_ramp: &mut LiveGainRampState,
    is_playing: &AtomicBool,
    play_start_wait: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
    scratch: &mut Vec<f32>,
    scratch_fade_from: &mut Vec<f32>,
    transition: &mut SnapshotTransitionState,
    meter: &mut TrackMeterScratch,
    bus: &TrackMeterBus,
    metro: &MetronomeRt,
    metro_voices: &mut MetronomeVoices,
) -> Option<BlockRender> {
    if scratch.len() == frames * 2 {
        scratch.fill(0.0);
    } else {
        scratch.clear();
        scratch.resize(frames * 2, 0.0);
    }

    // 【诊断期间必须静音】见 hifishifter_kernel::diagnostics_busy 的模块说明。
    //
    // 零已经在上面的 fill/resize 里写过，这里只补上位置推进 —— **不停钟**：播放头
    // 照常走，用户看到的是"没有声音"而不是"卡住了"。推进必须走同一条
    // advance_playback_position，否则诊断结束后位置会跳。
    if hifishifter_kernel::diagnostics_busy::active() {
        if is_playing.load(Ordering::Relaxed) {
            advance_playback_position(frames, is_playing, position_frames, duration_frames);
        }
        return None;
    }

    if !is_playing.load(Ordering::Relaxed) {
        return None;
    }

    let snap = snapshot.load_full();
    let pos0 = position_frames.load(Ordering::Relaxed);
    let pos1 = pos0.saturating_add(frames as u64);

    let snap_ptr = Arc::as_ptr(&snap) as usize;
    let current_ptr = transition
        .current_snapshot
        .as_ref()
        .map(|current| Arc::as_ptr(current) as usize)
        .unwrap_or(0);
    if current_ptr != 0 && current_ptr != snap_ptr {
        transition.fade_from_snapshot = transition.current_snapshot.take();
        // 淡化长度按**时间**换算（见 `SNAPSHOT_XFADE_MS`），而不是固定帧数：
        // 固定 256 帧在不同设备采样率下时长不同，且在 48k 下更短。
        transition.fade_total_frames = ms_to_frames(SNAPSHOT_XFADE_MS, snap.sample_rate);
        transition.fade_remaining_frames = transition.fade_total_frames;
    }
    transition.current_snapshot = Some(snap.clone());

    meter.reset(snap.track_ids.len());
    // 试听帧只在它引用的快照仍是当前快照时生效。Arc::ptr_eq 比“按 id 查表”
    // 便宜，而且天然阻止旧手势的帧套到换代后的新快照上。
    let live_frame = live_gain.load_full();
    let live = if Arc::ptr_eq(&live_frame.snapshot, &snap) {
        Some(LiveGainPlayback {
            frame: &live_frame,
            ramp: live_ramp,
        })
    } else {
        None
    };
    let current_ready = render_snapshot_window_with_live(
        frames,
        &snap,
        pos0,
        pos1,
        scratch,
        Some(&mut *meter),
        live,
    );

    // ── 原地等待渲染（Case A + Case B 统一）──────────────────────────────
    // 引擎快照是唯一真相，本回调是其**纯函数**：
    //   - 窗口未就绪（覆盖该位置的 Clip 尚在渲染）→ 冻结：保持 is_playing、
    //     不推进位置、静音输出，并丢弃 xfade 来源，等待期间绝不播放编辑前的
    //     陈旧内容；
    //   - 窗口就绪 → 正常推进并出声。
    // 因此等待的解除无需任何主动信号：渲染线程把结果发布给引擎
    // （`RenderedClipsChanged`）→ worker 换入新快照 → 本判定在下一个音频块
    // 自动通过，播放随之开始/继续 —— 既等价于"关闭后台预渲染时先渲染完再
    // 起播"，又无需阻塞、无需用户手动重按播放。
    if !current_ready {
        play_start_wait.store(true, Ordering::Relaxed);
        transition.fade_from_snapshot = None;
        transition.fade_remaining_frames = 0;
        // 【绝不硬切到数字静音】`scratch` 此刻已是全零（未就绪窗口不会混音），
        // 直接返回就是一次满幅跳变 → 爆音。这里把**上一块已播出的尾部**按
        // 5ms 斜坡收到 0 再返回；恢复出声时由 `apply_resume_fade_in` 对称淡入。
        //
        // 【这不是"播放陈旧内容"】只重放刚播过的那几毫秒并把它收到 0，是标准的
        // "停止去咔哒"手法：位置不推进，也绝不使用编辑前的旧快照 —— 那才是本
        // 分支注释所禁止的事。
        let ramp = ms_to_frames(WAIT_RAMP_MS, snap.sample_rate);
        apply_hold_tail_fade_out(scratch, &transition.hold_tail, transition.hold_valid);
        transition.hold_valid = false;
        transition.resume_total_frames = ramp;
        transition.resume_done_frames = 0;
        // stderr I/O must stay off the RT thread: report via the meter thread
        // (diagnostics only — the resume is driven by the render threads).
        bus.transport_wait_pos.store(pos0, Ordering::Relaxed);
        bus.pending_pos.store(pos0, Ordering::Relaxed);
        return Some(BlockRender { snapshot: snap });
    }
    play_start_wait.store(false, Ordering::Relaxed);

    // 到达此处 current_ready 必为 true（未就绪窗口已在上方冻结早退）。
    // 旧实现"fade-from 快照就绪而当前快照未就绪时播陈旧内容推进"的分支随
    // 无条件冻结的引入而不可达，已删除：等待期间绝不播放编辑前的陈旧内容。

    if let Some(from_snapshot) = transition.fade_from_snapshot.as_ref() {
        let from_ready =
            render_snapshot_window(frames, from_snapshot, pos0, pos1, scratch_fade_from, None);
        if from_ready && transition.fade_remaining_frames > 0 {
            // 直接就地混合，删掉极其耗时的 scratch.clone()
            blend_snapshot_windows_in_place(
                scratch.as_mut_slice(),
                scratch_fade_from.as_slice(),
                transition.fade_remaining_frames,
                transition.fade_total_frames,
            );
            transition.fade_remaining_frames =
                transition.fade_remaining_frames.saturating_sub(frames);
        }
        if !from_ready || transition.fade_remaining_frames == 0 {
            // fade-from 未就绪（陈旧内容绝不参与出声）或交叉淡化已完成：
            // 结束过渡，后续块按当前快照推进。
            transition.fade_from_snapshot = None;
            transition.fade_remaining_frames = 0;
        }
    }

    // 冻结恢复后的淡入：必须**在**交叉淡化之后，否则会被淡化重新拉回非零电平。
    if transition.resume_total_frames > 0 {
        let done = apply_resume_fade_in(
            scratch.as_mut_slice(),
            transition.resume_done_frames,
            transition.resume_total_frames,
        );
        transition.resume_done_frames = done;
        if done == 0 {
            // 斜坡走完：清掉总长，否则下一个块会从 0 再淡入一次。
            transition.resume_total_frames = 0;
        }
    }

    // 节拍器与实际出声的块同步叠加：未播放 / 冻结等待的静音块已在上方早退，
    // 到达此处必然出声。
    metro_voices.mix(scratch, metro, pos0, pos1, snap.sample_rate);

    // 记住本块尾部，供下一次冻结时淡出收尾。
    record_hold_tail(
        scratch.as_slice(),
        &mut transition.hold_tail,
        ms_to_frames(WAIT_RAMP_MS, snap.sample_rate),
    );
    transition.hold_valid = true;

    // 写出前的最后一道防线：净化 NaN / ±Inf 并夹到 [-1,1]。
    //
    // 【为什么必须在这里】`clamp11` 用的是 `f32::clamp`，遇 NaN 返回 NaN
    // （不 panic、也不净化）。实时输出路径上只要有一个 NaN 泄漏到设备缓冲，
    // 就是一次满量程爆音；声码器的 STFT/ISTFT 与 ONNX 推理都存在产生 NaN 的
    // 路径。放在混音之后、节拍器之后，覆盖全部三种输出格式（f32/i16/u16）。
    hifishifter_kernel::seam::sanitize_finite_in_place(scratch.as_mut_slice());

    advance_playback_position(frames, is_playing, position_frames, duration_frames);
    Some(BlockRender { snapshot: snap })
}

pub(crate) fn render_callback_f32(
    data: &mut [f32],
    out_channels: usize,
    snapshot: &Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &Arc<ArcSwap<LiveGainFrame>>,
    live_ramp: &mut LiveGainRampState,
    is_playing: &AtomicBool,
    play_start_wait: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
    scratch: &mut Vec<f32>,
    scratch_fade_from: &mut Vec<f32>,
    transition: &mut SnapshotTransitionState,
    meter_scratch: &mut TrackMeterScratch,
    meter_bus: &TrackMeterBus,
    metro: &MetronomeRt,
    metro_voices: &mut MetronomeVoices,
) {
    let frames = if out_channels == 0 {
        0
    } else {
        data.len() / out_channels
    };
    if frames == 0 {
        return;
    }

    let was_playing = is_playing.load(Ordering::Relaxed);
    if !was_playing {
        data.fill(0.0);
        return;
    }

    let block = mix_into_scratch_stereo(
        frames,
        snapshot,
        live_gain,
        live_ramp,
        is_playing,
        play_start_wait,
        position_frames,
        duration_frames,
        scratch,
        scratch_fade_from,
        transition,
        &mut *meter_scratch,
        meter_bus,
        metro,
        metro_voices,
    );
    if let Some(block) = block.as_ref() {
        // Publish per-track peaks so meters always mirror the output. The
        // peaks were zeroed by reset() inside mix_into_scratch_stereo before
        // mixing, so a block muted while waiting on a pending render
        // publishes zeros here — do NOT reset again or real peaks are lost.
        meter_bus.publish_block(&meter_scratch.track_peaks, block.snapshot.track_ids.len());
    }

    for f in 0..frames {
        let l = clamp11(scratch[f * 2]);
        let r = clamp11(scratch[f * 2 + 1]);
        if out_channels == 1 {
            data[f] = (l + r) * 0.5;
        } else {
            let base = f * out_channels;
            data[base] = l;
            data[base + 1] = r;
            for ch in 2..out_channels {
                data[base + ch] = 0.0;
            }
        }
    }
}

pub(crate) fn render_callback_i16(
    data: &mut [i16],
    out_channels: usize,
    snapshot: &Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &Arc<ArcSwap<LiveGainFrame>>,
    live_ramp: &mut LiveGainRampState,
    is_playing: &AtomicBool,
    play_start_wait: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
    scratch: &mut Vec<f32>,
    scratch_fade_from: &mut Vec<f32>,
    transition: &mut SnapshotTransitionState,
    meter_scratch: &mut TrackMeterScratch,
    meter_bus: &TrackMeterBus,
    metro: &MetronomeRt,
    metro_voices: &mut MetronomeVoices,
) {
    let frames = if out_channels == 0 {
        0
    } else {
        data.len() / out_channels
    };
    if frames == 0 {
        return;
    }

    if !is_playing.load(Ordering::Relaxed) {
        data.fill(0);
        return;
    }

    let block = mix_into_scratch_stereo(
        frames,
        snapshot,
        live_gain,
        live_ramp,
        is_playing,
        play_start_wait,
        position_frames,
        duration_frames,
        scratch,
        scratch_fade_from,
        transition,
        &mut *meter_scratch,
        meter_bus,
        metro,
        metro_voices,
    );
    if let Some(block) = block.as_ref() {
        // Publish per-track peaks so meters always mirror the output. The
        // peaks were zeroed by reset() inside mix_into_scratch_stereo before
        // mixing, so a block muted while waiting on a pending render
        // publishes zeros here — do NOT reset again or real peaks are lost.
        meter_bus.publish_block(&meter_scratch.track_peaks, block.snapshot.track_ids.len());
    }

    for f in 0..frames {
        let l = clamp11(scratch[f * 2]);
        let r = clamp11(scratch[f * 2 + 1]);
        if out_channels == 1 {
            let v = clamp11((l + r) * 0.5);
            data[f] = (v * i16::MAX as f32).round() as i16;
        } else {
            let base = f * out_channels;
            data[base] = (l * i16::MAX as f32).round() as i16;
            data[base + 1] = (r * i16::MAX as f32).round() as i16;
            for ch in 2..out_channels {
                data[base + ch] = 0;
            }
        }
    }
}

pub(crate) fn render_callback_u16(
    data: &mut [u16],
    out_channels: usize,
    snapshot: &Arc<ArcSwap<EngineSnapshot>>,
    live_gain: &Arc<ArcSwap<LiveGainFrame>>,
    live_ramp: &mut LiveGainRampState,
    is_playing: &AtomicBool,
    play_start_wait: &AtomicBool,
    position_frames: &AtomicU64,
    duration_frames: &AtomicU64,
    scratch: &mut Vec<f32>,
    scratch_fade_from: &mut Vec<f32>,
    transition: &mut SnapshotTransitionState,
    meter_scratch: &mut TrackMeterScratch,
    meter_bus: &TrackMeterBus,
    metro: &MetronomeRt,
    metro_voices: &mut MetronomeVoices,
) {
    let frames = if out_channels == 0 {
        0
    } else {
        data.len() / out_channels
    };
    if frames == 0 {
        return;
    }

    if !is_playing.load(Ordering::Relaxed) {
        // 与正常静音路径同一常量（32768）：panic 恢复路径若用 u16::MAX/2
        // （=32767）会在切换瞬间产生 1 LSB 的可闻阶跃。
        data.fill(U16_SILENCE);
        return;
    }

    let block = mix_into_scratch_stereo(
        frames,
        snapshot,
        live_gain,
        live_ramp,
        is_playing,
        play_start_wait,
        position_frames,
        duration_frames,
        scratch,
        scratch_fade_from,
        transition,
        &mut *meter_scratch,
        meter_bus,
        metro,
        metro_voices,
    );
    if let Some(block) = block.as_ref() {
        // Publish per-track peaks so meters always mirror the output. The
        // peaks were zeroed by reset() inside mix_into_scratch_stereo before
        // mixing, so a block muted while waiting on a pending render
        // publishes zeros here — do NOT reset again or real peaks are lost.
        meter_bus.publish_block(&meter_scratch.track_peaks, block.snapshot.track_ids.len());
    }

    for f in 0..frames {
        let l = clamp11(scratch[f * 2]);
        let r = clamp11(scratch[f * 2 + 1]);
        if out_channels == 1 {
            let v = clamp11((l + r) * 0.5);
            data[f] = f32_to_u16(v);
        } else {
            let base = f * out_channels;
            data[base] = f32_to_u16(l);
            data[base + 1] = f32_to_u16(r);
            for ch in 2..out_channels {
                data[base + ch] = U16_SILENCE;
            }
        }
    }
}

#[cfg(test)]
mod tests;
