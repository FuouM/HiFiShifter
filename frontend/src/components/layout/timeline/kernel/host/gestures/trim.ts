/**
 * Timeline kernel host · trim gesture (drag a clip's left / right edge): start from a
 * pending press, per-frame preview, finalize (commit or roll back) and cancel.
 */
import {
    anchoredDeltaSec,
    deltaSecToContentPx,
    pointerSecAt,
} from "../../../runtime/dragAnchor.js";
import { resolveTrimEdge } from "../../interaction/dragGeometry";
import type { TimelineHostContext } from "../hostContext";
import { dragModifiersOf } from "./dragModifiers";
import type { ClipTrimGesture, PendingSelectGesture } from "./gestureTypes";

/**
 * Upgrade a pending press on a clip edge (past the drag threshold) into a trim.
 *
 * @param pending The pending press (`region` is `left-edge` or `right-edge`).
 * @returns The trim gesture; the "last" geometry starts at the origin.
 */
export function beginTrimGesture(pending: PendingSelectGesture): ClipTrimGesture {
    return {
        kind: "clip-trim",
        clipId: pending.clipId,
        edge: pending.region === "left-edge" ? "left" : "right",
        startPointerSec: pending.startPointerSec,
        startPxPerSec: pending.startPxPerSec,
        originStartSec: pending.originStartSec,
        originLengthSec: pending.lengthSec,
        lastDeltaSec: Number.NaN,
        lastStartSec: pending.originStartSec,
        lastLengthSec: pending.lengthSec,
    };
}

/** Trim gesture operations. */
export interface TrimGestureOps {
    applyTrimPreview(event: PointerEvent): void;
    finalizeTrimGesture(cancelled: boolean): void;
}

/**
 * Create the trim gesture operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createTrimGestureOps(h: TimelineHostContext): TrimGestureOps {
    const { container, interactions, scroll, state } = h;

    /**
     * 计算并派发一次 trim 预览（拖拽边缘期间每帧调用）。
     *
     * 流程：内容坐标位移 → `resolveTrimEdge`（新起始时间 + 新长度 + 最小长度
     * 钳制）→ 与上次值比较去重 → 回调。
     *
     * @param event 指针事件。
     * @returns 无返回值。
     */
    function applyTrimPreview(event: PointerEvent): void {
        if (state.gesture.kind !== "clip-trim") return;
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        const result = resolveTrimEdge({
            edge: state.gesture.edge,
            deltaContentXPx: deltaSecToContentPx(
                anchoredDeltaSec({
                    // 锚点 = 被拖的**那条边**：左边缘就是 clip 起点，右边缘是起点+长度。
                    // 拖拽中被抓住的正是这条边，它必须始终贴在光标下的同一处。
                    anchorSec:
                        state.gesture.edge === "left"
                            ? state.gesture.originStartSec
                            : state.gesture.originStartSec + state.gesture.originLengthSec,
                    startPointerSec: state.gesture.startPointerSec,
                    startPxPerSec: state.gesture.startPxPerSec,
                    pointerSec: pointerSecAt({
                        scrollLeftPx: view.scrollLeft,
                        pxPerSec: view.pxPerSec,
                        clientX: event.clientX,
                        rectLeft: rect.left,
                    }),
                    pxPerSec: view.pxPerSec,
                }),
                view.pxPerSec,
            ),
            pxPerSec: view.pxPerSec,
            startSec: state.gesture.originStartSec,
            lengthSec: state.gesture.originLengthSec,
            // 最小长度 0（旧实现 `useEditDrag` 的 `minLen = 0.0`，可裁到极限）；
            // 右边界**不**钳到工程末端——越界由 `moveClipStart` 自动扩展工程时长。
            minLengthSec: 0,
        });
        if (result.deltaSec === state.gesture.lastDeltaSec) return;
        state.gesture.lastDeltaSec = result.deltaSec;
        state.gesture.lastStartSec = result.startSec;
        state.gesture.lastLengthSec = result.lengthSec;
        interactions?.onTrimPreview?.({
            clipId: state.gesture.clipId,
            edge: state.gesture.edge,
            startSec: result.startSec,
            lengthSec: result.lengthSec,
            deltaSec: result.deltaSec,
            modifiers: dragModifiersOf(event),
        });
    }

    /**
     * Commit (or roll back) the trim with the last previewed geometry.
     *
     * Also used by Esc / external cancel with `cancelled = true`.
     *
     * @param cancelled true = roll back instead of committing.
     */
    function finalizeTrimGesture(cancelled: boolean): void {
        if (state.gesture.kind !== "clip-trim") return;
        interactions?.onTrimCommit?.({
            clipId: state.gesture.clipId,
            edge: state.gesture.edge,
            startSec: state.gesture.lastStartSec,
            lengthSec: state.gesture.lastLengthSec,
            cancelled,
        });
    }

    return { applyTrimPreview, finalizeTrimGesture };
}
