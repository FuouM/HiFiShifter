/**
 * After recording, move the viewport to the span just recorded.
 * Rule: only zoom out when the span does not fit; never zoom in; consume the initial ticket on mount.
 * Design notes: docs/frontend/components/layout/timeline/hooks/useCaptureReveal.md
 */
import { useEffect, useRef } from "react";
import type React from "react";

import type { TimelineViewportAccess } from "./timelineViewportAccess";
import { getCaptureSnapshot, subscribeCapture } from "../../../../features/capture/captureStore";

/** 视口两侧各留的边距（视口宽度的比例）。 */
const MARGIN_RATIO = 0.06;
/** 区间下限（秒）：极短的录制也要给出一段可辨认的视野。 */
const MIN_SPAN_SEC = 0.5;

export function useCaptureReveal(
    viewportRef: React.MutableRefObject<TimelineViewportAccess | null>,
): void {
    const seen = useRef(getCaptureSnapshot().recordedToken);
    useEffect(() => {
        return subscribeCapture(() => {
            const snapshot = getCaptureSnapshot();
            if (snapshot.recordedToken === seen.current) return;
            seen.current = snapshot.recordedToken;
            const span = snapshot.recordedSpanSec;
            if (!span) return;
            revealSpan(viewportRef.current, span);
        });
    }, [viewportRef]);
}

/**
 * 把工程秒区间带进视野。
 *
 * 【为什么导出】它是这条通路唯一有几何计算的地方（缩放与居中的取舍），必须能被单测。
 */
export function revealSpan(viewport: TimelineViewportAccess | null, span: [number, number]): void {
    // 【为什么只在内核模式下做】旧模式的缩放要先提交 React state 再写 scrollLeft
    // （见 `TimelineViewportAccess.setZoomAndScroll` 的说明），一次原子写入在那里不成立。
    if (!viewport || !viewport.isKernel()) return;
    const pxPerSec = viewport.getPxPerSec();
    const viewportWidth = viewport.getViewportWidth();
    if (!(pxPerSec > 0) || !(viewportWidth > 0)) return;
    const start = Math.max(0, Math.min(span[0], span[1]));
    const end = Math.max(span[0], span[1]);
    const length = Math.max(end - start, MIN_SPAN_SEC);
    const margin = viewportWidth * MARGIN_RATIO;
    const fit = (viewportWidth - margin * 2) / length;
    // 只缩小不放大：`fit > pxPerSec` 时保持用户当前的缩放。
    const target = Math.min(pxPerSec, fit);
    const center = ((start + end) / 2) * target;
    viewport.setZoomAndScroll(target, center - viewportWidth / 2);
}
