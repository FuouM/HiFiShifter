/**
 * Timeline render kernel · box-selection geometry.
 * Rule: rectangles are normalized (direction-independent) and intersection is a closed interval (touching counts as a hit).
 * Design notes: docs/frontend/components/layout/timeline/kernel/interaction/boxSelection.md
 */

/** 内容坐标下的矩形边界。 */
export interface BoxBounds {
    readonly left: number;
    readonly top: number;
    readonly right: number;
    readonly bottom: number;
}

/**
 * 由起止点构造规范化矩形。
 *
 * @param startContentX 起点内容坐标 x。
 * @param startContentY 起点内容坐标 y。
 * @param currentContentX 当前点内容坐标 x。
 * @param currentContentY 当前点内容坐标 y。
 * @returns 规范化后的矩形（left <= right、top <= bottom）。
 */
export function resolveBoxBounds(
    startContentX: number,
    startContentY: number,
    currentContentX: number,
    currentContentY: number,
): BoxBounds {
    const x1 = Number.isFinite(startContentX) ? startContentX : 0;
    const y1 = Number.isFinite(startContentY) ? startContentY : 0;
    const x2 = Number.isFinite(currentContentX) ? currentContentX : 0;
    const y2 = Number.isFinite(currentContentY) ? currentContentY : 0;
    return {
        left: Math.min(x1, x2),
        right: Math.max(x1, x2),
        top: Math.min(y1, y2),
        bottom: Math.max(y1, y2),
    };
}

/** clip 的矩形相交判定参数。 */
export interface ClipBoxIntersectArgs {
    readonly box: BoxBounds;
    readonly clipStartSec: number;
    readonly clipLengthSec: number;
    /** clip 所在轨道下标。 */
    readonly trackIndex: number;
    readonly pxPerSec: number;
    readonly rowHeight: number;
}

/**
 * 判定 clip 的矩形是否与框相交（闭区间，相切即命中）。
 *
 * @param args 判定参数。
 * @returns 相交时为 true。
 */
export function clipIntersectsBox(args: ClipBoxIntersectArgs): boolean {
    const pxPerSec = Number.isFinite(args.pxPerSec) && args.pxPerSec > 0 ? args.pxPerSec : 0;
    if (pxPerSec <= 0 || args.trackIndex < 0) return false;
    const rowHeight = Number.isFinite(args.rowHeight) && args.rowHeight > 0 ? args.rowHeight : 1;
    const clipLeft = args.clipStartSec * pxPerSec;
    const clipRight = (args.clipStartSec + Math.max(0, args.clipLengthSec)) * pxPerSec;
    const clipTop = args.trackIndex * rowHeight;
    const clipBottom = clipTop + rowHeight;
    if (clipRight < args.box.left || clipLeft > args.box.right) return false;
    if (clipBottom < args.box.top || clipTop > args.box.bottom) return false;
    return true;
}
