//! 操作记录（撤销历史）的 `-UNDO` 伴生文件读写。
//!
//! - **保存**：`<带扩展名的工程文件名称>-UNDO`（后缀固定大写，如
//!   `1.hshp-UNDO`）；仅在「与工程一起保存操作历史」设置开启时写入。
//! - **读取**：无论设置是否开启都尝试读取；后缀**大小写不敏感**
//!   （`-UNDO` / `-undo` / `-Undo` … 都能识别）。
//! - **失败一律静默**：读不到 / 解析失败就当作没有历史（回到打开工程后的
//!   默认状态），不影响工程本身的打开与保存。
//!
//! 时间戳统一为 **Unix 毫秒（UTC）**：文件里与后端内存里都是 UTC，
//! 只有前端展示时按用户本地时区格式化。

use hifishifter_kernel::sync::MutexExt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::state::{AppState, HistoryRecord, TimelineState};

/// 伴生文件后缀（写入时固定大写；读取时大小写不敏感）。
pub const UNDO_FILE_SUFFIX: &str = "-UNDO";
/// 文件格式版本。
///
/// 【v1 → v2】v1 里 `param_selection` 存的是**拍**（`[[startBeat, endBeat], …]`），
/// v2 改为**帧**（`[[startFrame, frameCount], …]`，见 `ParamSelectionStep`）。
/// 读 v1 时**只丢弃选区注记**、保留其余记录（见 `load_undo_history`）：整份历史
/// 是"撤销能走多远"的用户资产，不该因为一个附属注记换了单位而全部作废。
const UNDO_FILE_VERSION: u32 = 2;
/// 可读的最旧版本（只读，写盘一律写 {@link UNDO_FILE_VERSION}）。
const UNDO_FILE_MIN_VERSION: u32 = 1;
/// 单文件体积上限：每条记录都含完整时间线快照，超出后从**最旧**的记录开始丢弃。
const MAX_UNDO_FILE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UndoFileRecord {
    /// 语言无关的操作 key；`None` = 初始状态行。
    label: Option<String>,
    /// Unix 毫秒（UTC）—— 展示时由前端按本地时区格式化。
    at_ms: u64,
    /// 该状态快照；`None` 只会出现在「当前位置」的记录上（保存时已用实时
    /// 时间线补齐，故落盘的记录通常都带快照）。
    #[serde(default)]
    state: Option<TimelineState>,
    /// 该状态下的记事本内容；`None` = 与记事本无关的一步（见 `HistoryRecord`）。
    #[serde(default)]
    notes_markdown: Option<String>,
    /// 该步（若是「边缘拉伸」）带来的参数编辑器选区变化；`None` = 与选区无关
    /// 的一步。随工程一起落盘，重新打开后撤销该步仍能恢复选区。
    ///
    /// 单位随文件版本而变：v1 = 拍，v2 起 = 帧（见 `UNDO_FILE_VERSION`）。
    #[serde(default)]
    param_selection: Option<crate::state::ParamSelectionStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UndoFile {
    #[serde(default)]
    version: u32,
    /// 写入时刻（Unix 毫秒，UTC）。
    #[serde(default)]
    saved_at_ms: u64,
    /// 历史起点时刻（初始状态行的时间）。
    #[serde(default)]
    started_at_ms: u64,
    #[serde(default)]
    position: usize,
    #[serde(default)]
    records: Vec<UndoFileRecord>,
}

/// `<带扩展名的工程文件名称>-UNDO`
pub fn undo_file_path_for(project_path: &Path) -> Option<PathBuf> {
    let file_name = project_path.file_name()?.to_string_lossy().to_string();
    if file_name.is_empty() {
        return None;
    }
    Some(project_path.with_file_name(format!("{file_name}{UNDO_FILE_SUFFIX}")))
}

/// 大小写不敏感地查找伴生文件：先按标准大写名，再扫描同目录的其它大小写变体。
pub fn find_undo_file(project_path: &Path) -> Option<PathBuf> {
    let exact = undo_file_path_for(project_path)?;
    if exact.is_file() {
        return Some(exact);
    }
    let dir = project_path.parent()?;
    let base = project_path.file_name()?.to_string_lossy().to_string();
    let prefix = format!("{base}-");
    let mut candidates: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                return false;
            };
            name.len() == prefix.len() + UNDO_FILE_SUFFIX.len() - 1
                && name.starts_with(&prefix)
                && name[prefix.len()..].eq_ignore_ascii_case("undo")
                && path.is_file()
        })
        .collect();
    // 变体可能不止一个：排序后取最后一个，避免依赖平台枚举顺序。
    candidates.sort();
    candidates.pop()
}

/// 保存操作记录到伴生文件（设置未开启 / 无历史 / 写入失败都静默返回 false）。
pub fn save_undo_history(state: &AppState, project_path: &Path) -> bool {
    let Some(bytes) = serialize_undo_history(state) else {
        return false;
    };
    let Some(target) = undo_file_path_for(project_path) else {
        return false;
    };
    // 原子写：先写临时文件再整体替换，与本仓其余持久化路径（app_config.json、
    // capture 伴生文件、host-link 工作区）同一模式。直接 `fs::write` 目标的话，
    // 进程被杀会留下半截文件 —— 而它名字上已是完整的，读取侧会把它当
    // "无历史"静默吞掉，用户的撤销资产就此丢失且没有任何日志。
    // 临时名必须逐工程唯一：两个同 stem 的工程同时保存不能共用一个 .tmp，
    // 也不能用 with_extension 改掉工程名里的点（foo.bar.hshp-UNDO → foo.bar.tmp）。
    // 同一进程也可能并发保存两个工程（自动保存与手动保存、两个编辑器窗口）。
    // 进程 id + 目标路径仍可能撞上同一条命令的重入，因此再加一个进程内递增序号；
    // 临时名同时保留完整工程名，绝不用 with_extension 截断含点的文件名。
    static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);
    let sequence = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = target.as_os_str().to_os_string();
    tmp_name.push(format!(
        ".hfs-undo-{}-{sequence}-{}.tmp",
        std::process::id(),
        crate::state::now_unix_ms()
    ));
    let tmp = PathBuf::from(tmp_name);
    let result = fs::write(&tmp, bytes)
        .and_then(|()| hifishifter_kernel::util::replace_file_atomically(&tmp, &target));
    match result {
        Ok(()) => true,
        Err(error) => {
            log::warn!(
                "[undo-history] write failed ({}): {error}",
                target.display()
            );
            let _ = fs::remove_file(&tmp);
            false
        }
    }
}

/// 序列化操作记录（不落盘）：工程保存写伴生文件、ZIP 归档写入压缩包内条目
/// 共用这一段。设置未开启 / 无历史 / 序列化失败都返回 `None`。
pub fn serialize_undo_history(state: &AppState) -> Option<Vec<u8>> {
    // 是否随工程保存 UNDO 数据由**工程级开关**决定（全局设置只决定新工程的
    // 初始值）；打开工程时总是尝试读取，与本开关无关。
    if !state.project.lock_or_recover().save_undo_history {
        return None;
    }

    // 取快照：历史记录 + 实时时间线（补齐「当前位置」记录的快照）。
    //
    // 【锁的持有范围】旧实现把全局 timeline 锁横跨**整段记录深拷贝**（每条
    // 记录都是一份 TimelineState 快照，总量可达 128MB 级 memcpy）—— timeline
    // 锁是所有命令与 30Hz UI 轮询的串行点，保存期间全部卡死。这里两段式：
    // 先在 timeline+history 双锁内取「当前位置」的实时快照（保证快照与
    // position 配对原子），随后**只持 history 锁**拷贝其余记录；若期间
    // position 变了（并发撤销/重做，罕见）就整趟重来。锁序不变
    // （timeline → history），不引入 history → timeline 的死锁风险。
    let (position, started_at_ms, records) = loop {
        let (position, started_at_ms, current_snapshot) = {
            let tl = state.timeline.lock_or_recover();
            let h = state.timeline_history.lock_or_recover();
            (h.position, h.started_at_ms, tl.clone())
        };
        let h = state.timeline_history.lock_or_recover();
        if h.position != position {
            continue;
        }
        let mut records: Vec<UndoFileRecord> = Vec::with_capacity(h.records.len());
        for (index, record) in h.records.iter().enumerate() {
            let snapshot = if index == position {
                Some(current_snapshot.clone())
            } else {
                record.state.clone()
            };
            records.push(UndoFileRecord {
                label: record.label.clone(),
                at_ms: record.at_ms,
                state: snapshot,
                // 当前位置的记录尚未补齐记事本时，用现场值落盘 —— 否则
                // 重新打开工程后第一次撤销会把记事本清空。
                notes_markdown: record
                    .notes_markdown
                    .clone()
                    .or_else(|| (index == position).then(|| state.current_notes_value())),
                param_selection: record.param_selection.clone(),
            });
        }
        break (position, started_at_ms, records);
    };
    if records.is_empty() {
        return None;
    }

    // 从最新往回累加：超出体积上限即停止，更旧的记录被丢弃。
    //
    // 【为什么每条只序列化一次】旧实现 per record 三趟：to_value（建树）+
    // to_string（量体积）+ 最终整文件 to_vec（再全量走一遍）。这里把每条记录
    // 的序列化字节直接保留，最终文件用头部 + 字节拼接组装 —— 省掉最后一次
    // 全文件重序列化（128MB 上限下是纯白付的 CPU 与双份内存）。
    // 记录内容仍走 to_value（浮点经 Number 归一的口径与旧文件逐字节一致）。
    let total_records = records.len();
    let mut kept: Vec<Vec<u8>> = Vec::with_capacity(records.len());
    let mut total = 0usize;
    let mut oldest_kept_at_ms = started_at_ms;
    for record in records.into_iter().rev() {
        let at_ms = record.at_ms;
        let value = match serde_json::to_value(&record) {
            Ok(value) => value,
            Err(error) => {
                log::warn!("[undo-history] record serialize failed: {error}");
                return None;
            }
        };
        let bytes = match serde_json::to_vec(&value) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::warn!("[undo-history] record serialize failed: {error}");
                return None;
            }
        };
        let size = bytes.len();
        if !kept.is_empty() && total.saturating_add(size) > MAX_UNDO_FILE_BYTES {
            break;
        }
        total = total.saturating_add(size);
        oldest_kept_at_ms = at_ms;
        kept.push(bytes);
    }
    kept.reverse();
    if kept.is_empty() {
        return None;
    }
    let dropped = total_records.saturating_sub(kept.len());
    let position = position.saturating_sub(dropped).min(kept.len() - 1);
    // 初始状态行被丢弃时，用最旧保留记录的时刻作为历史起点。
    let started_at_ms = if dropped > 0 {
        oldest_kept_at_ms
    } else {
        started_at_ms
    };

    // 头部对象（serde_json 默认 BTreeMap：键按字母序输出），records 数组以
    // 已序列化的字节拼接，避免整文件二次序列化。
    let header = serde_json::json!({
        "version": UNDO_FILE_VERSION,
        "savedAtMs": crate::state::now_unix_ms(),
        "startedAtMs": started_at_ms,
        "position": position,
    });
    let mut file = match serde_json::to_string(&header) {
        Ok(header) => header,
        Err(error) => {
            log::warn!("[undo-history] serialize failed: {error}");
            return None;
        }
    };
    // 头部以 '}' 结尾：弹掉后接 records 数组。字节全部来自 serde_json 自身
    // 的输出，拼接结果必为合法 JSON。
    file.pop();
    file.push_str(",\"records\":[");
    for (index, bytes) in kept.iter().enumerate() {
        if index > 0 {
            file.push(',');
        }
        file.push_str(&String::from_utf8_lossy(bytes));
    }
    file.push_str("]}");
    Some(file.into_bytes())
}

/// 读取伴生文件恢复操作记录（`open_project` 无条件尝试）。
///
/// 返回是否成功恢复；失败时历史保持调用方的状态（打开工程时已清空）。
///
/// `project_file_version`：工程文件的真实版本号。历史记录里嵌的是**保存那一刻**的
/// 时间线快照，其版本迁移（如 v4→v5 的假立体声折叠）必须按工程自身的版本执行 ——
/// 若一律按当前版本 finalize，从 v4 工程恢复的记录会跳过迁移，第一次撤销就把
/// 未折叠的 take 写回时间线，并作为"用户显式决定"被后续保存永久固化。
pub fn load_undo_history(state: &AppState, project_path: &Path, project_file_version: u32) -> bool {
    let Some(path) = find_undo_file(project_path) else {
        return false;
    };
    let Ok(bytes) = fs::read(&path) else {
        return false;
    };
    // 先按 JSON（本程序写出）解析，再兼容 MessagePack。
    let parsed = serde_json::from_slice::<UndoFile>(&bytes)
        .or_else(|_| rmp_serde::from_slice::<UndoFile>(&bytes));
    let Ok(file) = parsed else {
        log::warn!("[undo-history] unreadable file: {}", path.display());
        return false;
    };
    if !(UNDO_FILE_MIN_VERSION..=UNDO_FILE_VERSION).contains(&file.version) {
        return false;
    }
    // v1 的选区注记是拍制，单位已变（见 UNDO_FILE_VERSION 的说明）：丢弃注记、
    // 保留其余记录。v2 起直接沿用。
    let selection_annotation_is_frames = file.version >= 2;
    // 每条快照都要走与「打开工程」相同的反序列化整理：磁盘形态里 `Clip` 的
    // 媒体字段只是 active take 的内存投影（`skip_serializing` 不落盘），
    // 少了 finalize 这一步，恢复出来的 Clip 就只有时间位置、没有音频 ——
    // 这正是「读取 -UNDO 后撤销 → Clip 音频内容被清空」的根因。
    let records: Vec<HistoryRecord> = file
        .records
        .into_iter()
        .map(|record| {
            let state = record.state.map(|state| {
                let (finalized, _missing_files) =
                    hifishifter_kernel::project::finalize_timeline_for_session(
                        state,
                        project_path,
                        project_file_version,
                    );
                finalized
            });
            HistoryRecord {
                label: record.label,
                at_ms: record.at_ms,
                state,
                notes_markdown: record.notes_markdown,
                param_selection: if selection_annotation_is_frames {
                    record.param_selection
                } else {
                    None
                },
            }
        })
        .collect();
    if records.is_empty() {
        return false;
    }
    let position = file.position.min(records.len() - 1);
    {
        let mut h = state.timeline_history.lock_or_recover();
        h.records = records;
        h.position = position;
        h.started_at_ms = if file.started_at_ms > 0 {
            file.started_at_ms
        } else {
            h.records
                .first()
                .map(|record| record.at_ms)
                .unwrap_or_else(crate::state::now_unix_ms)
        };
    }
    state.emit_history_state();
    true
}

#[cfg(test)]
mod tests;
