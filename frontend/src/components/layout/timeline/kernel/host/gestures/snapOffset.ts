/**
 * Timeline kernel host · snap offset handle gesture (drag the ◣ handle to move the
 * clip's snap offset): start from a pending press, preview, finalize.
 */
import { dragDeltaSec, pointerSecAt } from "../../../runtime/dragAnchor.js";
import type { TimelineHostContext } from "../hostContext";
import { dragModifiersOf } from "./dragModifiers";
import type { PendingSelectGesture, SnapOffsetGesture } from "./gestureTypes";

/**
 * Upgrade a pending press on the snap offset handle (past the drag threshold).
 *
 * @param pending The pending press (`region` is `snap-offset-handle`).
 * @returns The snap offset gesture; `lastOffsetSec` is NaN until a real move.
 */
export function beginSnapOffsetGesture(pending: PendingSelectGesture): SnapOffsetGesture {
    return {
        kind: "snap-offset-drag",
        clipId: pending.clipId,
        startPointerSec: pending.startPointerSec,
        startClientX: pending.startClientX,
        originOffsetSec: pending.originSnapOffsetSec,
        lengthSec: pending.lengthSec,
        lastOffsetSec: Number.NaN,
    };
}

/**
 * Whether the snap offset handle has not yet moved far enough to start dragging.
 *
 * 起手阈值：旧实现 `useSnapOffsetDrag` 要求**水平**位移 >= 2px 才算拖拽
 * （`lastOffsetSec` 仍为 NaN 表示尚未起手）。纯纵向移动是 no-op ——
 * 否则上下抖一下就会写后端并留下一个撤销步。
 *
 * @param gesture Current snap offset gesture.
 * @param clientX Pointer x (viewport CSS px).
 * @returns true while the move is still below the start threshold.
 */
export function isSnapOffsetBelowStartThreshold(
    gesture: SnapOffsetGesture,
    clientX: number,
): boolean {
    return !Number.isFinite(gesture.lastOffsetSec) && Math.abs(clientX - gesture.startClientX) < 2;
}

/** Snap offset gesture operations. */
export interface SnapOffsetGestureOps {
    applySnapOffsetPreview(event: PointerEvent): void;
    finalizeSnapOffsetGesture(cancelled: boolean): void;
}

/**
 * Create the snap offset gesture operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createSnapOffsetGestureOps(h: TimelineHostContext): SnapOffsetGestureOps {
    const { container, interactions, scroll, state } = h;

    /**
     * 计算并派发一次吸附偏移预览（拖拽期间每帧调用）。
     *
     * 与旧实现同源：位移按 `pxPerSec` 换算为秒，叠加在按下时的偏移上。**不在此处
     * 吸附、也不钳制**——吸附引擎与边界都在面板侧（见 `onSnapOffsetPreview`）。
     *
     * @param event 指针事件。
     */
    function applySnapOffsetPreview(event: PointerEvent): void {
        if (state.gesture.kind !== "snap-offset-drag") return;
        if (isSnapOffsetBelowStartThreshold(state.gesture, event.clientX)) return;
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        // 【为什么这里仍用纯时间位移】同交叉点抓手：抓取点是 ◣ 手柄本身，抓取偏移
        // 可忽略；且 `originOffsetSec` 是**时长**而非位置，其锚点（clip 起点 + 偏移）
        // 未进快照（见 `anchoredDeltaSec`）。
        const deltaSec = dragDeltaSec(
            state.gesture.startPointerSec,
            pointerSecAt({
                scrollLeftPx: view.scrollLeft,
                pxPerSec: view.pxPerSec,
                clientX: event.clientX,
                rectLeft: rect.left,
            }),
        );
        const rawOffsetSec = state.gesture.originOffsetSec + deltaSec;
        if (rawOffsetSec === state.gesture.lastOffsetSec) return;
        state.gesture.lastOffsetSec = rawOffsetSec;
        interactions?.onSnapOffsetPreview?.({
            clipId: state.gesture.clipId,
            rawOffsetSec,
            modifiers: dragModifiersOf(event),
        });
    }

    /**
     * Commit (or roll back) the snap offset drag.
     *
     * Also used by Esc / external cancel with `cancelled = true`.
     *
     * @param cancelled true = roll back instead of committing.
     */
    function finalizeSnapOffsetGesture(cancelled: boolean): void {
        if (state.gesture.kind !== "snap-offset-drag") return;
        interactions?.onSnapOffsetCommit?.({
            clipId: state.gesture.clipId,
            cancelled,
            // 零位移单击：`lastOffsetSec` 从未被赋值（NaN）→ 未发生真实位移。
            // 与旧实现一致：单击不写后端、不产生 undo 步。
            changed: Number.isFinite(state.gesture.lastOffsetSec),
        });
    }

    return { applySnapOffsetPreview, finalizeSnapOffsetGesture };
}
