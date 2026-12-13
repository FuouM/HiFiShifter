/**
 * Timeline kernel host · clip move gesture: start from a pending press, per-frame
 * preview (time delta + target track), finalize (commit or roll back) and cancel.
 */
import { NEW_TRACK_SENTINEL } from "../../../constants";
import {
    anchoredDeltaSec,
    deltaSecToContentPx,
    pointerSecAt,
} from "../../../runtime/dragAnchor.js";
import { resolveDragDelta } from "../../interaction/dragGeometry";
import type { TimelineHostContext } from "../hostContext";
import type { KernelDragModifiers } from "../hostTypes";
import { dragModifiersOf } from "./dragModifiers";
import type { ClipDragGesture, GestureEndEvent, PendingSelectGesture } from "./gestureTypes";

/**
 * Upgrade a pending clip press (past the drag threshold) into a move gesture.
 *
 * @param pending The pending press.
 * @returns The move gesture, starting with zero delta on the origin track.
 */
export function beginMoveGesture(pending: PendingSelectGesture): ClipDragGesture {
    const originTrackId = pending.originTrackId;
    return {
        kind: "clip-drag",
        clipId: pending.clipId,
        startPointerSec: pending.startPointerSec,
        startPxPerSec: pending.startPxPerSec,
        startContentY: pending.startContentY,
        startClientX: pending.startClientX,
        originStartSec: pending.originStartSec,
        originTrackId,
        lengthSec: pending.lengthSec,
        lastDeltaSec: 0,
        lastRawDeltaSec: 0,
        lastTargetTrackId: originTrackId,
    };
}

/** Move gesture operations. */
export interface MoveGestureOps {
    applyDragPreview(event: PointerEvent): void;
    finalizeMoveGesture(event: GestureEndEvent, cancelled: boolean): void;
    cancelMoveGesture(mods: KernelDragModifiers): void;
}

/**
 * Create the move gesture operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createMoveGestureOps(h: TimelineHostContext): MoveGestureOps {
    const { container, data, interactions, scroll, state } = h;

    /**
     * 计算并派发一次拖拽预览（拖拽期间每帧调用）。
     *
     * 流程：内容坐标位移 → `resolveDragDelta`（时间位移，仅下界 0）→
     * 指针行解析落点轨道 → 与上次值比较去重 → 回调。
     *
     * 特殊说明：去重是必要的——调用方每次预览都写 Redux，而 Redux 变更会触发
     * 内核重建几何；不去重时指针静止也会持续重建。
     *
     * @param event 指针事件。
     * @returns 无返回值。
     */
    function applyDragPreview(event: PointerEvent): void {
        if (state.gesture.kind !== "clip-drag") return;
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        const d = data();
        const contentY = view.scrollTop + (event.clientY - rect.top);
        const delta = resolveDragDelta({
            deltaContentXPx: deltaSecToContentPx(
                anchoredDeltaSec({
                    // 锚点 = clip 起点：用户抓的是 clip 的**某一点**（可能离起点几百像素），
                    // 那个点必须始终贴在光标下（见 `anchoredDeltaSec`）。
                    anchorSec: state.gesture.originStartSec,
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
            // 不传 projectSec / lengthSec：右移**不再**被工程末端钳制（该上界是
            // 自指边界，会让自动扩展永不触发，表现为"向右拖有隐形边界"）。
            // 工程时长增长交给面板的 moveClipStart 与后端 ensure_project_end_sec。
        });
        /*
         * Target row follows the pointer exactly. There is no row snap and no
         * row highlight: vertical movement only chooses the destination track,
         * while horizontal alignment is owned by the panel's drag-origin snap.
         */
        const rowHeight = Math.max(1, view.rowHeight);
        const rowIndex = Math.min(
            d.tracks.length,
            Math.max(0, Math.floor(Math.max(0, contentY) / rowHeight)),
        );
        const targetTrackId =
            rowIndex >= d.tracks.length
                ? NEW_TRACK_SENTINEL
                : (d.tracks[rowIndex]?.id ?? state.gesture.lastTargetTrackId);
        const effectiveDeltaSec = delta.deltaSec;
        const effectiveRawDeltaSec = delta.rawDeltaSec;

        if (
            effectiveDeltaSec === state.gesture.lastDeltaSec &&
            effectiveRawDeltaSec === state.gesture.lastRawDeltaSec &&
            targetTrackId === state.gesture.lastTargetTrackId
        ) {
            return;
        }
        state.gesture.lastDeltaSec = effectiveDeltaSec;
        state.gesture.lastRawDeltaSec = effectiveRawDeltaSec;
        state.gesture.lastTargetTrackId = targetTrackId;
        interactions?.onDragPreview?.({
            clipId: state.gesture.clipId,
            deltaSec: effectiveDeltaSec,
            rawDeltaSec: effectiveRawDeltaSec,
            targetTrackId,
            modifiers: dragModifiersOf(event),
        });
    }

    /**
     * Commit (or roll back) the move when the pointer is released.
     *
     * @param event Release event (its modifiers are reported with the commit).
     * @param cancelled true = roll back instead of committing.
     */
    function finalizeMoveGesture(event: GestureEndEvent, cancelled: boolean): void {
        if (state.gesture.kind !== "clip-drag") return;
        interactions?.onDragCommit?.({
            clipId: state.gesture.clipId,
            deltaSec: state.gesture.lastDeltaSec,
            targetTrackId: state.gesture.lastTargetTrackId,
            cancelled,
            modifiers: dragModifiersOf(event),
        });
    }

    /**
     * Roll the move back (Esc / external cancel).
     *
     * @param mods Modifier snapshot to report with the rollback.
     */
    function cancelMoveGesture(mods: KernelDragModifiers): void {
        if (state.gesture.kind !== "clip-drag") return;
        interactions?.onDragCommit?.({
            clipId: state.gesture.clipId,
            deltaSec: state.gesture.lastDeltaSec,
            targetTrackId: state.gesture.lastTargetTrackId,
            cancelled: true,
            modifiers: mods,
        });
    }

    return { applyDragPreview, finalizeMoveGesture, cancelMoveGesture };
}
