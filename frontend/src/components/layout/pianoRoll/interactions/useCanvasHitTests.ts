/**
 * Canvas hit tests: curve point near the pointer, hover value refresh, and
 * selection body / edge hits.
 */

import type { PointerEvent as ReactPointerEvent } from "react";
import { useCallback, useRef } from "react";
import {
    CURVE_HIT_RADIUS_PX,
    curvePointAtPointer,
    hitTestSelectionBody,
    hitTestSelectionEdge,
    isPointerNearCurve,
    SELECTION_EDGE_HIT_PX,
} from "../kernel/gestureHitTest";
import { isModifierActive } from "../../../../features/keybindings/keybindingsSlice";
import { profileFor, scaledHitRadius } from "../../../../utils/inputProfile";
import { frameRangeEndCut, frameRangeStartCut } from "../paramSelection";
import type { CanvasCursor } from "../gestures/pointerSupport";
import type { PianoRollInteractionsArgs } from "./types";

export function useCanvasHitTests(
    args: PianoRollInteractionsArgs,
    locals: {
        readonly pointerSec: (clientX: number) => number;
        readonly frameToViewportPx: (cut: number) => number;
    },
) {
    const {
        toolMode,
        paramViewRef,
        canvasRef,
        viewSizeRef,
        editParam,
        valueToY,
        paramValuePopupEnabled,
        isParamBlockGestureActive,
        strokeRef,
        panRef,
        onParamValuePreviewChange,
        rangeToolActive,
        selectionRef,
        paramStretchKb,
    } = args;
    const { pointerSec, frameToViewportPx } = locals;
    const getDefaultCanvasCursor = useCallback((): CanvasCursor => {
        return toolMode === "select" ? "default" : "crosshair";
    }, [toolMode]);

    /**
     * 指针 x 处**参数线上的点**（沿渲染折线插值，见 `curvePointAtPointer`）：
     * 像素 y + 参数值。无数据 / 指针在曲线时间范围外时为 null。
     */
    const getCurvePointAtPointer = useCallback(
        (clientX: number): { y: number; value: number } | null => {
            const pv = paramViewRef.current;
            const canvas = canvasRef.current;
            if (!pv || pv.edit.length === 0 || !canvas) return null;

            const rect = canvas.getBoundingClientRect();
            const rectH = rect.height || viewSizeRef.current.h || 1;
            // 插值 + 投影 + pitch 的 +0.5 偏移都在纯函数里一次算完（有单测），
            // 与 `projectCurvePoints` 的折线逐像素同源。
            return curvePointAtPointer({
                sec: pointerSec(clientX),
                startFrame: pv.startFrame,
                stride: pv.stride,
                framePeriodMs: pv.framePeriodMs,
                values: pv.edit,
                param: editParam,
                valueToY: (v) => valueToY(editParam, v, rectH),
            });
        },
        [paramViewRef, canvasRef, pointerSec, editParam, valueToY, viewSizeRef],
    );

    const getCurveValueNearPointer = useCallback(
        (clientX: number, clientY: number, pointerType?: string | null): number | null => {
            const point = getCurvePointAtPointer(clientX);
            if (point == null) return null;

            const canvas = canvasRef.current;
            if (!canvas) return null;
            const rect = canvas.getBoundingClientRect();
            // 邻域判定抽到 `kernel/gestureHitTest`（纯函数，有单测）：只比纵向距离，
            // 曲线的位置由 `getCurvePointAtPointer` 一次算定。
            // 命中半径按设备剖面缩放：手指接触面约 9mm，10px 的半径抓不住曲线。
            return isPointerNearCurve({
                pointerY: clientY - rect.top,
                curveY: point.y,
                hitRadiusPx: scaledHitRadius(CURVE_HIT_RADIUS_PX, profileFor({ pointerType })),
            })
                ? point.value
                : null;
        },
        [getCurvePointAtPointer, canvasRef],
    );

    // ── 悬停浮窗的数据变化跟随 ─────────────────────────────────
    // 浮窗值是 pointermove 时的快照；键盘平移参数线 / 撤销重做 / 远端写入
    // 只会更新 paramView 数据，不动鼠标 —— 没有下面这两个 ref，浮窗会一直
    // 显示旧值，直到用户再次移动鼠标。
    // - lastPointerClientRef：最后一次画布内的指针位置（pointerleave 清空）；
    // - hoverPreviewNearCurveRef：悬停预览是否已激活（指针此前落在参数线
    //   10px 邻域内）。激活后即使曲线因大幅平移（如 Shift+= 的一个八度）
    //   远离指针，数据刷新仍按指针所在帧的新值续显 —— 否则第一拍就会把
    //   浮窗甩没；指针再次移动时恢复常规邻域判定。
    const lastPointerClientRef = useRef<{ x: number; y: number } | null>(null);
    const hoverPreviewNearCurveRef = useRef(false);

    /**
     * 用最新参数数据重算当前悬停浮窗的值（无需移动鼠标）。
     *
     * 仅当悬停预览已激活且无拖拽/平移手势进行时生效；拖拽路径的预览由
     * 拖拽自身实时驱动，不在此重算。曲线数据被清空等待重取时（如音频块
     * 范围平移经 checkpointHistory 触发的清空+强制重取）续显旧值，避免
     * 长按期间浮窗反复闪烁；新数据落地后按指针所在帧重算。
     */
    const refreshParamValuePreview = useCallback(() => {
        if (!paramValuePopupEnabled) return;
        /*
         * 块模式下读数归块手势（含块拖拽与新建）。悬停续显是给「键盘平移 / 撤销重做 /
         * 远端写入」准备的：它按指针位置重算曲线值，在块拖拽期间会把块手势刚发的读数
         * 按旧值盖回去。
         */
        if (isParamBlockGestureActive()) return;
        if (!hoverPreviewNearCurveRef.current) return;
        if (strokeRef.current || panRef.current) return;
        const last = lastPointerClientRef.current;
        if (!last) return;
        if (!paramViewRef.current) return;
        const point = getCurvePointAtPointer(last.x);
        if (point == null || !Number.isFinite(point.value)) {
            onParamValuePreviewChange?.(null);
            return;
        }
        onParamValuePreviewChange?.({
            clientX: last.x,
            clientY: last.y,
            value: point.value,
        });
    }, [
        isParamBlockGestureActive,
        paramValuePopupEnabled,
        onParamValuePreviewChange,
        getCurvePointAtPointer,
        strokeRef,
        panRef,
        paramViewRef,
    ]);

    const isPointerNearDraggableSelection = useCallback(
        (clientX: number, clientY: number, pointerType?: string | null): boolean => {
            if (!rangeToolActive) return false;
            const sel = selectionRef.current;
            const canvas = canvasRef.current;
            if (!sel || sel.length === 0 || !canvas) return false;

            // 判定抽到 `kernel/gestureHitTest`（纯函数，有单测）。
            //
            // 【为什么把区间比较改成像素区间比较是等价的】原实现是
            // `beat < aBeat || beat > bBeat`，而 `frameToViewportPx` 是
            // `pxPerSec > 0` 下的单调线性投影，且 `pointerFrame` 正是它的逆
            // （同一 `axisFromRefs`、同一 `rect.left`）。因此「帧落在区间内」
            // 与「像素落在区间内」同真同假。改用像素后，与边缘命中判定共用
            // 同一套坐标口径，不再有两份换算。
            //
            // 多选区：落在**任一段**内且靠近曲线即可拖动（拖动会带起所有段）。
            const nearCurve = getCurveValueNearPointer(clientX, clientY, pointerType) != null;
            if (!nearCurve) return false;
            const rect = canvas.getBoundingClientRect();
            const localXPx = clientX - rect.left;
            return sel.some((range) =>
                hitTestSelectionBody({
                    // 选区主体画在**切点**之间（两帧中间），命中测试必须同一口径。
                    leftXPx: frameToViewportPx(frameRangeStartCut(range)),
                    rightXPx: frameToViewportPx(frameRangeEndCut(range)),
                    localXPx,
                    nearCurve,
                }),
            );
        },
        [rangeToolActive, selectionRef, canvasRef, frameToViewportPx, getCurveValueNearPointer],
    );

    /**
     * 边缘拉伸命中：在 `modifier.paramStretch`（默认 Alt）按下时，找**最近**的
     * 选区段边缘。多选区下返回被命中的段号 + 哪一侧 —— 拉伸只作用于那一段，
     * 其余段不动。
     *
     * 【`requireModifier` 的两种用法】缺省（`true`）＝既有的"按住 Alt 拉伸"，也是
     * 光标提示（`ew-resize`）所依据的判定；传 `false` ＝**不按任何修饰键**也能抓
     * 边缘拖拽（用户报告的期望行为）。后者在 pointerdown 里要让位给"已选中参数线"
     * 的拖拽，见那里的优先级说明。
     */
    const findStretchSelectionEdge = useCallback(
        (
            e: ReactPointerEvent<HTMLCanvasElement>,
            options?: { readonly requireModifier?: boolean },
        ): { rangeIndex: number; edge: "left" | "right" } | null => {
            if (!rangeToolActive) return null;
            if (
                (options?.requireModifier ?? true) &&
                !isModifierActive(paramStretchKb, e.nativeEvent)
            ) {
                return null;
            }
            const sel = selectionRef.current;
            const canvas = canvasRef.current;
            if (!sel || sel.length === 0 || !canvas) return null;
            const rect = canvas.getBoundingClientRect();
            // 命中判定抽到 `kernel/gestureHitTest`（纯函数，有单测）：逐段调
            // `hitTestSelectionEdge`（阈值 `SELECTION_EDGE_HIT_PX`，与原内联的
            // 8px 一致），在所有段中取**最近**的边缘——拉伸只作用于被抓住的
            // 那一段，其余段不动。同段左缘优先、跨段取先出现者，与原实现一致。
            // 带宽按设备剖面缩放：手指够不到 8px 的边缘。
            const localXPx = e.clientX - rect.left;
            const edgeHitWidth = scaledHitRadius(SELECTION_EDGE_HIT_PX, profileFor(e.nativeEvent));
            let best: { rangeIndex: number; edge: "left" | "right" } | null = null;
            let bestDistance = Number.POSITIVE_INFINITY;
            for (let i = 0; i < sel.length; i += 1) {
                // 两条边界的像素位置取自**切点**（与绘制同一口径）。
                const leftXPx = frameToViewportPx(frameRangeStartCut(sel[i]));
                const rightXPx = frameToViewportPx(frameRangeEndCut(sel[i]));
                const edge = hitTestSelectionEdge({
                    leftXPx,
                    rightXPx,
                    localXPx,
                    hitWidthPx: edgeHitWidth,
                });
                if (edge === null) continue;
                const edgeXPx =
                    edge === "left" ? Math.min(leftXPx, rightXPx) : Math.max(leftXPx, rightXPx);
                const distance = Math.abs(localXPx - edgeXPx);
                if (distance < bestDistance) {
                    best = { rangeIndex: i, edge };
                    bestDistance = distance;
                }
            }
            return best;
        },
        [rangeToolActive, paramStretchKb, selectionRef, canvasRef, frameToViewportPx],
    );

    const isPointerNearStretchSelectionEdge = useCallback(
        (e: ReactPointerEvent<HTMLCanvasElement>): boolean => findStretchSelectionEdge(e) !== null,
        [findStretchSelectionEdge],
    );

    /**
     * 无修饰键的边缘命中（不按任何修饰键、直接左键拖拽边缘即可拉伸）。
     *
     * 与 {@link isPointerNearStretchSelectionEdge} 分开命名：前者是"Alt 拉伸"的
     * 提示与路径，后者是新增的直接拖拽路径，两者在 pointerdown 里的**优先级不同**
     * （已选中的参数线要压过后者），混用一个判定会让优先级失去表达。
     */
    const isPointerNearSelectionEdge = useCallback(
        (e: ReactPointerEvent<HTMLCanvasElement>): boolean =>
            findStretchSelectionEdge(e, { requireModifier: false }) !== null,
        [findStretchSelectionEdge],
    );
    return {
        getDefaultCanvasCursor,
        getCurveValueNearPointer,
        lastPointerClientRef,
        hoverPreviewNearCurveRef,
        refreshParamValuePreview,
        isPointerNearDraggableSelection,
        findStretchSelectionEdge,
        isPointerNearStretchSelectionEdge,
        isPointerNearSelectionEdge,
    };
}
