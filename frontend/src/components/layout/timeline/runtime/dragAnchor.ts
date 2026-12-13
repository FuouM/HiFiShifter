/**
 * Drag anchor conversion: viewport + pointer screen position → time, keeping the grab offset constant.
 * Rule: subtract start and current points in time, and keep the grab offset constant in screen pixels.
 * Design notes: docs/frontend/components/layout/timeline/runtime/dragAnchor.md
 */

/**
 * 指针所在的**内容时间**（秒）。
 *
 * @param args.scrollLeftPx 当前水平滚动量（**绘制坐标**，含小数）。
 * @param args.pxPerSec 当前水平缩放（每秒像素）。
 * @param args.clientX 指针屏幕 x（CSS px）。
 * @param args.rectLeft 视口内容区左缘的屏幕 x（CSS px）。
 */
export function pointerSecAt(args: {
    scrollLeftPx: number;
    pxPerSec: number;
    clientX: number;
    rectLeft: number;
}): number {
    const pxPerSec = args.pxPerSec > 0 && Number.isFinite(args.pxPerSec) ? args.pxPerSec : 1;
    return (args.scrollLeftPx + (args.clientX - args.rectLeft)) / pxPerSec;
}

/**
 * 指针相对手势起点的位移（**秒**）。
 *
 * @param startPointerSec 按下时指针所在的时间（`pointerSecAt` 的按下时读数）。
 * @param pointerSec 当前指针所在的时间。
 */
export function dragDeltaSec(startPointerSec: number, pointerSec: number): number {
    if (!Number.isFinite(startPointerSec) || !Number.isFinite(pointerSec)) return 0;
    return pointerSec - startPointerSec;
}

/**
 * 位移的"内容像素"表达（按**当前**缩放折算）。
 *
 * 下游的几何纯函数（`resolveDragDelta` / `resolveTrimEdge` / `resolveFadeDrag`）按
 * `deltaContentXPx / pxPerSec` 还原秒数，因此这里乘回当前缩放即可保持它们的语义不变。
 */
export function deltaSecToContentPx(deltaSec: number, pxPerSec: number): number {
    const safe = pxPerSec > 0 && Number.isFinite(pxPerSec) ? pxPerSec : 1;
    return deltaSec * safe;
}

/** 非负有限数（缩放的安全除数）。 */
function safeScale(pxPerSec: number): number {
    return pxPerSec > 0 && Number.isFinite(pxPerSec) ? pxPerSec : 1;
}

/**
 * 手势位移（**秒**）：时间差 + 抓取偏移修正（锚点跟随光标，偏移按**屏幕像素**恒定）。
 *
 * 语义等价于"锚点的新位置 = 指针时间 − 抓取偏移（按当前缩放折算）"，只是以
 * **位移**的形式给出，好让调用方沿用 `对象起始值 + delta` 的既有写法。
 * 缩放在拖拽中不变时，结果与 `dragDeltaSec` **逐位相同**（修正项恒为 0）。
 *
 * @param args.anchorSec 被拖对象在该轴上的**锚点**（跟随光标的那个基准位置，秒）。
 * @param args.startPointerSec 按下时指针所在的时间。
 * @param args.startPxPerSec 按下时的缩放（把抓取偏移折算成像素用）。
 * @param args.pointerSec 当前指针所在的时间。
 * @param args.pxPerSec 当前缩放。
 * @returns 应当施加到锚点上的位移（秒）。
 */
export function anchoredDeltaSec(args: {
    anchorSec: number;
    startPointerSec: number;
    startPxPerSec: number;
    pointerSec: number;
    pxPerSec: number;
}): number {
    const { anchorSec, startPointerSec, pointerSec } = args;
    if (
        !Number.isFinite(anchorSec) ||
        !Number.isFinite(startPointerSec) ||
        !Number.isFinite(pointerSec)
    ) {
        return dragDeltaSec(startPointerSec, pointerSec);
    }
    // 抓取偏移（屏幕像素）：按下时"指针 − 锚点"的距离。与缩放无关，是本次手势的常量。
    const grabOffsetPx = (startPointerSec - anchorSec) * safeScale(args.startPxPerSec);
    return pointerSec - grabOffsetPx / safeScale(args.pxPerSec) - anchorSec;
}
