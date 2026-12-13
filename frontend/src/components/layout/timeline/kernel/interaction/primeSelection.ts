/**
 * Timeline render kernel · selection collapse decision at drag start (`shouldCollapseStaleSelectionOnDrag`).
 * Rule: depends on the selection source (`selectionIntentional`); collapse only for action-driven bulk fills, decided at drag upgrade, not at press.
 * Design notes: docs/frontend/components/layout/timeline/kernel/interaction/primeSelection.md
 */

/** 收敛判定入参。 */
export interface CollapseStaleSelectionArgs {
    /**
     * 是否按住了**多选切换键**（`modifier.clipMultiSelectToggle`，默认 Ctrl/⌘）。
     *
     * 该键同时是复制拖拽键（`modifier.clipCopyDrag`）：按住时要把**整组**复制
     * 出去，收敛会让副本少成员，因此不收敛。
     */
    readonly multiSelectToggleActive: boolean;
    /**
     * 当前多选集合是否来自**用户显式选择**动作。
     *
     * `false` = 由导入 / 粘贴 / 分割 / 打开工程 / 复制拖拽等动作批量填充，
     * 不代表用户想整组拖动（见文件头）。
     */
    readonly selectionIntentional: boolean;
    /** 当前多选集合的大小。 */
    readonly multiSelectionSize: number;
    /** 被抓住（锚点）的 clip 是否在多选集合内。 */
    readonly anchorInMultiSelection: boolean;
}

/**
 * 判断拖拽起手时是否应当收敛为「只移动被抓住的那一个」。
 *
 * 流程（任一条件不满足即不收敛）：
 * 1. 按住多选切换键（Ctrl/⌘）→ 不收敛（复制拖拽要整组复制）；
 * 2. 选区来自用户显式选择 → 不收敛（整组移动是既有功能）；
 * 3. 集合 <= 1 个成员 → 不收敛（参与者本就只有它）；
 * 4. 锚点**不在**集合内 → 不收敛（`resolveKernelEditParticipants` 已经只取锚点，
 *    无需额外动作）；
 * 5. 其余（集合 > 1、锚点在集合内、选区来自动作填充）→ **收敛**。
 *
 * 特殊说明：判定**不看 Shift**。Shift 的 click 语义（范围选择）与 drag 语义
 * （免吸附）分属不同类型，拖拽路径只认后者，而后者不影响选区（见文件头）。
 *
 * @param args 见 `CollapseStaleSelectionArgs`。
 * @returns 需要收敛时为 true。
 */
export function shouldCollapseStaleSelectionOnDrag(args: CollapseStaleSelectionArgs): boolean {
    if (args.multiSelectToggleActive) return false;
    if (args.selectionIntentional) return false;
    if (args.multiSelectionSize <= 1) return false;
    if (!args.anchorInMultiSelection) return false;
    return true;
}
