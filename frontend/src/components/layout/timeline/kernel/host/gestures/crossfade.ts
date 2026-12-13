/**
 * Timeline kernel host · crossfade grip gesture (moves the earlier clip's right edge and
 * the later clip's left edge together): start, preview, finalize.
 */
import { isModifierActive } from "../../../../../../features/keybindings/keybindingsSlice";
import { dragDeltaSec, pointerSecAt } from "../../../runtime/dragAnchor.js";
import type { TimelineHostContext } from "../hostContext";
import { dragModifiersOf } from "./dragModifiers";
import type { CrossfadeGripGesture, PendingSelectGesture } from "./gestureTypes";

/**
 * Upgrade a pending press on a crossfade grip (past the drag threshold) into a grip drag.
 *
 * @param pending The pending press (`region` is `crossfade-grip`).
 * @returns The grip gesture (earlier clip = the overlap partner); null when the press
 *   carries no partner clip.
 */
export function beginCrossfadeGripGesture(
    pending: PendingSelectGesture,
): CrossfadeGripGesture | null {
    if (pending.partnerClipId === undefined) return null;
    return {
        kind: "crossfade-grip",
        earlierClipId: pending.partnerClipId,
        laterClipId: pending.clipId,
        startPointerSec: pending.startPointerSec,
        lastDeltaSec: Number.NaN,
        lastClientY: Number.NaN,
    };
}

/** Crossfade grip gesture operations. */
export interface CrossfadeGripGestureOps {
    applyCrossfadeGripPreview(event: PointerEvent): void;
    finalizeCrossfadeGripGesture(cancelled: boolean): void;
}

/**
 * Create the crossfade grip gesture operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createCrossfadeGripGestureOps(h: TimelineHostContext): CrossfadeGripGestureOps {
    const { container, data, interactions, scroll, state } = h;

    /**
     * 交叉点抓手的拖拽预览。
     *
     * 语义（与旧实现 `crossfade_edges` 一致）：拖动抓手 = 同时把前一个 clip 的
     * 右缘与后一个 clip 的左缘按**同一位移**移动，因此重叠长度不变（手动 /
     * 自动淡变长度都不受影响）。
     *
     * 内核只给位移，具体几何（谁的长度加减多少）由面板按预览原点换算——与
     * trim / fade 同一条分工。
     *
     * @param event 指针事件。
     * @returns 无返回值。
     */
    function applyCrossfadeGripPreview(event: PointerEvent): void {
        if (state.gesture.kind !== "crossfade-grip") return;
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        // 【为什么这里仍用纯时间位移】抓取点就是抓手本身（十几像素宽的小控件），
        // 抓取偏移可忽略；而"抓手的锚点"（两段的重叠边界）没有进手势快照，
        // 猜一个只会引入新错误。见 `anchoredDeltaSec` 的说明。
        const deltaSec = dragDeltaSec(
            state.gesture.startPointerSec,
            pointerSecAt({
                scrollLeftPx: view.scrollLeft,
                pxPerSec: view.pxPerSec,
                clientX: event.clientX,
                rectLeft: rect.left,
            }),
        );
        // 【去重键必须把「曲率模式」算进来】按 `modifier.fadeCurvatureDrag`（默认 Alt）
        // 拖拽时改的是**曲率**：求解输入是指针的 **Y**，X 不参与。只按 X 去重会让纵向
        // 拖动只在 X 恰好变化的那几帧才派发预览——用户报告为"拖拽一顿一顿的"。
        const kb = data().keybindings;
        const curvatureMode =
            kb.fadeCurvatureDrag !== null && isModifierActive(kb.fadeCurvatureDrag, event);
        if (
            deltaSec === state.gesture.lastDeltaSec &&
            (!curvatureMode || event.clientY === state.gesture.lastClientY)
        ) {
            return;
        }
        state.gesture.lastDeltaSec = deltaSec;
        state.gesture.lastClientY = event.clientY;
        interactions?.onCrossfadeGripPreview?.({
            earlierClipId: state.gesture.earlierClipId,
            laterClipId: state.gesture.laterClipId,
            deltaSec,
            // 修饰键必须透出：按住 `modifier.crossfadeGrip`（默认 Ctrl/⌘）= **反向**
            // 模式（两侧相向移动、重叠变化、淡变按比例缩放），语义与同向完全不同；
            // 按住 `modifier.fadeCurvatureDrag`（默认 Alt）= **曲率**模式（两侧包络线
            // 各解自己的曲率，边缘位置与长度都不动）。
            modifiers: dragModifiersOf(event),
            // 曲率模式用**指针的绝对内容位置**解包络线（与滚动/缩放同源、实时换算）。
            curveEnv: h.curveEnvAt(
                state.gesture.earlierClipId,
                event,
                view.scrollLeft + (event.clientX - rect.left),
            ),
        });
    }

    /**
     * Commit (or roll back) both edges with the last previewed delta.
     *
     * Also used by Esc / external cancel with `cancelled = true`.
     *
     * @param cancelled true = roll back instead of committing.
     */
    function finalizeCrossfadeGripGesture(cancelled: boolean): void {
        if (state.gesture.kind !== "crossfade-grip") return;
        interactions?.onCrossfadeGripCommit?.({
            earlierClipId: state.gesture.earlierClipId,
            laterClipId: state.gesture.laterClipId,
            deltaSec: state.gesture.lastDeltaSec,
            cancelled,
        });
    }

    return { applyCrossfadeGripPreview, finalizeCrossfadeGripGesture };
}
