/**
 * Viewport commit criterion (kernel → React).
 * Rule: commit `pxPerSec` and `scrollLeft` as one pair whenever either changes.
 * Design notes: docs/frontend/components/layout/timeline/runtime/viewportCommit.md
 */

/** 可提交的视口对。 */
export interface CommittableViewport {
    /** 水平滚动位置（CSS px）。 */
    scrollLeftPx: number;
    /** 每秒像素数。 */
    pxPerSec: number;
}

/**
 * 判定本次绘制是否需要把视口提交给 React。
 *
 * @param view 本帧的视口真值。
 * @param last 上次提交的视口（首次调用时两字段为 `NaN`，必然判为需要提交）。
 * @param scrollStepPx 水平位置的量化步长（死区）。
 * @returns 位置跨过死区**或**缩放发生变化时为 true。
 */
export function shouldCommitViewport(
    view: CommittableViewport,
    last: CommittableViewport,
    scrollStepPx: number,
): boolean {
    // 取反写法：`NaN`（"从未提交"）必须判为"需要提交"——直接写
    // `Math.abs(a - b) > eps` 会把首次调用判成"无需提交"，标尺刻度便永远停在
    // 初始视口（与宿主 `shouldWrite` 同一口径）。
    const scrollMoved = !(Math.abs(view.scrollLeftPx - last.scrollLeftPx) <= scrollStepPx);
    // 缩放是比例量，用相对容差（与 `scrollKernel` 的 `zoomEquals` 同一口径）；
    // `last.pxPerSec` 为 NaN 时容差也是 NaN，取反写法同样判为"需要提交"。
    const zoomEpsilon = Math.abs(last.pxPerSec) * 1e-9;
    const zoomChanged = !(Math.abs(view.pxPerSec - last.pxPerSec) <= zoomEpsilon);
    return scrollMoved || zoomChanged;
}
