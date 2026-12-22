/**
 * Timeline kernel host · fade gesture (drag a fade corner / envelope to change its
 * length or, with the curvature modifier, its curvature): start, preview, finalize.
 * Also owns `curveEnvAt`, the row geometry shared with the crossfade grip.
 */
import { isModifierActive } from "../../../../../../features/keybindings/keybindingsSlice";
import { CLIP_BODY_PADDING_Y, CLIP_HEADER_HEIGHT } from "../../../constants";
import { deltaSecToContentPx, dragDeltaSec, pointerSecAt } from "../../../runtime/dragAnchor.js";
import { resolveFadeDrag } from "../../interaction/dragGeometry";
import type { TimelineHostContext } from "../hostContext";
import { dragModifiersOf } from "./dragModifiers";
import type { ClipFadeGesture, PendingSelectGesture } from "./gestureTypes";

/**
 * Upgrade a pending press on a fade corner (past the drag threshold) into a fade drag.
 *
 * @param pending The pending press (`region` is `fade-in-corner` or `fade-out-corner`).
 * @returns The fade gesture; the last fade length starts at the pressed value.
 */
export function beginFadeGesture(pending: PendingSelectGesture): ClipFadeGesture {
    return {
        kind: "clip-fade",
        clipId: pending.clipId,
        side: pending.region === "fade-in-corner" ? "in" : "out",
        startPointerSec: pending.startPointerSec,
        originFadeSec: pending.originFadeSec,
        lengthSec: pending.lengthSec,
        lastDeltaSec: Number.NaN,
        lastFadeSec: pending.originFadeSec,
        lastClientY: Number.NaN,
    };
}

/** Geometry the panel needs to solve a fade curvature from the pointer. */
export interface FadeCurveEnv {
    clientY: number;
    envTopClientY: number;
    bodyHeightPx: number;
    pointerSec: number;
}

/** Fade gesture operations. */
export interface FadeGestureOps {
    curveEnvAt(clipId: string, event: PointerEvent, contentX: number): FadeCurveEnv;
    applyFadePreview(event: PointerEvent): void;
    finalizeFadeGesture(cancelled: boolean): void;
}

/**
 * Create the fade gesture operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createFadeGestureOps(h: TimelineHostContext): FadeGestureOps {
    const { container, data, interactions, scroll, state } = h;

    /**
     * 曲率拖拽的几何环境：把指针 y 映射到**该行 body 内**的归一化增益（1 = 包络基线）。
     *
     * 行下标由 clip 的轨道解析——淡变类手势本身不携带行号（它们由 `pending-select`
     * 升级而来，只带 region 与几何）。单侧淡变与交叉点两侧**共用**这一份环境：交叉
     * 点的两个 clip 必在同一轨道，几何完全一致。
     *
     * @param clipId 目标 clip（取它所在的行）。
     * @param event 指针事件。
     * @param contentX 指针的内容坐标 x（用于换算 `pointerSec`）。
     * @returns 环境；行高非法时退化为 1px body（不抛错，求解器会自行钳制 gain）。
     */
    function curveEnvAt(
        clipId: string,
        event: PointerEvent,
        contentX: number,
    ): { clientY: number; envTopClientY: number; bodyHeightPx: number; pointerSec: number } {
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        const d = data();
        const clip = d.clips.find((item) => item.id === clipId);
        const trackIndex =
            clip === undefined ? -1 : d.tracks.findIndex((track) => track.id === clip.trackId);
        const rowTop = rect.top - view.scrollTop + Math.max(0, trackIndex) * view.rowHeight;
        return {
            clientY: event.clientY,
            envTopClientY: rowTop + CLIP_HEADER_HEIGHT,
            bodyHeightPx: Math.max(1, view.rowHeight - CLIP_BODY_PADDING_Y - CLIP_HEADER_HEIGHT),
            pointerSec: contentX / Math.max(1e-9, view.pxPerSec),
        };
    }

    /**
     * 计算并派发一次淡变角预览（拖拽角部期间每帧调用）。
     *
     * 流程：内容坐标位移 → `resolveFadeDrag`（方向按侧翻转 + 钳制到 clip 长度）
     * → 与上次值比较去重 → 回调。
     *
     * @param event 指针事件。
     * @returns 无返回值。
     */
    function applyFadePreview(event: PointerEvent): void {
        if (state.gesture.kind !== "clip-fade") return;
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        const result = resolveFadeDrag({
            side: state.gesture.side,
            // 【为什么这里仍用纯时间位移】同交叉点抓手：抓取点是十几像素宽的淡变角
            // 控件本身，抓取偏移可忽略（见 `anchoredDeltaSec`）。
            deltaContentXPx: deltaSecToContentPx(
                dragDeltaSec(
                    state.gesture.startPointerSec,
                    pointerSecAt({
                        scrollLeftPx: view.scrollLeft,
                        pxPerSec: view.pxPerSec,
                        clientX: event.clientX,
                        rectLeft: rect.left,
                    }),
                ),
                view.pxPerSec,
            ),
            pxPerSec: view.pxPerSec,
            currentSec: state.gesture.originFadeSec,
            lengthSec: state.gesture.lengthSec,
        });
        // 【去重键必须把「曲率模式」算进来】按 `modifier.fadeCurvatureDrag`（默认 Alt）
        // 拖拽时改的是**曲率**：求解输入是指针的 **Y**，X 不参与。只按 X 去重会让纵向
        // 拖动只在 X 恰好变化的那几帧才派发预览——与 `crossfade-grip` 的同款修复。
        const kb = data().keybindings;
        const curvatureMode =
            kb.fadeCurvatureDrag !== null && isModifierActive(kb.fadeCurvatureDrag, event);
        if (
            result.deltaSec === state.gesture.lastDeltaSec &&
            (!curvatureMode || event.clientY === state.gesture.lastClientY)
        ) {
            return;
        }
        state.gesture.lastDeltaSec = result.deltaSec;
        state.gesture.lastFadeSec = result.fadeSec;
        state.gesture.lastClientY = event.clientY;
        const fadeClipId = state.gesture.clipId;
        interactions?.onFadePreview?.({
            clipId: fadeClipId,
            side: state.gesture.side,
            fadeSec: result.fadeSec,
            deltaSec: result.deltaSec,
            modifiers: dragModifiersOf(event),
            // 曲率模式同上：绝对内容位置，实时换算。
            curveEnv: curveEnvAt(fadeClipId, event, view.scrollLeft + (event.clientX - rect.left)),
        });
    }

    /**
     * Commit (or roll back) the fade with the last previewed length.
     *
     * Also used by Esc / external cancel with `cancelled = true`.
     *
     * @param cancelled true = roll back instead of committing.
     */
    function finalizeFadeGesture(cancelled: boolean): void {
        if (state.gesture.kind !== "clip-fade") return;
        interactions?.onFadeCommit?.({
            clipId: state.gesture.clipId,
            side: state.gesture.side,
            fadeSec: state.gesture.lastFadeSec,
            cancelled,
        });
    }

    return { curveEnvAt, applyFadePreview, finalizeFadeGesture };
}
