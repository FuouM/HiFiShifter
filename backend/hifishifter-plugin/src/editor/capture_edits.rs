//! Capture 形态的用户编辑：随 VST3 组件 state 一起存取的载荷。
//!
//! # 为什么需要一份独立载荷
//!
//! ARA 形态的编辑权威是 `DocumentSession::edits`（一份 `EditState`），而 Capture
//! **没有文档** —— 用户的曲线直接活在本会话的 `TimelineState` 上（见
//! `SessionBacking::Capture` 的注释）。`EditState` 的字段（`atlas` / `authorities` /
//! `copy_seeds` / `fades`）全部按 **ARA 身份**（region key、persistentID）索引，
//! Capture 里那些身份根本不存在；硬套会让恢复走一整套"对不上就静默丢失"的路径。
//!
//! 所以这里只带**用户真正拥有的那一部分时间线**：曲线、音阶、Tempo Map、私有分组
//! 开关、以及轨道级的可编辑设置。**不带几何**（`clips` / 轨道集合）—— 几何由捕获
//! 存储重新投影：素材变了，几何就必须跟着变；把旧几何恢复回来会让片段指向不存在的音频。
//!
//! # 为什么是 JSON
//!
//! 与 Capture 清单同一口径：它是几十 KB 的元数据，需要能被诊断工具读。
//! 二进制只换来"多写一个解析器"。

use hifishifter_kernel::state::model::{PitchAnalysisAlgo, TempoPointData, TrackParamsState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};

/// 压缩载荷的魔数；解码时据此区分 JSON 与 deflate。
const COMPRESS_MAGIC: &[u8; 4] = b"HFSZ";
/// 超过这个大小才压缩：小载荷压缩后的头部/CPU 开销不划算。
const COMPRESS_THRESHOLD: usize = 1024 * 1024;

/// 一条轨道里属于用户的设置。
///
/// 【为什么只挑这几个字段】其余字段（`id` / `order` / `parent_id`）是**投影**产出的
/// 几何，恢复它们等于让投影与存档打架。`compose_enabled` 与 `pitch_analysis_algo`
/// 会改变渲染结果，`muted` / `solo` / `volume` / `name` / `color` 是用户直接编辑的
/// 呈现与混音状态 —— 两类都必须跟着工程走。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CaptureTrackSettings {
    #[serde(default)]
    pub compose_enabled: bool,
    #[serde(default)]
    pub pitch_analysis_algo: PitchAnalysisAlgo,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
}

fn default_volume() -> f32 {
    1.0
}

/// Capture 会话里"属于用户"的那一份时间线。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct CaptureEdits {
    /// 根轨道 id → 曲线（含 `pitch_edit` 与全部自动化曲线）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params_by_root_track: BTreeMap<String, TrackParamsState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_scale_notes: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_map: Option<Vec<TempoPointData>>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub disabled_group_ids: HashSet<String>,
    /// 轨道 id → 用户设置。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub track_settings: BTreeMap<String, CaptureTrackSettings>,
    /// Clip/Take → 音节分析缓存。
    ///
    /// 键是**稳定身份**（不含会话命名空间）；值里是源域区间。手动合并记录要
    /// 靠它校核成员是否仍存在，因此不能只存曲线。
    #[serde(
        default,
        with = "crate::state_channel::take_syllable_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub take_syllables:
        BTreeMap<CaptureTakeKey, hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis>,
    /// 根轨 → Take 源域参数块编辑集。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub param_block_edits: BTreeMap<String, hifishifter_kernel::param_blocks::ParamBlockEditSet>,
    /// Take → GAME 初始分段基线。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub game_block_baselines:
        BTreeMap<CaptureTakeKey, hifishifter_kernel::param_blocks::GameBlockBaseline>,
}

pub(crate) type CaptureTakeKey = crate::state_channel::TakeSyllableKey;

impl CaptureEdits {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        let json =
            serde_json::to_vec(self).map_err(|error| format!("capture edits encode: {error}"))?;
        if json.len() <= COMPRESS_THRESHOLD {
            return Ok(json);
        }
        let mut encoder = flate2::write::DeflateEncoder::new(
            Vec::with_capacity(json.len() / 3),
            flate2::Compression::fast(),
        );
        encoder
            .write_all(&json)
            .map_err(|error| format!("capture edits compress: {error}"))?;
        let compressed = encoder
            .finish()
            .map_err(|error| format!("capture edits compress: {error}"))?;
        if compressed.len() >= json.len() {
            return Ok(json);
        }
        log::info!(
            "[capture] edits payload compressed {} -> {} byte(s)",
            json.len(),
            compressed.len()
        );
        let mut out = Vec::with_capacity(COMPRESS_MAGIC.len() + compressed.len());
        out.extend_from_slice(COMPRESS_MAGIC);
        out.extend_from_slice(&compressed);
        Ok(out)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let json = if bytes.starts_with(COMPRESS_MAGIC) {
            let mut decoder = flate2::read::DeflateDecoder::new(&bytes[COMPRESS_MAGIC.len()..]);
            let mut out = Vec::new();
            decoder
                .read_to_end(&mut out)
                .map_err(|error| format!("capture edits decompress: {error}"))?;
            out
        } else {
            bytes.to_vec()
        };
        let mut edits: Self = serde_json::from_slice(&json)
            .map_err(|error| format!("capture edits decode: {error}"))?;
        // 【为什么解码时就归一化】旧版本把会话命名空间写进了键。解码是唯一能
        // 同时覆盖"新会话读取旧载荷"与"旧会话读取旧载荷"的位置。
        edits.stabilize();
        Ok(edits)
    }

    /// 去掉所有会话命名空间前缀，得到与进程/会话无关的稳定键。
    pub(crate) fn stabilize(&mut self) {
        stabilize_map(&mut self.params_by_root_track);
        stabilize_map(&mut self.track_settings);
        stabilize_map(&mut self.param_block_edits);
        let old = std::mem::take(&mut self.take_syllables);
        for (key, analysis) in old {
            self.take_syllables.insert(
                CaptureTakeKey {
                    clip_id: strip_session_namespace(&key.clip_id).to_owned(),
                    take_id: strip_session_namespace(&key.take_id).to_owned(),
                },
                analysis,
            );
        }
        let old = std::mem::take(&mut self.game_block_baselines);
        for (key, baseline) in old {
            self.game_block_baselines.insert(
                CaptureTakeKey {
                    clip_id: strip_session_namespace(&key.clip_id).to_owned(),
                    take_id: strip_session_namespace(&key.take_id).to_owned(),
                },
                baseline,
            );
        }
    }

    /// 把稳定键绑定到**当前会话**的命名空间。
    ///
    /// 【为什么必须做】`load_capture_timeline` 会把投影时间线的 id 改写成当前
    /// 命名空间；载荷里的键如果不跟着改，`kept.get(root)` 永远 miss，曲线被静默丢弃。
    pub(crate) fn bind_to_namespace(&mut self, namespace: &str) {
        bind_map(&mut self.params_by_root_track, namespace);
        bind_map(&mut self.track_settings, namespace);
        bind_map(&mut self.param_block_edits, namespace);
        let old = std::mem::take(&mut self.take_syllables);
        for (key, analysis) in old {
            self.take_syllables.insert(
                CaptureTakeKey {
                    clip_id: bind_key(&key.clip_id, namespace),
                    // `rewrite_ids` 只改写 clip / track / params 键；Capture 的 take id
                    // 由投影生成且跨会话稳定，不能跟 clip 一起加前缀。
                    take_id: key.take_id,
                },
                analysis,
            );
        }
        let old = std::mem::take(&mut self.game_block_baselines);
        for (key, baseline) in old {
            self.game_block_baselines.insert(
                CaptureTakeKey {
                    clip_id: bind_key(&key.clip_id, namespace),
                    take_id: key.take_id,
                },
                baseline,
            );
        }
        // `disabled_group_ids` 不是轨道 id，`rewrite_ids` 从不改写它们 —— 保持原样。
    }
}

/// 从一条时间线抽出用户内容。`namespace` 是当前会话的临时前缀，写盘前剥掉。
pub(crate) fn capture(
    timeline: &hifishifter_kernel::state::TimelineState,
    namespace: &str,
) -> CaptureEdits {
    let mut params_by_root_track = BTreeMap::new();
    for (root, params) in &timeline.params_by_root_track {
        if let Some(compact) = compact_params(params) {
            params_by_root_track.insert(root.clone(), compact);
        }
    }
    let mut edits = CaptureEdits {
        params_by_root_track,
        project_scale_notes: timeline.project_scale_notes.clone(),
        tempo_map: timeline.tempo_map.clone(),
        disabled_group_ids: timeline.disabled_group_ids.clone(),
        track_settings: timeline
            .tracks
            .iter()
            .map(|track| {
                (
                    track.id.clone(),
                    CaptureTrackSettings {
                        compose_enabled: track.compose_enabled,
                        pitch_analysis_algo: track.pitch_analysis_algo.clone(),
                        muted: track.muted,
                        solo: track.solo,
                        volume: track.volume,
                        name: track.name.clone(),
                        color: track.color.clone(),
                    },
                )
            })
            .collect(),
        take_syllables: timeline
            .clips
            .iter()
            .flat_map(|clip| {
                clip.takes.iter().filter_map(move |take| {
                    take.syllable_analysis.clone().map(|analysis| {
                        (
                            CaptureTakeKey {
                                clip_id: clip.id.clone(),
                                take_id: take.id.clone(),
                            },
                            analysis,
                        )
                    })
                })
            })
            .collect(),
        param_block_edits: timeline
            .params_by_root_track
            .iter()
            .filter(|(_, params)| !params.param_block_edits.is_empty())
            .map(|(root, params)| (root.clone(), params.param_block_edits.clone()))
            .collect(),
        game_block_baselines: timeline
            .clips
            .iter()
            .flat_map(|clip| {
                clip.takes.iter().filter_map(move |take| {
                    take.game_block_baseline.clone().map(|baseline| {
                        (
                            CaptureTakeKey {
                                clip_id: clip.id.clone(),
                                take_id: take.id.clone(),
                            },
                            baseline,
                        )
                    })
                })
            })
            .collect(),
    };
    // 先按当前命名空间精确剥离，再用通用模式兜住历史载荷。
    strip_namespace_map(&mut edits.params_by_root_track, namespace);
    strip_namespace_map(&mut edits.track_settings, namespace);
    strip_namespace_map(&mut edits.param_block_edits, namespace);
    let old = std::mem::take(&mut edits.take_syllables);
    for (key, analysis) in old {
        edits.take_syllables.insert(
            CaptureTakeKey {
                clip_id: strip_exact_namespace(&key.clip_id, namespace),
                take_id: strip_exact_namespace(&key.take_id, namespace),
            },
            analysis,
        );
    }
    edits.stabilize();
    edits
}

/// 只保留**用户数据**：分析产物（`pitch_orig` / `tension_orig` / `dyn_orig`）全部丢弃，
/// 未编辑的默认曲线也丢弃。
///
/// 【为什么派生数组不能存】它们由源 PCM 重新分析得到，长工程里比用户曲线大一个数量级；
/// 组件 state 有 64 MiB 硬上限，把它们塞进去会让保存直接失败。
/// 只剥离**分析派生**的数组，保留一切用户可编辑曲线（含"标记缺失的旧载荷"）。
///
/// 【为什么与 compact_params 分开】`compact_params` 会按
/// `pitch_edit_user_modified` 丢弃未编辑的 `pitch_edit` —— 那个标记在第 9 代之前
/// 的载荷里**不存在**，用它判"这条曲线是不是用户数据"会把旧工程的手绘音高整条删掉。
/// 存档写出与旧载荷迁移都必须走这一条。
pub(crate) fn strip_derived_curves(params: &TrackParamsState) -> TrackParamsState {
    let mut stripped = params.clone();
    stripped.pitch_orig.clear();
    stripped.tension_orig.clear();
    stripped.dyn_orig.clear();
    stripped.pitch_orig_key = None;
    stripped.dyn_orig_key = None;
    stripped.dyn_orig_source_key = None;
    stripped.pending_pitch_offset = None;
    stripped.param_block_edits = Default::default();
    stripped.param_block_view = None;
    sanitize_curve(&mut stripped.pitch_edit);
    sanitize_curve(&mut stripped.tension_edit);
    for curve in stripped.extra_curves.values_mut() {
        sanitize_curve(curve);
    }
    stripped.extra_curves.retain(|_, curve| !curve.is_empty());
    for value in stripped.extra_params.values_mut() {
        if !value.is_finite() {
            *value = 0.0;
        }
    }
    stripped
}

/// 存档里的参数表：只留**用户设置**，所有曲线都不写。
///
/// # 为什么连用户曲线也不写
///
/// 用户曲线的唯一权威是 `target.authority`（工程时间的稀疏 run）。显示数组是它的
/// **视图缓存**：写进存档，读回来就会被当成"用户编辑"—— 那正是"存档一次、参数线
/// 回退一次"的来源。存档里同时带两份时，两份谁赢取决于读出顺序，而不是用户。
///
/// 分析基线（`pitch_orig` / `dyn_orig` / `tension_orig`）同理：它们由源 PCM 重新
/// 分析得到，长工程里比用户曲线大一个数量级。
///
/// 【为什么必须显式清空而不是"让它空着"】旧载荷里这两个数组可能装了 19,300 个
/// 默认值（96.5 秒 ÷ 5 毫秒）。"没编辑过"在存档里的表示是**没有 run**，不是
/// "一万九千个 `-1.0`"。
pub(crate) fn persisted_params(
    params: &TrackParamsState,
    keep_analysis_baseline: bool,
) -> TrackParamsState {
    let mut persisted = if keep_analysis_baseline {
        // 【为什么有编辑时要留分析基线】`pitch_orig` / `dyn_orig` 是渲染"原始值"
        // 的参照：冷恢复时渲染层要把`pitch_edit`（绝对音高）折成"相对原始音高的
        // 偏移"。丢掉它，恢复出来的曲线没有参照系，渲染会退回源 PCM 的原始音高 ——
        // 真机表现是"工程重开，画的音高线整条不生效"。它们只有一轨、只在有编辑
        // 时才写，代价是一份工程几 KB，而不是"什么都没编辑也写 251 KB"。
        let mut keep = params.clone();
        keep.pitch_edit.clear();
        keep.tension_edit.clear();
        keep.extra_curves.clear();
        keep.pitch_edit_user_modified = false;
        keep
    } else {
        strip_derived_curves(params)
    };
    persisted.pitch_edit.clear();
    persisted.tension_edit.clear();
    persisted.extra_curves.clear();
    persisted.pitch_edit_user_modified = false;
    persisted
}

pub(crate) fn compact_params(params: &TrackParamsState) -> Option<TrackParamsState> {
    let mut compact = params.clone();
    compact.pitch_orig.clear();
    compact.tension_orig.clear();
    compact.dyn_orig.clear();
    compact.pitch_orig_key = None;
    compact.dyn_orig_key = None;
    compact.dyn_orig_source_key = None;
    compact.pending_pitch_offset = None;
    compact.param_block_edits = Default::default();
    compact.param_block_view = None;
    sanitize_curve(&mut compact.pitch_edit);
    sanitize_curve(&mut compact.tension_edit);
    for curve in compact.extra_curves.values_mut() {
        sanitize_curve(curve);
    }
    compact.extra_curves.retain(|_, curve| !curve.is_empty());
    for value in compact.extra_params.values_mut() {
        if !value.is_finite() {
            *value = 0.0;
        }
    }
    // `pitch_edit_user_modified` 为假 ⇒ 曲线是分析派生的默认值，恢复时会重建。
    if !params.pitch_edit_user_modified {
        compact.pitch_edit.clear();
    }
    // tension 没有 user_modified 标志：默认值是 0.0（见 `state::model` 的 resize）。
    if compact.tension_edit.iter().all(|value| *value == 0.0) {
        compact.tension_edit.clear();
    }
    (!compact.is_empty_project_data()).then_some(compact)
}

/// 非有限样本会让 `serde_json` 写成 `null`，恢复端按 `Vec<f32>` 解析失败。
/// 在写盘前清洗，把"一次分析异常"降级成"几个样本归零"。
fn sanitize_curve(curve: &mut [f32]) {
    for sample in curve.iter_mut() {
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
}

fn strip_namespace_map<V>(map: &mut BTreeMap<String, V>, namespace: &str) {
    if namespace.is_empty() {
        return;
    }
    let old = std::mem::take(map);
    for (key, value) in old {
        let stable = key.strip_prefix(namespace).unwrap_or(&key).to_owned();
        map.insert(stable, value);
    }
}

fn strip_exact_namespace(key: &str, namespace: &str) -> String {
    if namespace.is_empty() {
        return key.to_owned();
    }
    key.strip_prefix(namespace).unwrap_or(key).to_owned()
}

fn stabilize_map<V>(map: &mut BTreeMap<String, V>) {
    if map.is_empty() {
        return;
    }
    let old = std::mem::take(map);
    for (key, value) in old {
        map.insert(strip_session_namespace(&key).to_owned(), value);
    }
}

fn bind_map<V>(map: &mut BTreeMap<String, V>, namespace: &str) {
    if map.is_empty() || namespace.is_empty() {
        return;
    }
    let old = std::mem::take(map);
    for (key, value) in old {
        map.insert(
            format!("{namespace}{}", strip_session_namespace(&key)),
            value,
        );
    }
}

fn bind_key(key: &str, namespace: &str) -> String {
    if namespace.is_empty() {
        return key.to_owned();
    }
    format!("{namespace}{}", strip_session_namespace(key))
}

/// `hfs-ui-{pid}-{n}-{rest}` → `{rest}`；不是这个形状时原样返回。
///
/// 【为什么不用 `split('-')`】轨道 id 本身可能含 `-`；`splitn(3)` 只吃掉两个数字段，
/// 其余（含连字符）完整保留。
pub(crate) fn strip_session_namespace(key: &str) -> &str {
    let Some(rest) = key.strip_prefix("hfs-ui-") else {
        return key;
    };
    let mut parts = rest.splitn(3, '-');
    let pid = parts.next().unwrap_or_default();
    let seq = parts.next().unwrap_or_default();
    let Some(tail) = parts.next() else {
        return key;
    };
    let numeric =
        |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    if numeric(pid) && numeric(seq) {
        tail
    } else {
        key
    }
}

/// 把用户内容叠回一条时间线（**只覆盖**载荷里带的键）。
///
/// 【为什么是"叠加"而不是"替换"】调用点有两处：恢复（存档里的值覆盖投影的默认值）
/// 与重新加载（保留用户当前编辑）。两处都要求"载荷里没有的东西保持原样" ——
/// 替换会让一次恢复把投影刚建立的轨道集合清空。
///
/// 【为什么只有测试在用】生产路径必须让曲线经过 `ensure_params_for_root` 的规整，
/// 所以它调用 [`apply_project_state`] 并把曲线并进 `kept`（见
/// `EditorSession::load_capture_timeline`）。这里保留完整版本，供往返测试断言
/// "两部分合起来就是全部用户内容"。
#[cfg(test)]
pub(crate) fn apply(timeline: &mut hifishifter_kernel::state::TimelineState, edits: &CaptureEdits) {
    for (root, params) in &edits.params_by_root_track {
        timeline
            .params_by_root_track
            .insert(root.clone(), params.clone());
    }
    apply_project_state(timeline, edits);
}

/// 只叠"曲线以外"的用户内容（音阶 / Tempo Map / 私有分组 / 轨道设置）。
///
/// 【为什么要与曲线分开】`load_capture_timeline` 必须让曲线经过
/// `ensure_params_for_root` 的规整（按工程长度取目标帧数、清掉对不上的原线缓存）。
/// 若在那里直接 `insert` 恢复的曲线，它就绕过了规整 —— 长度对不上时界面会画出一条
/// 超出工程末尾的曲线。所以那条路径把曲线并进 `kept`，只用本函数叠其余字段。
pub(crate) fn apply_project_state(
    timeline: &mut hifishifter_kernel::state::TimelineState,
    edits: &CaptureEdits,
) {
    if !edits.project_scale_notes.is_empty() {
        timeline.project_scale_notes = edits.project_scale_notes.clone();
    }
    if edits.tempo_map.is_some() {
        timeline.tempo_map = edits.tempo_map.clone();
    }
    timeline
        .disabled_group_ids
        .extend(edits.disabled_group_ids.iter().cloned());
    for (key, analysis) in &edits.take_syllables {
        let Some(clip) = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == key.clip_id)
        else {
            continue;
        };
        let Some(take) = clip.takes.iter_mut().find(|take| take.id == key.take_id) else {
            continue;
        };
        take.syllable_analysis = Some(analysis.clone());
    }
    // 合并/切开意图按根恢复。即使当前根还没有曲线条目也先落在这里，
    // 随后的 `ensure_params_for_root` 会保留这些用户意图。
    for (root, block_edits) in &edits.param_block_edits {
        let entry = timeline
            .params_by_root_track
            .entry(root.clone())
            .or_default();
        entry.param_block_edits = block_edits.clone();
        entry.param_block_view = None;
    }
    for (key, baseline) in &edits.game_block_baselines {
        let Some(clip) = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == key.clip_id)
        else {
            continue;
        };
        let Some(take) = clip.takes.iter_mut().find(|take| take.id == key.take_id) else {
            continue;
        };
        take.game_block_baseline = Some(baseline.clone());
    }
    for track in &mut timeline.tracks {
        let Some(settings) = edits.track_settings.get(&track.id) else {
            continue;
        };
        track.compose_enabled = settings.compose_enabled;
        track.pitch_analysis_algo = settings.pitch_analysis_algo.clone();
        track.muted = settings.muted;
        track.solo = settings.solo;
        track.volume = settings.volume;
        if !settings.name.is_empty() {
            track.name = settings.name.clone();
        }
        if !settings.color.is_empty() {
            track.color = settings.color.clone();
        }
    }
}

#[cfg(test)]
mod tests;
