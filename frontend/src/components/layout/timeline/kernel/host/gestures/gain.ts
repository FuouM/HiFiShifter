/**
 * Timeline kernel host · gain knob gesture (drag the clip header knob vertically):
 * start on press, preview after the 3px threshold, finalize.
 */
import type { TimelineHostContext } from "../hostContext";
import { dragModifiersOf } from "./dragModifiers";
import type { GainDragGesture } from "./gestureTypes";
import { GAIN_DRAG_THRESHOLD_PX, isWithinDragThreshold } from "./thresholds";

/**
 * Start a gain knob drag at the press point (not started until the threshold).
 *
 * @param clipId Clip whose knob was pressed.
 * @param clientX Press x (viewport CSS px).
 * @param clientY Press y (viewport CSS px).
 * @returns The gain gesture.
 */
export function beginGainGesture(
    clipId: string,
    clientX: number,
    clientY: number,
): GainDragGesture {
    return {
        kind: "gain-drag",
        clipId,
        startClientX: clientX,
        startClientY: clientY,
        lastDeltaY: 0,
        started: false,
    };
}

/** Gain knob gesture operations. */
export interface GainGestureOps {
    applyGainPreview(event: PointerEvent): void;
    finalizeGainGesture(cancelled: boolean): void;
}

/**
 * Create the gain knob gesture operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createGainGestureOps(h: TimelineHostContext): GainGestureOps {
    const { interactions, state } = h;

    /**
     * 计算并派发一次音量旋钮拖拽预览（拖拽期间每帧调用）。
     *
     * 流程：先判起手阈值（3px，与旧实现一致）→ 取**相对按下点**的竖直位移 →
     * 与上次值比较去重 → 回调。
     *
     * 特殊说明：内核只给竖直位移（CSS px）——dB 换算（`CLIP_GAIN_DRAG_DB_PER_PX`）、
     * 精细调整修饰键、±12dB 钳制与批量应用都在面板侧（与「内核只做几何」的既有分工一致）。
     *
     * @param event 指针事件。
     * @returns 无返回值。
     */
    function applyGainPreview(event: PointerEvent): void {
        if (state.gesture.kind !== "gain-drag") return;
        if (!state.gesture.started) {
            const dx = event.clientX - state.gesture.startClientX;
            const dy = event.clientY - state.gesture.startClientY;
            if (isWithinDragThreshold(dx, dy, GAIN_DRAG_THRESHOLD_PX)) return;
            state.gesture.started = true;
        }
        const deltaY = event.clientY - state.gesture.startClientY;
        if (deltaY === state.gesture.lastDeltaY) return;
        state.gesture.lastDeltaY = deltaY;
        interactions?.onGainDragPreview?.({
            clipId: state.gesture.clipId,
            deltaYPx: deltaY,
            modifiers: dragModifiersOf(event),
        });
    }

    /**
     * Commit (or roll back) the gain drag.
     *
     * Also used by Esc / external cancel with `cancelled = true`.
     *
     * @param cancelled true = roll back to the gain at press time.
     */
    function finalizeGainGesture(cancelled: boolean): void {
        if (state.gesture.kind !== "gain-drag") return;
        interactions?.onGainDragCommit?.({
            clipId: state.gesture.clipId,
            // `changed = false` 表示未越起手阈值的单击——调用方不应提交
            // （旧实现同样只在真正拖动后才写增益）。
            changed: state.gesture.started,
            cancelled,
        });
    }

    return { applyGainPreview, finalizeGainGesture };
}
