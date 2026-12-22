/**
 * Shared horizontal viewport · decision "should this frame notify the panel".
 * Rule: the dedup key is the whole `{scrollLeft, pxPerSec}` pair, never position alone.
 * Design notes: docs/frontend/components/layout/timeline/runtime/sharedViewportNotify.md
 */
export function shouldNotifySharedViewport(args: {
    /** 本帧的水平位置（内核真值，CSS px）。 */
    scrollLeftPx: number;
    /** 本帧的水平缩放（内核真值，CSS px/秒）。 */
    pxPerSec: number;
    /** 上一次已通知的水平位置（`NaN` = 从未通知）。 */
    lastScrollLeftPx: number;
    /** 上一次已通知的水平缩放（`NaN` = 从未通知）。 */
    lastPxPerSec: number;
}): boolean {
    return args.scrollLeftPx !== args.lastScrollLeftPx || args.pxPerSec !== args.lastPxPerSec;
}
