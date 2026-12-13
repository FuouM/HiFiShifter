/**
 * Operand resolution for "split at playhead", the only copy in the whole app.
 * Rule: menu enablement, key ops and execution all share one interval comparison with one precision.
 * Design notes: docs/frontend/components/layout/timeline/splitTargets.md
 */

/**
 * 分割留白（秒）。
 *
 * 必须与后端 `TimelineState::split_clip` 的 `1e-6` 边沿判定一致
 * （`split <= start + 1e-6 || split >= end - 1e-6` 视为不可分割），
 * 否则前端会送出一批注定被后端丢弃的 id。
 */
export const SPLIT_EDGE_EPSILON_SEC = 1e-6;

/** 播放头是否**严格落在** Clip 内部（可分割）。 */
export function isClipSplittableAtSec(
    clip: { startSec: number; lengthSec: number },
    splitSec: number,
): boolean {
    return (
        splitSec > clip.startSec + SPLIT_EDGE_EPSILON_SEC &&
        splitSec < clip.startSec + clip.lengthSec - SPLIT_EDGE_EPSILON_SEC
    );
}

export interface SplitTargets {
    ids: string[];
    /** `selection` = 有选区（走原判断逻辑）；`playhead` = 无选区，取播放头处的全部。 */
    source: "selection" | "playhead";
}

/**
 * 解析分割的操作数。
 *
 * - **有选区**（多选或单选）→ 原样返回选区内的存活 id（既有行为不变）；
 * - **无选区** → 返回时间线上**所有**在 `splitSec` 处可分割的 Clip id。
 *
 * 无选区时取全部（而不是"当前选中轨道"）：播放头是全局概念，按轨道裁剪
 * 会让"我按了分割，这条轨道为什么没动"成为新的困惑；且时间线的"轨道选中"
 * 同时承担参数编辑器的换轨语义，不适合兼任分割作用域。
 */
export function resolveSplitTargetsAtSec(args: {
    clips: ReadonlyArray<{ id: string; startSec: number; lengthSec: number }>;
    splitSec: number;
    selectedIds: readonly string[];
}): SplitTargets {
    const liveSelected = args.selectedIds.filter((id) => args.clips.some((clip) => clip.id === id));
    if (liveSelected.length > 0) {
        return { ids: [...liveSelected], source: "selection" };
    }
    return {
        ids: args.clips
            .filter((clip) => isClipSplittableAtSec(clip, args.splitSec))
            .map((clip) => clip.id),
        source: "playhead",
    };
}

/**
 * 解析分割操作数，并给出**真正落点**（含 razor 吸附）。
 *
 * 【为什么要两趟】吸附会移动落点，而吸附本身又需要知道"这次要切哪些 Clip"
 * （`snapTimelinePosition` 的 `selectedClipIds` 参与候选过滤）。于是：
 *   1. 用**未吸附**位置的候选做吸附上下文 → 得到真正落点；
 *   2. 按落点**重新解析**操作数 —— 否则网格把播放头挪过半格、落进一个原本
 *      不含播放头的 Clip 时，会出现"剃刀线画在这个 Clip 上却没有切它"。
 *
 * 有选区时第 2 步原样返回选区，因此这条路径与"吸附只在执行时发生"的既有
 * 行为完全一致。
 *
 * @param args.snap 吸附器：入参是第一趟的候选 id（作为吸附上下文），返回落点秒。
 *   注入而非直接调用 `snapTimelinePosition`，是为了让本函数保持纯函数可测。
 * @returns `ids` 为最终要分割的 Clip（可能为空）；`splitSec` 为落点。
 */
export function resolveSplitTargetsWithSnap(args: {
    clips: ReadonlyArray<{ id: string; startSec: number; lengthSec: number }>;
    playheadSec: number;
    selectedIds: readonly string[];
    snap: (contextIds: readonly string[]) => number;
}): SplitTargets & { splitSec: number } {
    const rawSplitSec = Math.max(0, Number(args.playheadSec ?? 0) || 0);
    const firstPass = resolveSplitTargetsAtSec({
        clips: args.clips,
        splitSec: rawSplitSec,
        selectedIds: args.selectedIds,
    });
    if (firstPass.ids.length === 0) {
        return { ids: [], splitSec: rawSplitSec, source: firstPass.source };
    }
    const splitSec = args.snap(firstPass.ids);
    const secondPass = resolveSplitTargetsAtSec({
        clips: args.clips,
        splitSec,
        selectedIds: args.selectedIds,
    });
    return { ids: secondPass.ids, splitSec, source: secondPass.source };
}
