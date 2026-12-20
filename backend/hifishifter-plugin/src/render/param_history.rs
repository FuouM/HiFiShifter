//! 参数编辑的**唯一**历史：ParamHistory（WP-3 / WP-4）。
//!
//! 【它同时承担两件过去分裂的事】
//!   1. 宿主撤销游标 → 参数权威快照的映射（旧 `undo_journal`）；
//!   2. 参数手势的历史位置 → 权威快照（旧 `authority_history` / `block_edit_history`）。
//!
//! 两本账各自记一半时，撤销按钮走谁只能靠另一张位图去猜：
//! 同一个按钮位置可能由宿主撤，也可能由插件撤，而两边历史下标互不对应。
//! 现在只有这一本：宿主模式按 `host_entry` 解析，无宿主时按本地历史位置解析。
//!
//! 【为什么游标还要带 anchor】宿主的撤销栈在回退点截断：用户撤销到 k 之后再编辑，
//! 新条目会**占用** k+1。只看索引会把新条目当成旧条目，把已经被撤销的曲线“复活”。
//! 索引只是座位，真正的身份是每次参数手势写进项目状态（`P_EXT:HiFiShifterUndoAnchor`）
//! 的 token：同一个座位上 anchor 不同，说明那一条已经被宿主的新编辑顶掉了。
//! （REAPER 7.85 没有可用的逐条目状态读数：旧实现把状态当成索引的别名。）
//!
//! 【手势生命周期】`begin_gesture` 记录 pre（写前权威）；多段写只 `note_write` 更新
//! 同一个 pending 快照；`end_gesture` 才把这一步推入历史。`begin_gesture` 的
//! `autocommit` 为真时（checkpoint=true 的单命令写入）第一次 `note_write` 即提交。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::state_channel::EditState;

/// 参数历史能记多少条（WP-4：溢出时最旧 step 的 snapshot 接任 baseline）。
pub(crate) const PARAM_HISTORY_CAPACITY: usize = 100;

/// 一条参数历史：宿主条目 + 它**之后**的编辑权威快照。
pub(crate) struct ParamStep {
    /// 这一笔之后的**文档级**编辑权威。
    pub snapshot: Arc<EditState>,
    /// 手势名（`param_curve` …），只用于日志与撤销面板。
    pub label: String,
    /// 宿主撤销栈条目索引；`None` = 这一步还没被宿主看见（或不在宿主模式）。
    pub host_entry: Option<i32>,
    /// 与 `host_entry` 同一个宿主条目的**项目状态锚点**（`P_EXT:HiFiShifterUndoAnchor`）。
    ///
    /// 【为什么不能用索引当身份】REAPER 在回退点截断：撤销到 k 之后再编辑，新条目会
    /// 占用 k+1。索引相同而 anchor 不同 ⇒ 那个座位已经换了条目，旧快照必须丢掉。
    pub host_anchor: Option<u64>,
    /// 手势序号（单调；历史真正的键）。
    #[allow(dead_code)]
    pub gesture: u64,
    /// 本地（无宿主）历史的位置；只在该模式下有值（诊断 / 对账用）。
    #[allow(dead_code)]
    pub local_position: Option<usize>,
}

/// 游标读数：宿主索引 + 栈深度 + 当前项目状态的 anchor（真正的条目身份）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CursorReading {
    /// `Undo_GetCurEntry`：当前撤销条目索引（撤销时变小）。
    pub entry: i32,
    /// `Undo_GetNumEntries`：当前撤销栈的条目数（含初始状态）。
    pub num_entries: i32,
    /// 当前项目状态的 `P_EXT:HiFiShifterUndoAnchor` 值；`None` = 读不到。
    pub anchor: Option<u64>,
}

/// 一次待应用的撤销目标。
pub(crate) struct UndoApply {
    pub cursor: CursorReading,
    pub snapshot: Arc<EditState>,
    pub label: String,
    /// 目标 step 的手势号（`None` = 基线）。
    ///
    /// 【为什么不是 entry】索引会被宿主复用：拿 entry 去重迟早会把新条目误判成
    /// "上次已经应用过的那一条"。手势号只在我们的历史里单调，不受宿主复用影响。
    pub target: Option<u64>,
}

/// 一次 `record` 的结论（调用方据此打印“锚点是否前进”的读数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordOutcome {
    /// 给刚刚提交、尚无宿主条目的参数手势补上了宿主条目。
    Annotated { advanced: bool },
    /// 新记了一条宿主条目；`advanced` 为假表示条目索引没有前进。
    Recorded { advanced: bool },
}

impl RecordOutcome {
    /// 这一笔的宿主条目索引有没有真的前进（`Annotated` 也要如实算）。
    pub(crate) fn advanced(self) -> bool {
        match self {
            Self::Annotated { advanced } | Self::Recorded { advanced } => advanced,
        }
    }

    /// 是给已提交手势补的宿主条目，还是新记的一条。
    pub(crate) fn annotated(self) -> bool {
        matches!(self, Self::Annotated { .. })
    }
}

struct OpenGesture {
    id: u64,
    label: String,
    #[allow(dead_code)]
    pre: Arc<EditState>,
    post: Option<Arc<EditState>>,
    local_position: Option<usize>,
    autocommit: bool,
}

/// 有界的参数历史。**纯数据结构**：不碰文档、不碰宿主。
#[derive(Default)]
pub(crate) struct ParamHistory {
    steps: VecDeque<ParamStep>,
    /// 最旧记录**之前**的状态（“撤销掉第一笔”要回到的那一份）。
    baseline: Option<Arc<EditState>>,
    /// 最近一次开块**之前**抓到的权威；下一次 `record` 会把它当成基线。
    pre_block: Option<Arc<EditState>>,
    next_gesture: u64,
    open: Option<OpenGesture>,
    /// 已经应用到的游标（去重）。
    applied: Option<CursorReading>,
    /// 上一次**成功**应用的目标（同目标不重复应用；按手势号去重）。
    last_target: Option<Option<u64>>,
    /// 待应用的目标（应用失败时留着，下一拍重试）。
    pending: Option<CursorReading>,
    /// 因为“超出可撤销范围”而放弃的次数。
    unresolved: u64,
    /// 本地（无宿主撤销栈）历史位置 → 当时的编辑快照。
    local_snapshots: BTreeMap<usize, Arc<EditState>>,
    /// 本地历史里哪些位置是一次参数手势的落点（替代旧位图）。
    local_param_positions: BTreeSet<usize>,
}

impl ParamHistory {
    /// 还需要一份“第一笔之前”的基线吗。
    pub(crate) fn needs_baseline(&self) -> bool {
        self.baseline.is_none()
            && self.host_entry_count() == 0
            && self.pre_block.is_none()
            && self.open.is_none()
    }

    fn host_entry_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| step.host_entry.is_some())
            .count()
    }

    /// 记下“一个撤销块正要开”这一刻的权威。
    pub(crate) fn note_block_open(&mut self, pre: Arc<EditState>) {
        if self.pre_block.is_none() {
            self.pre_block = Some(pre);
        }
    }

    /// 记一条宿主块关块之后的快照。
    ///
    /// 【与旧 `undo_journal` 的差别】不再因为 `host_entry >= cursor.entry` 就把
    /// 上一条弹掉：锚点生效后每一次手势都有自己的条目索引。若条目没前进，说明
    /// （宿主没为这次块建档），这时**原位覆盖**并让调用方记一棵警告，而不是
    /// 悄悄把历史深度压回 1。
    pub(crate) fn record(
        &mut self,
        cursor: CursorReading,
        post: Arc<EditState>,
        label: &str,
    ) -> RecordOutcome {
        // ⓪ 宿主块已经关了、但手势还没被 end_undo_group 收口（关块在命令回执之前）：
        // 先把这一笔手势提交，再走下面的“标注宿主条目”路径 —— 否则会多记一条
        // 没有宿主条目的空步。
        if self.open.as_ref().is_some_and(|open| open.post.is_some()) {
            self.commit_open();
        }
        let previous_host_entry = self.steps.iter().rev().find_map(|s| s.host_entry);
        // anchor 是唯一的身份。读不到 anchor（写失败 / 旧工程 / 用户改过 P_EXT）时
        // 不得把这一步记成宿主条目 —— 否则下一次 observe 会拿「同索引」把它当旧条目
        // 复活。快照仍可留作一条没有宿主条目的本地 step。
        let Some(anchor) = cursor.anchor else {
            let merged = self.steps.back_mut().is_some_and(|last| {
                if last.host_entry.is_none() {
                    last.snapshot = post.clone();
                    if !label.is_empty() {
                        last.label = label.to_owned();
                    }
                    true
                } else {
                    false
                }
            });
            if !merged {
                self.next_gesture = self.next_gesture.saturating_add(1);
                self.steps.push_back(ParamStep {
                    snapshot: post,
                    label: label.to_owned(),
                    host_entry: None,
                    host_anchor: None,
                    gesture: self.next_gesture,
                    local_position: None,
                });
            }
            self.applied = Some(cursor);
            self.pending = None;
            return RecordOutcome::Recorded { advanced: false };
        };
        // ① 先看历史末尾是否有一条“还没有宿主条目”的参数手势 —— 这一笔就是它的。
        if self
            .steps
            .back()
            .is_some_and(|last| last.host_entry.is_none())
        {
            let Some(mut last) = self.steps.pop_back() else {
                return RecordOutcome::Recorded { advanced: false };
            };
            // 新条目占用了 cursor.entry：它及其之后的旧条目（含回退点被截断的 redo 分支）
            // 都不再属于这本历史。同索引同状态（宿主没推进）也按替换处理。
            while self
                .steps
                .back()
                .is_some_and(|step| step.host_entry.is_some_and(|entry| entry >= cursor.entry))
            {
                self.steps.pop_back();
            }
            last.host_entry = Some(cursor.entry);
            last.host_anchor = Some(anchor);
            last.snapshot = post;
            if !label.is_empty() {
                last.label = label.to_owned();
            }
            let gesture = last.gesture;
            self.steps.push_back(last);
            self.applied = Some(cursor);
            self.last_target = Some(Some(gesture));
            self.pending = None;
            let advanced = previous_host_entry.is_none_or(|previous| cursor.entry > previous);
            return RecordOutcome::Annotated { advanced };
        }
        // ② 宿主把新条目写进被撤销掉的位置：丢掉它之后的旧记录。
        while self
            .steps
            .back()
            .is_some_and(|step| step.host_entry.is_some_and(|entry| entry > cursor.entry))
        {
            self.steps.pop_back();
        }
        // ③ 同索引（宿主没推进）：**只有 anchor 相等才算同一条**。索引只是座位 ——
        // 座位上换了一个 anchor 就是另一个条目，旧快照必须丢掉。
        let mut same_seat = None;
        let mut stale_seat = false;
        if let Some(last) = self.steps.back_mut() {
            if last.host_entry == Some(cursor.entry) {
                if last.host_anchor == Some(anchor) {
                    last.snapshot = post.clone();
                    last.label = label.to_owned();
                    same_seat = Some(last.gesture);
                } else {
                    stale_seat = true;
                }
            }
        }
        if let Some(gesture) = same_seat {
            self.applied = Some(cursor);
            self.last_target = Some(Some(gesture));
            self.pending = None;
            return RecordOutcome::Recorded { advanced: false };
        }
        if stale_seat {
            self.steps.pop_back();
        }
        if self.host_entry_count() == 0 {
            self.baseline = self.pre_block.take();
        } else {
            self.pre_block = None;
        }
        self.next_gesture = self.next_gesture.saturating_add(1);
        let gesture = self.next_gesture;
        self.steps.push_back(ParamStep {
            snapshot: post,
            label: label.to_owned(),
            host_entry: Some(cursor.entry),
            host_anchor: Some(anchor),
            gesture,
            local_position: None,
        });
        while self.steps.len() > PARAM_HISTORY_CAPACITY {
            if let Some(dropped) = self.steps.pop_front() {
                self.baseline = Some(dropped.snapshot);
            }
        }
        self.applied = Some(cursor);
        self.last_target = Some(Some(gesture));
        self.pending = None;
        let advanced = previous_host_entry.is_none_or(|previous| cursor.entry > previous);
        RecordOutcome::Recorded { advanced }
    }

    /// 开始一次参数手势（`checkpoint_authority_step_as` 与 `begin_undo_group`）。
    pub(crate) fn begin_gesture(
        &mut self,
        label: &str,
        pre: Arc<EditState>,
        local_position: Option<usize>,
        autocommit: bool,
    ) -> u64 {
        if let Some(open) = self.open.as_mut() {
            if open.post.is_none() {
                open.pre = pre;
            }
            if local_position.is_some() {
                open.local_position = local_position;
            }
            return open.id;
        }
        self.next_gesture = self.next_gesture.saturating_add(1);
        let id = self.next_gesture;
        if self.baseline.is_none() && self.host_entry_count() == 0 {
            self.baseline = Some(pre.clone());
        }
        self.open = Some(OpenGesture {
            id,
            label: label.to_owned(),
            pre,
            post: None,
            local_position,
            autocommit,
        });
        id
    }

    /// 手势内又有写入：更新 pending 快照；`autocommit` 的手势在这里提交。
    pub(crate) fn note_write(&mut self, post: Arc<EditState>) {
        if let Some(open) = self.open.as_mut() {
            open.post = Some(post.clone());
            if open.autocommit {
                self.commit_open();
            }
            return;
        }
        // 没有显式手势：并入最近一步 —— 但只限它**还没有宿主条目**的那一笔
        // （同一命令里的后续写入，例如一次导入的多个窗口）。
        if let Some(last) = self.steps.back_mut() {
            if last.host_entry.is_none() {
                last.snapshot = post;
                return;
            }
        }
        // 上一笔已经有自己的宿主条目：这是新的一步。没有显式 begin（例如某个
        // `checkpoint:false` 的续写）时按单命令手势处理，宿主块关闭后由 `record`
        // 补上条目（与 autocommit 手势同一条路）。
        self.next_gesture = self.next_gesture.saturating_add(1);
        let gesture = self.next_gesture;
        let label = self
            .steps
            .back()
            .map(|step| step.label.clone())
            .unwrap_or_default();
        self.steps.push_back(ParamStep {
            snapshot: post,
            label,
            host_entry: None,
            host_anchor: None,
            gesture,
            local_position: None,
        });
        while self.steps.len() > PARAM_HISTORY_CAPACITY {
            if let Some(dropped) = self.steps.pop_front() {
                self.baseline = Some(dropped.snapshot);
            }
        }
    }

    /// 结束当前手势并提交（空手势不产生步骤）。
    pub(crate) fn end_gesture(&mut self) -> bool {
        if self.open.is_none() {
            return false;
        }
        self.commit_open();
        true
    }

    fn commit_open(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let Some(post) = open.post else {
            // 空手势：没有写入，不产生 Step，也不产生宿主锚点。
            return;
        };
        if let Some(position) = open.local_position {
            self.local_param_positions.insert(position);
            self.local_snapshots.insert(position, post.clone());
        }
        self.steps.push_back(ParamStep {
            snapshot: post,
            label: open.label,
            host_entry: None,
            host_anchor: None,
            gesture: open.id,
            local_position: open.local_position,
        });
        while self.steps.len() > PARAM_HISTORY_CAPACITY {
            if let Some(dropped) = self.steps.pop_front() {
                self.baseline = Some(dropped.snapshot);
            }
        }
    }

    /// 本地历史位置 `position` 上的快照（用于无宿主撤销栈的宿主）。
    pub(crate) fn local_snapshot(&self, position: usize) -> Option<Arc<EditState>> {
        self.local_snapshots.get(&position).cloned()
    }

    /// 记下本地历史位置 `position` 对应的快照。
    pub(crate) fn set_local_snapshot(&mut self, position: usize, snapshot: Arc<EditState>) {
        self.local_snapshots.insert(position, snapshot);
    }

    /// 本地历史淘汰了 `evicted` 条：键整体左移（与旧 `shift_history_keys` 同一理由）。
    pub(crate) fn shift_local_keys(&mut self, evicted: usize) {
        if evicted == 0 {
            return;
        }
        let previous = std::mem::take(&mut self.local_snapshots);
        for (index, value) in previous {
            if let Some(next) = index.checked_sub(evicted) {
                self.local_snapshots.insert(next, value);
            }
        }
        let positions = std::mem::take(&mut self.local_param_positions);
        for position in positions {
            if let Some(next) = position.checked_sub(evicted) {
                self.local_param_positions.insert(next);
            }
        }
    }

    /// 本地历史表剪到与时间线上限同长。
    pub(crate) fn prune_local_snapshots(&mut self, limit: usize) {
        while self.local_snapshots.len() > limit {
            let Some(oldest) = self.local_snapshots.keys().next().copied() else {
                break;
            };
            self.local_snapshots.remove(&oldest);
        }
        while self.local_param_positions.len() > limit {
            let Some(oldest) = self.local_param_positions.iter().next().copied() else {
                break;
            };
            self.local_param_positions.remove(&oldest);
        }
    }

    /// 本地历史位置 `position` 是不是一次参数手势的落点。
    pub(crate) fn is_local_param_position(&self, position: usize) -> bool {
        self.local_param_positions.contains(&position)
    }

    /// 观察一次宿主游标读数。
    ///
    /// 【判据只有一条】索引只是座位，anchor 才是条目身份。这里做两件剪枝：
    /// 1. `num_entries` 之外的 step 已经不在宿主的栈上（回退后被新编辑截断）；
    /// 2. 同一个座位上 anchor 不等 ⇒ 那一格已经换了条目，它及其后的 redo 分支一起丢。
    pub(crate) fn observe(&mut self, cursor: CursorReading) {
        if self.applied == Some(cursor) {
            return;
        }
        if self.host_entry_count() == 0 && self.baseline.is_none() {
            self.applied = Some(cursor);
            return;
        }
        // 1) 宿主栈回退后又被新编辑截断：索引 >= num_entries 的 step 已不在栈上。
        while self.steps.back().is_some_and(|step| {
            step.host_entry
                .is_some_and(|entry| entry >= cursor.num_entries)
        }) {
            self.steps.pop_back();
        }
        // 2) 索引只是座位：同座位上的 step 只有 anchor 相等才能证明还是它。
        if let Some(position) = self
            .steps
            .iter()
            .position(|step| step.host_entry == Some(cursor.entry))
        {
            if self.steps[position].host_anchor.is_none()
                || self.steps[position].host_anchor != cursor.anchor
            {
                // 同索引但 anchor 不同：那一条已被宿主的新编辑顶掉，它之后的
                // redo 分支也随宿主栈一起截断。
                self.steps.truncate(position);
            }
        }
        self.pending = Some(cursor);
    }

    /// 取出待应用的目标并解析出它对应的快照。
    pub(crate) fn take_pending(&mut self) -> (Option<UndoApply>, bool) {
        let Some(cursor) = self.pending.take() else {
            return (None, false);
        };
        match self.resolve(&cursor) {
            Some((snapshot, label, target)) => {
                if self.last_target == Some(target) {
                    self.applied = Some(cursor);
                    return (None, false);
                }
                (
                    Some(UndoApply {
                        cursor,
                        snapshot,
                        label,
                        target,
                    }),
                    false,
                )
            }
            None => {
                self.unresolved = self.unresolved.saturating_add(1);
                self.applied = Some(cursor);
                (None, true)
            }
        }
    }

    /// 把游标读数解析成它对应的快照。
    ///
    /// 【唯一身份】anchor 命中才算；**绝不用 `host_entry <= entry` 兜底**（那正是
    /// “撤销后宿主编辑复用索引→旧曲线复活”的根因）。anchor 读不到 / 不匹配 → 回到
    /// baseline（fail closed），最多一次撤销不动，绝不把旧快照装回去。
    fn resolve(&self, cursor: &CursorReading) -> Option<(Arc<EditState>, String, Option<u64>)> {
        if let Some(anchor) = cursor.anchor {
            if let Some(found) = self.steps.iter().rev().find(|candidate| {
                candidate.host_anchor == Some(anchor)
                    && candidate
                        .host_entry
                        .is_some_and(|known| known <= cursor.entry)
            }) {
                return Some((
                    found.snapshot.clone(),
                    found.label.clone(),
                    Some(found.gesture),
                ));
            }
        }
        self.baseline
            .clone()
            .map(|snapshot| (snapshot, "baseline".to_owned(), None))
    }

    pub(crate) fn note_applied(&mut self, apply: &UndoApply) {
        self.applied = Some(apply.cursor);
        self.last_target = Some(apply.target);
    }

    pub(crate) fn requeue(&mut self, apply: &UndoApply) {
        if self.pending.is_none() {
            self.pending = Some(apply.cursor);
        }
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn unresolved(&self) -> u64 {
        self.unresolved
    }

    /// 历史里的步骤数（诊断读数）。
    pub(crate) fn len(&self) -> usize {
        self.steps.len()
    }

    pub(crate) fn clear(&mut self) {
        self.steps.clear();
        self.baseline = None;
        self.pre_block = None;
        self.open = None;
        self.applied = None;
        self.last_target = None;
        self.pending = None;
        self.local_snapshots.clear();
        self.local_param_positions.clear();
    }
}

#[cfg(test)]
mod tests;
