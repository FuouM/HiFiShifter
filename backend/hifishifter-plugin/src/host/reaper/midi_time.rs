//! 宿主 MIDI take 的时基：源域秒 ↔ 工程域秒的唯一换算处。
//!
//! # 为什么需要一个类型
//!
//! 此前 `encode_events` 把 `MIDI_PPQFromProjTime` 的结果再乘一个硬编码的 PPQ
//! 字面量，`parse_expression` 又把 `MIDI_GetAllEvts` 的 tick 除同一个字面量 ——
//! 两个方向都错，而错误只在"导入的 480 PPQ 文件"上出现：宿主 API 全部按
//! **这条 take 自己的 PPQ** 工作，那个字面量只是 REAPER 新建 MIDI item 的默认
//! 值，被误当成了协议常量。真实工程的取证是确定性的：改一个音符之后，每个 tick
//! 都被乘了同一个倍数（240 → 230,400）。把三个坐标写进一个类型之后，"哪个方向
//! 该乘、哪个方向该除"不再是每个调用点的自由。
//!
//! # 为什么速率保留符号
//!
//! REAPER 用负 `D_PLAYRATE` 表达倒放。源域公式
//! `source = source_start + (project - start) × rate` 在 `rate < 0` 时正好是
//! "工程越往后、源越往前"，与宿主的方向语义一致；取幅值会让倒放 take 的读回
//! 整体镜像。写回不处理倒放（编辑器在倒放 take 上只读），但同一个公式在两个
//! 方向上都成立，因此不需要第二个字段。
//!
//! # 为什么不读 `HASDATA` 的 PPQ 再换算
//!
//! 五个宿主 API（`MIDI_GetNote` / `MIDI_GetAllEvts` / `MIDI_SetAllEvts` /
//! `MIDI_GetProjTimeFromPPQPos` / `MIDI_PPQFromProjTime`）**已经**按 take 的 PPQ
//! 工作。再读一次 PPQ 只是把一个已经正确的坐标再乘一遍，并把"协议常量"换成
//! "每条 take 的常量"——错误面更大。

use crate::host::geometry::HostClipGeometry;

/// 速率的下界判据。
///
/// `D_PLAYRATE` 为 0 或非有限时按 1.0 处理：这是安全默认，不是错误 ——
/// 与 `loop_source` / `reversed` 读不出来时的处置同一条纪律（降级不阻断）。
const MIN_RATE: f64 = 1e-6;

/// 速率的唯一判据：0 / 非有限 / 过小 → 1.0。
///
/// 【为什么是函数而不是两处 `if`】"哪个速率可以参与除法"与"哪个速率算倒放"
/// 是同一件事；写成两处 `if` 之后，下一次改动只会改到其中一处。
fn normalised_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate.abs() > MIN_RATE {
        rate
    } else {
        1.0
    }
}

/// 一条宿主 MIDI take 的时基：源域秒 ↔ 工程域秒。
///
/// 三个字段就是全部输入：item 的工程位置、take 的源起点、播放速率。
/// 派生量（tick）由宿主 API 在调用点换算，本类型只做算术 ——
/// 这样它可以在没有宿主的情况下被单测覆盖。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HostMidiTimeMap {
    /// item 在工程域的位置（秒）。
    start_sec: f64,
    /// take 的源起点（`D_STARTOFFS`，秒）。
    source_start_sec: f64,
    /// 播放速率（`D_PLAYRATE` 带符号；负值 = 倒放）。
    rate: f64,
}

impl HostMidiTimeMap {
    /// 新建 item 的时基：源域与工程域同起点、速率 1。
    ///
    /// 新建 item 还没有 `D_STARTOFFS` / `D_PLAYRATE`，把它们写成 0 / 1 不是
    /// "假设"，而是 creation 的初始条件（`create_midi_item` 随后写入的
    /// `D_POSITION` 就是这里的 `start_sec`）。
    pub(crate) fn for_new_item(start_sec: f64) -> Self {
        Self {
            start_sec,
            source_start_sec: 0.0,
            rate: 1.0,
        }
    }

    /// 已有 take 的时基。
    ///
    /// 【为什么 0 / 非有限速率退化成 1.0 而不是报错】几何分类已经拒绝过
    /// `D_PLAYRATE == 0`（`geometry_for_take`），走到这里的一定是合法值；
    /// 但仍留一条降级：写回路径不该因为一个读坏的速率把整条编辑丢掉。
    pub(crate) fn for_take(geometry: &HostClipGeometry) -> Self {
        Self {
            start_sec: geometry.start_sec,
            source_start_sec: geometry.source_start_sec,
            rate: normalised_rate(geometry.play_rate_signed),
        }
    }

    /// 源域秒 → 工程域秒。
    pub(crate) fn project_sec(&self, source_sec: f64) -> f64 {
        self.start_sec + (source_sec - self.source_start_sec) / self.rate
    }

    /// 工程域秒 → 源域秒。
    pub(crate) fn source_sec(&self, project_sec: f64) -> f64 {
        self.source_start_sec + (project_sec - self.start_sec) * self.rate
    }
}

#[cfg(test)]
mod tests;
