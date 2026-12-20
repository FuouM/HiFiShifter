//! 外部剪贴板锚点 → 一次区间写入的规划。
//!
//! 【为什么需要一个规划层】VocalShifter 剪贴板是**离散锚点**（每个采样点一行），
//! 而参数权威的唯一写入口是**连续区间 + present 位图**（见 ParamAuthority::write_range）。
//! 把"锚点 + 选区 + 补帧"翻译成"哪一帧写什么"的规则如果由每个调用方各写一遍，
//! 就会出现"App 粘出来是连续的、插件粘出来是锯齿的"这种只在用户那里才看得见的差异。
//!
//! 本模块只做纯计算，不碰时间线、不碰宿主，因此两端可以共用同一份语义，
//! 也可以用最直接的方式把每一条契约钉成测试。

use super::ParamSelectionWindow;
use std::collections::BTreeMap;

/// 一个锚点：时间（源域秒）+ 目标值 + 是否被用户禁用（禁用 = 恢复原值）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PastePoint {
    pub time_sec: f64,
    pub value: f32,
    pub disabled: bool,
}

/// 一次粘贴要写入的帧窗口。
///
/// values/present 等长，且从 start_frame 开始连续；present=false 的帧表示
/// "回到基线（原始值）"，不是"写 0"。
#[derive(Debug, Clone, PartialEq)]
pub struct PastePlan {
    pub start_frame: usize,
    pub values: Vec<f32>,
    pub present: Vec<bool>,
    /// 落在锚点上的帧数（含被禁用的锚点：它们同样是一次有意的写入）。
    pub updated: usize,
    /// 由相邻启用锚点线性补出来的帧数。
    pub filled: usize,
}

impl PastePlan {
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// 把锚点映射成计划。
///
/// 语义（与 App 的 VocalShifter 粘贴逐条对齐）：
/// 1. 选区存在时，剪贴板最小时间对齐到**首段起点**；
/// 2. 多选区时只写落在任一段内的帧，**断层保持原值**；
/// 3. disabled 点恢复原值（present=false）；
/// 4. 相邻 enabled 锚点之间线性补帧，且不跨断层补帧；
/// 5. 同一帧有多个锚点时，后一个点胜（文件顺序即时间顺序）。
pub fn plan_paste(
    points: &[PastePoint],
    frame_period_ms: f64,
    window: &ParamSelectionWindow,
    max_frames: usize,
) -> PastePlan {
    let empty = PastePlan {
        start_frame: 0,
        values: Vec::new(),
        present: Vec::new(),
        updated: 0,
        filled: 0,
    };
    if !frame_period_ms.is_finite() || frame_period_ms <= 0.0 || max_frames == 0 {
        return empty;
    }

    // 偏移基准：剪贴板里最早的可读时间 → 选区首段起点。
    let min_time = points
        .iter()
        .filter(|point| point.time_sec.is_finite() && point.time_sec >= 0.0)
        .map(|point| point.time_sec)
        .fold(f64::MAX, f64::min);
    let origin = window.origin().unwrap_or(0) as isize;
    let offset_frames = if min_time < f64::MAX {
        let raw = (min_time * 1000.0) / frame_period_ms;
        if raw.is_finite() && raw >= 0.0 && raw <= isize::MAX as f64 {
            origin.saturating_sub(raw.round() as isize)
        } else {
            origin
        }
    } else {
        origin
    };

    // 同一帧保留最后一个锚点；BTreeMap 同时给出有序遍历。
    let mut anchors: BTreeMap<usize, (bool, f32)> = BTreeMap::new();
    for point in points {
        if !point.time_sec.is_finite() || point.time_sec < 0.0 {
            continue;
        }
        let idx_f = (point.time_sec * 1000.0) / frame_period_ms;
        if !idx_f.is_finite() || idx_f < 0.0 {
            continue;
        }
        let Some(idx) = (idx_f.round() as isize)
            .checked_add(offset_frames)
            .and_then(|index| usize::try_from(index).ok())
        else {
            continue;
        };
        if idx >= max_frames || !window.allows(idx) {
            continue;
        }
        anchors.insert(idx, (point.disabled, point.value));
    }
    if anchors.is_empty() {
        return empty;
    }

    let start = *anchors.keys().next().unwrap();
    let end = *anchors.keys().next_back().unwrap();
    let mut values = vec![0.0f32; end - start + 1];
    let mut present = vec![false; end - start + 1];
    let mut updated = 0usize;
    for (index, (disabled, value)) in &anchors {
        let slot = index - start;
        values[slot] = *value;
        present[slot] = !*disabled;
        updated += 1;
    }

    let mut filled = 0usize;
    let ordered: Vec<(usize, bool, f32)> = anchors
        .iter()
        .map(|(index, (disabled, value))| (*index, *disabled, *value))
        .collect();
    for pair in ordered.windows(2) {
        let (left_index, left_disabled, left_value) = pair[0];
        let (right_index, right_disabled, right_value) = pair[1];
        if left_disabled || right_disabled || right_index <= left_index + 1 {
            continue;
        }
        if !(left_value.is_finite()
            && right_value.is_finite()
            && left_value > 0.0
            && right_value > 0.0)
        {
            continue;
        }
        let span = (right_index - left_index) as f32;
        for index in (left_index + 1)..right_index {
            if !window.allows(index) {
                continue;
            }
            let t = (index - left_index) as f32 / span;
            values[index - start] = left_value + (right_value - left_value) * t;
            present[index - start] = true;
            filled += 1;
        }
    }

    PastePlan {
        start_frame: start,
        values,
        present,
        updated,
        filled,
    }
}

#[cfg(test)]
mod tests;
