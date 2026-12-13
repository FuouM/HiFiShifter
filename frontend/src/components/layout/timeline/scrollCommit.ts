/**
 * Timeline kernel · quantized commit of the track header's "windowed scroll position".
 * Rule: the commit step must stay within the overscan budget (δ ≤ K × rh); use half of it for a 2× margin.
 * Design notes: docs/frontend/components/layout/timeline/scrollCommit.md
 */

/** 量化步长的入参。 */
export interface ScrollCommitStepArgs {
    /** 行高（CSS px）。 */
    readonly rowHeight: number;
    /** 窗口化的 overscan 行数（`computeVisibleTrackWindow` 的 `overscanRows`）。 */
    readonly overscanRows: number;
}

/**
 * 解析量化提交步长（CSS px）。
 *
 * 流程：安全预算 `overscanRows × rowHeight` → 取一半 → 下限钳到 1px。
 *
 * 特殊说明 1：**下限 1px 是必需的**。步长为 0 会让"是否跨过阈值"恒为真，
 * 每帧都提交，量化完全失效（且可能形成无限 rAF 循环）。
 *
 * 特殊说明 2：`rowHeight` / `overscanRows` 非法（非有限值、负数）时按下限处理，
 * 不抛异常——窗口化是渲染路径，不能因为上游量测异常而中断。
 *
 * @param args 行高与 overscan 行数。
 * @returns 提交步长（CSS px，≥ 1）。
 */
export function resolveScrollCommitStepPx(args: ScrollCommitStepArgs): number {
    const rowHeight = Number.isFinite(args.rowHeight) ? Math.max(0, args.rowHeight) : 0;
    const overscanRows = Number.isFinite(args.overscanRows) ? Math.max(0, args.overscanRows) : 0;
    // 安全预算的一半（见文件头推导）；下限 1px 保证阈值判定始终有效。
    return Math.max(1, (rowHeight * overscanRows) / 2);
}

/** 提交判定入参。 */
export interface ShouldCommitScrollArgs {
    /** 上一次真正提交给 React 的位置。 */
    readonly committedPx: number;
    /** 本帧的最新位置。 */
    readonly nextPx: number;
    /** 提交步长（来自 `resolveScrollCommitStepPx`）。 */
    readonly stepPx: number;
}

/**
 * 判定本帧是否应当把新位置提交给 React。
 *
 * 流程：任一入参非有限 → 不提交（保持既有渲染，避免 NaN 传染）；否则比较
 * 与上次提交值的差是否达到步长。
 *
 * 特殊说明 1：判据是「与**上次提交值**比较」，不是"与上一帧比较"。后者会让每帧
 * 的小位移都被判定为未达阈值而**永远不提交**（窗口化彻底停更），前者则保证滞后
 * 累积到步长即提交。
 *
 * 特殊说明 2：本函数**不做钳制**，也不关心方向——向后滚动同样适用（推导对称）。
 *
 * @param args 见 `ShouldCommitScrollArgs`。
 * @returns 应当提交时为 true。
 */
export function shouldCommitScroll(args: ShouldCommitScrollArgs): boolean {
    const step = args.stepPx;
    const committed = args.committedPx;
    const next = args.nextPx;
    // 显式守卫：语义上是"入参非法 → 不提交"，读代码时不必依赖 NaN 的比较语义。
    //
    // 特殊说明：**本守卫在行为上是冗余的**——`Math.abs(NaN - x) >= y` 恒为 false，
    // 去掉它结果完全相同（变异验证：删掉后 9 项用例全部照旧通过）。保留它是把意图
    // 写进代码；对应单测另配了"有限值应当提交"的对照，用来区分"守卫生效"与
    // "恒返回 false"——这两种情形都会让 NaN 用例通过。
    if (!Number.isFinite(step) || !Number.isFinite(committed) || !Number.isFinite(next)) {
        return false;
    }
    return Math.abs(next - committed) >= Math.max(0, step);
}
