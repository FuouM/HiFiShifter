//! Take 级声道模式与统一的"源条件化"（source conditioning）实现。
//!
//! 声道模式是 **Take 级**属性，数值对齐 REAPER 的 `CHANMODE` 字段
//! （ReaTeam/Doc《State Chunk Definitions》）：
//! `0 = normal, 1 = reverse stereo, 2 = mono (downmix), 3 = mono (left), 4 = mono (right)`。
//!
//! 全工程只有本模块定义声道模式的可听效果；离线混音（mixdown）、离线单
//! clip 渲染（playback）与实时引擎共享同一套语义，禁止在别处复刻折算逻辑。

/// Take 级声道模式。磁盘/IPC 上以 `i32`（`raw()` / [`TakeChannelMode::from_raw`]）传输，
/// 数值即 REAPER `CHANMODE`，导入导出免转换。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TakeChannelMode {
    /// 双声道/按源：mono 源复制为 L/R；stereo 源原样。
    Normal = 0,
    /// 交换左右（REAPER "reverse stereo"）；对 mono 源为无操作。
    Swap = 1,
    /// 混合为单声道：(L+R)×0.5 复制到双声道。
    MonoMix = 2,
    /// 仅左声道（复制到双声道）。
    MonoLeft = 3,
    /// 仅右声道（复制到双声道）。
    MonoRight = 4,
}

impl TakeChannelMode {
    pub const ALL: [TakeChannelMode; 5] = [
        TakeChannelMode::Normal,
        TakeChannelMode::Swap,
        TakeChannelMode::MonoMix,
        TakeChannelMode::MonoLeft,
        TakeChannelMode::MonoRight,
    ];

    /// 工程文件 / IPC 的原始 i32 → 模式；越界/未知值一律回落 Normal
    /// （与 `gain` 等字段的"normalize 兜底"策略一致）。
    pub fn from_raw(v: i32) -> Self {
        match v {
            1 => TakeChannelMode::Swap,
            2 => TakeChannelMode::MonoMix,
            3 => TakeChannelMode::MonoLeft,
            4 => TakeChannelMode::MonoRight,
            _ => TakeChannelMode::Normal,
        }
    }

    /// 传输用的原始 i32。
    pub fn raw(self) -> i32 {
        self as i32
    }

    /// 规范化工程文件中可能越界的原始值（加载/合并边界调用）。
    pub fn normalize_raw(v: i32) -> i32 {
        TakeChannelMode::from_raw(v).raw()
    }

    /// REAPER `CHANMODE` 原始值 → 本工程模式（导入路径专用）。
    ///
    /// ≥5 的编码是 REAPER 对多声道源的单声道/立体声对选择，本工程仅消费
    /// 前两声道，无法保真还原，按如下规则降级：
    /// - `5..=66` = Mono(ch 3..64)（ch = v − 2）→ MonoMix；
    /// - `131..=194` = Mono(ch 65..128)（ch = v − 66）→ MonoMix；
    /// - `67..=130` / `195..=257` = 立体声对 (c, c+1)，其中 (1,2) 精确对应
    ///   Normal，其余声道对同样落回 Normal（前两声道策略下最近似的选择）。
    pub fn from_reaper_chanmode(v: i32) -> Self {
        match v {
            0..=4 => TakeChannelMode::from_raw(v),
            5..=66 => TakeChannelMode::from_mono_channel(v - 2),
            131..=194 => TakeChannelMode::from_mono_channel(v - 66),
            // 立体声对段（含 (1,2) 本身）：统一取前两声道。
            67..=257 => TakeChannelMode::Normal,
            _ => TakeChannelMode::Normal,
        }
    }

    fn from_mono_channel(channel: i32) -> Self {
        match channel {
            1 => TakeChannelMode::MonoLeft,
            2 => TakeChannelMode::MonoRight,
            _ => TakeChannelMode::MonoMix,
        }
    }

    /// 本工程 `channel_mode` 原始值 → REAPER `CHANMODE`（导出路径专用）。
    /// 标准五模式一一对应；降级过的导入值无法还原为原始 ≥5 编码，属预期。
    pub fn to_reaper_chanmode(v: i32) -> i32 {
        TakeChannelMode::from_raw(v).raw()
    }
}

/// 波形/徽章/导出推断使用的"有效声道数"：模式折叠为单声道时为 1，
/// 否则取源声道数（>2 视为 2）。
pub fn effective_channels(source_channels: u16, mode: TakeChannelMode) -> u16 {
    match mode {
        TakeChannelMode::MonoMix | TakeChannelMode::MonoLeft | TakeChannelMode::MonoRight => 1,
        _ => source_channels.clamp(1, 2),
    }
}

/// 把任意声道数的交错 PCM 按声道模式条件化为**固定双声道交错** PCM。
///
/// 这是全工程唯一的声道折算实现：
/// - mono 源：所有模式都复制为 L/R（Swap 等对 mono 无操作语义）；
/// - stereo/多声道源：Normal 取前两声道原样，Swap 交换前两声道，
///   MonoLeft/MonoRight 取对应单平面复制，MonoMix 取 (ch1+ch2)×0.5。
///
/// 与重采样/反转/循环平铺逐样本可交换，调用方统一放在
/// "重采样 + 反转之后、formant/拉伸/合成之前"。
pub fn condition_take_channels(
    interleaved: &[f32],
    in_channels: u16,
    mode: TakeChannelMode,
) -> Vec<f32> {
    let in_channels = in_channels.max(1) as usize;
    let frames = interleaved.len() / in_channels;
    let mut out = Vec::with_capacity(frames * 2);
    let x = interleaved;

    if in_channels == 1 {
        // mono 源：任何模式下有效内容都是同一个采样，复制为双声道。
        for &s in x {
            out.push(s);
            out.push(s);
        }
        return out;
    }

    for f in 0..frames {
        let l = x[f * in_channels];
        let r = x[f * in_channels + 1];
        match mode {
            TakeChannelMode::Normal => {
                out.push(l);
                out.push(r);
            }
            TakeChannelMode::Swap => {
                out.push(r);
                out.push(l);
            }
            TakeChannelMode::MonoMix => {
                let v = (l + r) * 0.5;
                out.push(v);
                out.push(v);
            }
            TakeChannelMode::MonoLeft => {
                out.push(l);
                out.push(l);
            }
            TakeChannelMode::MonoRight => {
                out.push(r);
                out.push(r);
            }
        }
    }
    out
}

/// 声道模式条件化后的**有效单声道**信号（音高分析等单声道消费者专用，
/// 避免先条件化成 stereo 再均值下混的重复劳动）：
/// - mono 源 → 原采样；
/// - MonoLeft / MonoRight → 对应平面；
/// - MonoMix → (ch1+ch2)×0.5；
/// - Normal / Swap（stereo）→ (ch1+ch2)×0.5（Swap 的均值与 Normal 相同）。
// 【为何显式保留】活的音高分析路径**不**按声道模式条件化，只取声道均值（见
// `streaming_pitch` 的降混），因此本函数当前没有生产调用者。但它是声道模式
// 语义（MonoLeft 取 L、MonoRight 取 R、其余取均值）的唯一权威实现，与
// `effective_channels` / `condition_take_channels` 同属一组，且有单元测试覆盖。
// 删掉它等于丢掉这层语义，所以标注为有意保留，而不是留下一个会误导的无用函数。
pub fn effective_mono(interleaved: &[f32], in_channels: u16, mode: TakeChannelMode) -> Vec<f32> {
    let in_channels = in_channels.max(1) as usize;
    let frames = interleaved.len() / in_channels;
    let mut out = Vec::with_capacity(frames);
    let x = interleaved;

    if in_channels == 1 {
        out.extend_from_slice(x);
        return out;
    }

    match mode {
        TakeChannelMode::MonoLeft => {
            for f in 0..frames {
                out.push(x[f * in_channels]);
            }
        }
        TakeChannelMode::MonoRight => {
            for f in 0..frames {
                out.push(x[f * in_channels + 1]);
            }
        }
        _ => {
            for f in 0..frames {
                out.push((x[f * in_channels] + x[f * in_channels + 1]) * 0.5);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
