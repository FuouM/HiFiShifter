//! `TimelineState` 的 **MIDI 编辑命令层**。
//!
//! 纯编辑原语在 [`crate::midi_edit`]；这里负责“找到哪条 Take、应用 patch、
//! 写回 active 投影与旧镜像、返回新快照”。独立 App 与插件命令层都调用这一层，
//! 于是“编辑 MIDI”在两个形态里是同一条数据路径。

use super::model::*;
use crate::midi_edit::{apply_patch, MidiEditPatch};
use crate::midi_import::MidiNoteEvent;
use crate::midi_take::{
    ExpressionRoundTrip, MidiExpressionEvent, MidiTakeData, PitchSourceOptions, PitchSourceState,
};
use serde::{Deserialize, Serialize};

/// 设置音高来源的一次请求（I20）。
///
/// 【为什么"来源"与"只让哪几枚参与"在同一条命令里】用户按一次菜单项，撤销也
/// 应当只有一步。拆成两条 IPC 就会得到两个撤销步，而中间态是"来源已开、其余
/// 音符还没静音" —— 那一刻派生线是整条 take 的，不是用户选的那几枚。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PitchSourceUpdate {
    /// 开关的补丁；`None` = 不改开关。
    ///
    /// 【为什么开关与规则要分开传】关掉来源只应翻这一位，规则必须原样留下。
    /// 合成一个可空字段时，"关掉"与"忘掉规则"是同一次写入 —— 重开就只能重新猜。
    #[serde(default)]
    pub enabled: Option<bool>,
    /// 规则的补丁；`None` = 不改规则。
    #[serde(default)]
    pub options: Option<PitchSourceOptions>,
    /// `Some(indices)` ⇒ 只让这些音符参与派生，其余静音。
    #[serde(default)]
    pub keep_indices: Option<Vec<usize>>,
    /// 内容哈希 CAS：菜单打开之后内容被改过就拒绝，绝不按旧下标静音错音符。
    #[serde(default)]
    pub expected_content_hash: Option<String>,
}

/// 空编辑器**第一次写入**时随创建命令一起交给内核的内容。
///
/// 【为什么不是"先建片段、再写内容"】那是把**一个**用户动作拆成两个命令，于是
/// 操作记录里出现两条：「新建片段」+「编辑 MIDI 数据」。而用户只做了一个动作 ——
/// 画下第一枚音符。物化是**实现细节**，它不该出现在撤销栈里。
///
/// 把内容放进创建命令之后，"建片段"与"写第一笔内容"是同一次状态变更，只经过
/// **一个** `checkpoint_timeline`，因此只有一条撤销记录。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MidiTakeInit {
    pub notes: Vec<MidiNoteEvent>,
    pub expression: Vec<MidiExpressionEvent>,
}

/// 烘焙出的新片段放在哪里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BakeTarget {
    SameTrack,
    NewTrackAbove,
    #[default]
    NewTrackBelow,
}

/// 把音高来源**烘焙**成一条独立片段。
///
/// 【为什么要这个入口】派生线是内容的函数：改源音符它就会变。想把它固定下来
/// （例如当作另一条轨道的静态参考）就要物化一份。它不是默认路径 —— 默认是
/// "原地当来源"，因为那才是一份数据。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BakePitchSourceRequest {
    pub source_clip_id: String,
    #[serde(default)]
    pub take_id: Option<String>,
    #[serde(default)]
    pub target: BakeTarget,
    #[serde(default)]
    pub name: Option<String>,
    /// 内容哈希 CAS：对话框打开之后源被改过就拒绝（否则烘焙的是旧内容）。
    #[serde(default)]
    pub expected_content_hash: String,
}

/// 烘焙结果。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BakePitchSourceOutcome {
    pub created_clip_ids: Vec<String>,
    pub created_track_ids: Vec<String>,
    pub note_count: usize,
}

/// 「取自 MIDI 片段」的结果。
///
/// 【为什么把音符数带回来】这个动作的结果在画布之外（另一条片段的声音变了），
/// 而横幅只说明「现在取自谁」。读数气泡要写「已作为音高参考 · 12 枚音符」，
/// 那个 12 必须是这次真正写进去的数目，不能让前端再数一遍。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachPitchSourceOutcome {
    pub note_count: usize,
    pub source_name: String,
}

/// 「取自 MIDI 片段」的一次请求（独立 App 的时间轴片段菜单）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AttachPitchSourceRequest {
    /// 目标片段（人声）。它的 active take 接收音符。
    pub clip_id: String,
    /// 源片段（MIDI）。
    pub source_clip_id: String,
    /// 源片段的哪条 take；空 = active take。
    pub take_id: Option<String>,
    /// 参考规则；`None` = 默认规则（全部通道 / 最高音）。
    pub options: Option<PitchSourceOptions>,
}

/// 编辑器加载所需的完整 MIDI 快照。
///
/// 常规时间线载荷只带音符数组（用于画块），不带 expression / tempo map；编辑器
/// 需要完整内容，因此单独提供一份按需读取的快照。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MidiTakeSnapshot {
    pub clip_id: String,
    pub take_id: String,
    /// 音高来源的状态（开关 + 规则）。派生规则，**不是**内容（I20）。
    pub pitch_source: PitchSourceState,
    /// 已经压平的派生行。
    ///
    /// 【为什么放进快照】卷帘要画派生线、设置对话框要预览、时间轴要画曲线，
    /// 三处都需要同一份结果。内核算一次（[`MidiTakeData::flatten_with`] 是唯一
    /// 实现），前端拿现成的 —— 否则就是第二份压平算法（I20）。
    pub pitch_source_notes: Vec<MidiNoteEvent>,
    pub content_hash: String,
    /// 控制器事件能否无损写回（独立 App 恒为 `Full`；插件按内容判定）。
    pub expression_round_trip: ExpressionRoundTrip,
    pub data: MidiTakeData,
}

impl TimelineState {
    /// 定位一条 take 的 MIDI 内容（只读）。`take_id` 为空时取 active take。
    fn midi_take_content(
        &self,
        clip_id: &str,
        take_id: Option<&str>,
    ) -> Result<&MidiTakeData, String> {
        let clip = self
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let take = match take_id.filter(|id| !id.is_empty()) {
            Some(id) => clip
                .takes
                .iter()
                .find(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => clip
                .takes
                .get(clip.active_take_index())
                .ok_or_else(|| "take_not_found".to_string())?,
        };
        take.midi_take
            .as_ref()
            .ok_or_else(|| "not_a_midi_take".to_string())
    }

    /// 校验一次音高来源修改**是否会成功**（不改任何状态）。
    ///
    /// 【为什么要单独一个入口】命令层必须在 `checkpoint_timeline` **之前**知道
    /// 这次写入会不会失败 —— 否则 CAS 冲突也会留下一个"什么都没发生"的撤销步
    /// （用户按 Ctrl+Z 会先撤掉空气）。判据必须与
    /// [`Self::set_midi_pitch_source`] 完全一致，否则会出现"校验通过、写入失败"
    /// 的空步，或"校验失败、其实能写"的死路。
    pub fn validate_midi_pitch_source(
        &self,
        clip_id: &str,
        take_id: Option<&str>,
        update: &crate::state::PitchSourceUpdate,
    ) -> Result<(), String> {
        let data = self.midi_take_content(clip_id, take_id)?;
        if let Some(expected) = update
            .expected_content_hash
            .as_deref()
            .filter(|hash| !hash.is_empty())
        {
            if data.content_hash != expected {
                return Err("midi_pitch_source_stale".into());
            }
        }
        if let Some(keep) = update.keep_indices.as_deref() {
            if keep.iter().any(|index| *index >= data.notes.len()) {
                return Err("midi_pitch_source_invalid_index".into());
            }
        }
        Ok(())
    }

    /// 校验一次"烘焙音高来源"是否会成功（不改任何状态）。
    ///
    /// 判据与 [`Self::bake_midi_pitch_source`] 逐条对应：来源缺失 / 内容哈希过期 /
    /// 派生行为空。三条都在 `checkpoint_timeline` 之前跑完。
    pub fn validate_bake_midi_pitch_source(
        &self,
        request: &BakePitchSourceRequest,
    ) -> Result<(), String> {
        let data = self.midi_take_content(&request.source_clip_id, request.take_id.as_deref())?;
        if !data.pitch_source.enabled {
            return Err("midi_pitch_source_missing".to_string());
        }
        let options = data.pitch_source.options;
        if !request.expected_content_hash.is_empty()
            && data.content_hash != request.expected_content_hash
        {
            return Err("midi_pitch_source_stale".into());
        }
        if data.flatten_with(options).is_empty() {
            return Err("midi_pitch_source_empty".into());
        }
        Ok(())
    }

    /// 校验一次「取自 MIDI 片段」是否会成功（不改任何状态）。
    ///
    /// 三条前置，全部在 `checkpoint_timeline` 之前跑完：目标片段存在、源片段存在、
    /// 源 take 真的是 MIDI 内容。判据必须与
    /// [`Self::attach_midi_pitch_source`] 逐条一致，否则会出现「校验通过、写入失败」
    /// 的空撤销步。
    ///
    /// 【为什么不要求目标已经有 MIDI take】那正是这个入口的用途：一条只有音频的
    /// 人声片段本来就没有 MIDI take，挂上参考才第一次有内容。要求它先有内容，
    /// 等于要求用户先手工做一遍他正想做的事。
    pub fn validate_attach_midi_pitch_source(
        &self,
        request: &AttachPitchSourceRequest,
    ) -> Result<(), String> {
        if request.clip_id == request.source_clip_id {
            return Err("midi_pitch_reference_self".into());
        }
        self.midi_take_content(&request.source_clip_id, request.take_id.as_deref())?;
        let target = self
            .clips
            .iter()
            .find(|clip| clip.id == request.clip_id)
            .ok_or_else(|| format!("clip_not_found: {}", request.clip_id))?;
        if target.takes.get(target.active_take_index()).is_none() {
            return Err("take_not_found".into());
        }
        Ok(())
    }

    /// 读取某个 Clip/Take 的完整 MIDI 内容。`take_id` 为空时取 active take。
    pub fn midi_take_snapshot(
        &self,
        clip_id: &str,
        take_id: Option<&str>,
    ) -> Result<MidiTakeSnapshot, String> {
        let clip = self
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let take = match take_id.filter(|id| !id.is_empty()) {
            Some(id) => clip
                .takes
                .iter()
                .find(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => clip
                .takes
                .get(clip.active_take_index())
                .ok_or_else(|| "take_not_found".to_string())?,
        };
        let data = take
            .midi_take
            .as_ref()
            .ok_or_else(|| "not_a_midi_take".to_string())?
            .clone();
        let mut data = data;
        // 工程文件加载后的 content_hash 是空的（它不落盘）；编辑器需要一个
        // 稳定的 CAS 基准，因此只在“没有宿主哈希”时补算。
        if data.content_hash.is_empty() {
            data.refresh_hash();
        }
        let pitch_source = data.pitch_source;
        let pitch_source_notes = data.pitch_source_notes().unwrap_or_default();
        Ok(MidiTakeSnapshot {
            clip_id: clip.id.clone(),
            take_id: take.id.clone(),
            pitch_source,
            pitch_source_notes,
            content_hash: data.content_hash.clone(),
            // 独立 App 的写回走 `apply_patch`，sys_ex / meta 原样保留。
            expression_round_trip: ExpressionRoundTrip::Full,
            data,
        })
    }

    /// 应用一次编辑 patch，写回权威 Take 与 active 投影。
    ///
    /// 返回新的完整数据（含新哈希）。调用方负责撤销检查点与载荷刷新。
    pub fn edit_midi_take(
        &mut self,
        clip_id: &str,
        take_id: Option<&str>,
        patch: MidiEditPatch,
    ) -> Result<MidiTakeData, String> {
        let clip = self
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;
        let is_active = {
            let active = clip.active_take_index();
            match take_id.filter(|id| !id.is_empty()) {
                Some(id) => clip
                    .takes
                    .iter()
                    .position(|take| take.id == id)
                    .map(|index| (index, index == active))
                    .ok_or_else(|| format!("take_not_found: {id}"))?,
                None => (active, true),
            }
        };
        let (take_index, is_active) = is_active;
        let take = clip
            .takes
            .get_mut(take_index)
            .ok_or_else(|| "take_not_found".to_string())?;
        let current = take
            .midi_take
            .as_ref()
            .ok_or_else(|| "not_a_midi_take".to_string())?
            .clone();
        let next = apply_patch(&current, &patch)?;
        take.set_midi_take(next.clone());
        if is_active {
            let take = take.clone();
            take.apply_to_clip(clip);
        }
        Ok(next)
    }

    /// 新建一个空白 MIDI Clip。
    ///
    /// 空内容仍是 MIDI Take：`length_sec` 由用户给定并保留，不因“没有音符”变成 0。
    /// `pitch_source = PitchSourceState::enabled_with(..)` 表示“建出来就是音高来源”（默认关试听）。
    /// 返回值是新建 Clip 的 id。
    pub fn create_midi_clip(
        &mut self,
        track_id: Option<String>,
        start_sec: f64,
        length_sec: f64,
        name: String,
        pitch_source: Option<PitchSourceOptions>,
        init: Option<MidiTakeInit>,
    ) -> Result<String, String> {
        if !start_sec.is_finite() || start_sec < 0.0 {
            return Err("invalid_start_sec".into());
        }
        if !length_sec.is_finite() || length_sec <= 0.0 {
            return Err("invalid_length_sec".into());
        }
        let length = length_sec.clamp(0.01, 86_400.0);
        let init = init.unwrap_or_default();
        let mut data = MidiTakeData::new_midi_take(init.notes, length, name.clone());
        /*
         * 【为什么在填完 expression 之后再 normalize 一次】`new_midi_take` 只整理了
         * 音符；事件表是随后填进去的，同样要过滤非法值、按时间排序。而 `normalize()`
         * 会顺手把 `length_sec` 重算成 `max(显式长度, 最后一个音符末端)` —— 这正是
         * "内容长度是结果，不是墙"：第一枚音符画在草稿长度之外时，片段跟着它长，
         * 而不是把音符截掉。
         */
        data.expression = init.expression;
        data.normalize();
        // 参数是"建出来就是来源"的便捷形状：Some = 启用并带上规则。
        data.pitch_source = match pitch_source {
            Some(options) => PitchSourceState::enabled_with(options),
            None => PitchSourceState::default(),
        };
        data.preview.enabled = !data.pitch_source.enabled;
        data.refresh_hash();
        let clip_id = self.add_clip(
            track_id,
            Some(if name.trim().is_empty() {
                "MIDI".to_string()
            } else {
                name
            }),
            Some(start_sec),
            Some(length),
            None,
        );
        if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == clip_id) {
            clip.set_midi_take(data);
            clip.color = if pitch_source.is_some() {
                "cyan".to_string()
            } else {
                "blue".to_string()
            };
            clip.source_path = None;
            clip.source_path_relative = None;
            clip.pitch_range = None;
        }
        self.selected_clip_id = Some(clip_id.clone());
        Ok(clip_id)
    }

    /// 某个轨道在**同级**中的位置（`add_track` 的 `index` 语义）。
    fn sibling_index_of(&self, track_id: &str) -> Option<(usize, Option<String>)> {
        let track = self.tracks.iter().find(|track| track.id == track_id)?;
        let mut siblings: Vec<&Track> = self
            .tracks
            .iter()
            .filter(|other| other.parent_id == track.parent_id)
            .collect();
        siblings.sort_by_key(|other| other.order);
        let position = siblings.iter().position(|other| other.id == track_id)?;
        Some((position, track.parent_id.clone()))
    }

    /// 把音高来源**烘焙**成一条独立片段。
    ///
    /// 新片段的内容 = 当前的派生行，并且它**自己也是来源**（同样的规则）——
    /// 于是"烘焙出来的参考线"与"源 take 的参考线"在时间轴上完全重合，用户不会
    /// 看到两条不同高度的曲线。
    ///
    /// 窗口字段原样复制：任何"重新按工程域铺一遍音符"的换算都会在 rate ≠ 1 或
    /// 倒放的片段上错位。
    pub fn bake_midi_pitch_source(
        &mut self,
        request: &BakePitchSourceRequest,
        fallback_name: &str,
    ) -> Result<BakePitchSourceOutcome, String> {
        let source_index = self
            .clips
            .iter()
            .position(|clip| clip.id == request.source_clip_id)
            .ok_or_else(|| format!("clip_not_found: {}", request.source_clip_id))?;
        let source = self.clips[source_index].clone();
        let take_index = match request.take_id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => source
                .takes
                .iter()
                .position(|take| take.id == id)
                .ok_or_else(|| format!("take_not_found: {id}"))?,
            None => source.active_take_index(),
        };
        let source_take = source
            .takes
            .get(take_index)
            .ok_or_else(|| "take_not_found".to_string())?;
        let data = source_take
            .midi_take
            .as_ref()
            .ok_or_else(|| "not_a_midi_take".to_string())?
            .clone();
        if !data.pitch_source.enabled {
            return Err("midi_pitch_source_missing".to_string());
        }
        let options = data.pitch_source.options;
        if !request.expected_content_hash.is_empty()
            && data.content_hash != request.expected_content_hash
        {
            return Err("midi_pitch_source_stale".into());
        }
        let notes = data.flatten_with(options);
        if notes.is_empty() {
            return Err("midi_pitch_source_empty".into());
        }
        let name = request
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if source.name.trim().is_empty() {
                    fallback_name.to_string()
                } else {
                    format!("{} · {}", source.name, fallback_name)
                }
            });

        let mut created_track_ids: Vec<String> = Vec::new();
        let track_id = match request.target {
            BakeTarget::SameTrack => source.track_id.clone(),
            BakeTarget::NewTrackAbove | BakeTarget::NewTrackBelow => {
                let above = matches!(request.target, BakeTarget::NewTrackAbove);
                let (position, parent) =
                    self.sibling_index_of(&source.track_id).unwrap_or((0, None));
                let index = if above { position } else { position + 1 };
                let id = self.add_track(Some(name.clone()), parent, Some(index));
                created_track_ids.push(id.clone());
                id
            }
        };

        let clip_id = self.add_clip(
            Some(track_id),
            Some(name.clone()),
            Some(source.start_sec),
            Some(source.length_sec),
            None,
        );
        let mut next = MidiTakeData::new_midi_take(notes.clone(), source.length_sec, name);
        next.pitch_source = PitchSourceState::enabled_with(options);
        next.preview.enabled = false;
        next.source_bpm = data.source_bpm;
        next.ticks_per_beat = data.ticks_per_beat;
        next.refresh_hash();
        if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == clip_id) {
            clip.color = "cyan".to_string();
            /*
             * 【顺序是承重的】`set_midi_take` 会走 `take.apply_to_clip`，把 take 自己的
             * 窗口字段写回 clip —— 先写窗口再 `set_midi_take` 会被它覆盖成 0。
             * 因此先装内容，再把窗口逐项盖上去。
             */
            clip.set_midi_take(next);
            clip.source_start_sec = source.source_start_sec;
            clip.source_end_sec = source.source_end_sec;
            clip.playback_rate = source.playback_rate;
            clip.clip_playback_rate = source.clip_playback_rate;
            clip.reversed = source.reversed;
            clip.loop_enabled = source.loop_enabled;
            clip.loop_period_sec = source.loop_period_sec;
            clip.snap_offset_sec = source.snap_offset_sec;
        }
        self.selected_clip_id = Some(clip_id.clone());
        Ok(BakePitchSourceOutcome {
            created_clip_ids: vec![clip_id],
            created_track_ids,
            note_count: notes.len(),
        })
    }
}

#[cfg(test)]
mod tests;
/// 设置音高来源的一次**完整请求**。
///
/// 前端只发这一种形状：clipId / takeId / update / keepIndices / expectedContentHash。
/// 独立 App 与插件共用它，避免“前端发 update、后端读 pitchSource”这种
/// ok:true 的空操作再次出现。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MidiPitchSourceRequest {
    pub clip_id: String,
    pub take_id: Option<String>,
    pub update: PitchSourceUpdate,
    pub keep_indices: Option<Vec<usize>>,
    pub expected_content_hash: Option<String>,
}

impl MidiPitchSourceRequest {
    /// 顶层 keepIndices / expectedContentHash 优先于 update 里的同名字段。
    pub fn into_update(self) -> PitchSourceUpdate {
        let mut update = self.update;
        if self.keep_indices.is_some() {
            update.keep_indices = self.keep_indices;
        }
        if self.expected_content_hash.is_some() {
            update.expected_content_hash = self.expected_content_hash;
        }
        update
    }
}
