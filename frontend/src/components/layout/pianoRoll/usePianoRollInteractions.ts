import type {
    KeyboardEvent,
    MouseEvent as ReactMouseEvent,
    PointerEvent as ReactPointerEvent,
    UIEvent,
} from "react";
import { useCallback, useEffect, useRef } from "react";

import { beginParamSelectionMorph } from "./gestures/selection/paramSelectionMorph";

import type { ParamMorphOverlay, StrokeMode, StrokePoint } from "./types";

import { centerForPanDelta } from "./paramAxisProjection";
import { framesToTime } from "./utils";

import {
    firstBinding,
    isModifierActive,
    isNoneBinding,
    isNoneBindingList,
} from "../../../features/keybindings/keybindingsSlice";
import { matchKeybindingAllowingFineModifier } from "../../../features/keybindings/useKeybindings";

import type { ActionId } from "../../../features/keybindings/types";

import { createPinchStepState, type PinchStepState } from "../../../utils/pinchGesture";
import { type ScrollbarZone } from "./wheelGesture";
import {
    applyEdgeBlend,
    edgeHalfSpanFramesForSelection,
    editablePitchValue,
} from "./paramSmoothing";

import type { ParamCurveCommitAuthority } from "./paramBlockCommitPolicy";
import { type ParamSelection } from "./paramSelection";
import { type VibratoDragResetSlot } from "./vibratoDragAdjust";

import { frameFromViewportClientX, secFromViewportClientX } from "./seekPlayheadMapping";
import { resolvePanelRenderViewport } from "./kernel/viewportSource";
import { createTimelineAxis, secToViewportPx } from "../renderKernel/timelineAxis.js";

import { handleScrollerWheel } from "./gestures/scrollerWheel";
import { handleCanvasHoverPreview, handleCanvasPointerMove } from "./gestures/canvasPointerMove";
import { handleRulerPointerDown } from "./gestures/rulerPointerDown";
import { handleScrollerKeyDown } from "./gestures/scrollerKeyDown";

import { buildUploadSegments, fetchCommitBaseSource } from "./interactions/commitBaseSource";
import { buildMorphDenseValues, buildMorphOverlays } from "./interactions/morphOverlay";
import { applyPostStrokeSmoothing as applyPostStrokeSmoothingPass } from "./interactions/postStrokeSmoothing";
import { snapDrawValue as snapDrawnValue } from "./interactions/snapDrawValue";
import type {
    FineAdjustedPointerInput,
    FineAdjustedPointerState,
    MorphDragState,
    PianoRollInteractionsArgs,
    VibratoDragState,
} from "./interactions/types";
import { useVibratoDragControls } from "./interactions/useVibratoDragControls";
import { useMorphModifierEffects } from "./interactions/useMorphModifierEffects";
import { useModifierPointerSynthesis } from "./interactions/useModifierPointerSynthesis";
import { useViewportPointerReplay } from "./interactions/useViewportPointerReplay";
import { useVibratoDragKeyboard } from "./interactions/useVibratoDragKeyboard";
import { useCanvasHitTests } from "./interactions/useCanvasHitTests";
import { useCanvasPointerDown } from "./interactions/useCanvasPointerDown";

export function usePianoRollInteractions(args: PianoRollInteractionsArgs) {
    const {
        dispatch,
        rootTrackId,
        editParam,
        pitchEnabled,
        toolMode,
        rangeToolActive,
        framePeriodMs,
        scrollLeftRef,
        pxPerSecRef,
        getViewportTruth,
        horizontalZoomChainRef,
        onHorizontalZoom,
        syncTimelineEnabled,
        timelineOffsetRef,
        dynamicProjectSec,
        setPitchView,
        setParamViewport,
        pitchViewRef,
        paramViewsRef,
        paramAxisDirectionsRef,
        scrollerRef,
        canvasRef,
        viewSizeRef,
        selectionRef,
        setSelectionUi,
        setCanvasCursor,
        strokeRef,
        panRef,
        paramViewRef,
        bumpRefreshToken,
        syncScrollLeft,
        invalidate,
        yToViewportT,
        yToValue,
        clampViewport,
        ensureLiveEditBase,
        applyDenseToLiveEdit,
        onParamCommitSucceeded,
        /**
         * 波形面重绘入口（与 `invalidate` 不同：波形是 memo 组件 + 几何缓存，
         * 只认投影变化，而 live 覆盖写在 ref 上不触发 React 渲染）。
         * 绘制中的动态曲线要让它跟着动，必须经此入口。
         */
        requestWaveformRepaint,
        setParamView,
        liveEditOverrideRef,
        liveEditActiveRef,
        prVerticalZoomKb,
        horizontalZoomKb,
        scrollHorizontalKb,
        scrollVerticalKb,
        scrollbarZoomKb,
        paramMultiSelectKb,
        paramFineAdjustKb,
        paramStretchKb,
        vibratoAmplitudeAdjustKb,
        vibratoFrequencyAdjustKb,
        getPlayheadSec,
        playheadZoomEnabled,
        paramValuePopupEnabled,
        onParamValuePreviewChange,
        onContextMenu,
    } = args;

    const {
        pitchSnapEnabled,
        pitchSnapUnit,
        projectScale,
        scaleAtSec,
        pitchSnapToleranceCents,
        keybindingMap,
        onEditAction,
        cycleDragDirectionKb,
        edgeSmoothnessPercent,
        onMorphOverlayChange,
        currentParamRange,
    } = args;

    /**
     * 构造当前**交互用**投影（与渲染侧共用同一个视口来源解析器）。
     *
     * 【为什么不能只用 refs（这是一个真实缺陷的根因）】refs 在渲染期被同步成 React
     * state，而横向位置的真值在内核、state 只是 256px 步长的**量化提交**——滚动后
     * refs 会滞后内核最多 255px。命中测试与框选换算若用 refs，就会与（按内核绘制的）
     * 画面相差同一距离，表现为"划定的选区与鼠标划过的区域不一致"。
     *
     * 因此这里直接复用渲染侧那个**已被单测覆盖**的解析器（`resolvePanelRenderViewport`，
     * 内核优先、回落 refs、NaN 安全）。复用而不是再写一遍"取内核否则取 refs"，是为了
     * 让两条路径的取值语义在结构上不可能分叉——这正是本缺陷的教训。
     */
    const axisFromRefs = useCallback(() => {
        const viewport = resolvePanelRenderViewport({
            kernelView: getViewportTruth(),
            refPxPerSec: pxPerSecRef.current,
            refScrollLeftPx: scrollLeftRef.current,
        });
        return createTimelineAxis({
            pxPerSec: viewport.pxPerSec,
            scrollLeftPx: viewport.scrollLeftPx,
        });
    }, [getViewportTruth, pxPerSecRef, scrollLeftRef]);

    /**
     * 帧切点 → 视口 x。
     *
     * 此前写作 `beat * pxPerBeat - scrollLeft`（pxPerBeat = pxPerSec * secPerBeat），
     * 与主画布的曲线投影分属两条算式。现在统一为「帧先转秒，再走
     * `secToViewportPx`」，与时间线侧和 `render.ts` 同源。
     *
     * 传进来的是**切点**（连续帧坐标）：选区的左右边界就是两个切点，右边界是
     * `startFrame + frameCount`（最后一帧的右缘），因此画出来的选区带与真正会被
     * 改动的帧集合逐帧重合。
     */
    const frameToViewportPx = useCallback(
        (cut: number) => secToViewportPx(axisFromRefs(), framesToTime(cut, framePeriodMs)),
        [axisFromRefs, framePeriodMs],
    );

    const PARAM_FINE_WHEEL_SCALE = 0.1;

    const disposeFineAdjustedPointerState = useCallback(
        (_state: FineAdjustedPointerState | null | undefined) => {
            // 精细调整不再参与参数编辑器拖拽逻辑；此处保留空实现以复用既有拖拽收尾流程。
            void _state;
        },
        [],
    );

    const pointerFineWheelScale = useCallback(
        (ev: { ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey?: boolean }) =>
            isModifierActive(paramFineAdjustKb, ev) ? PARAM_FINE_WHEEL_SCALE : 1,
        [paramFineAdjustKb],
    );

    const createFineAdjustedPointerState = useCallback(
        (ev: FineAdjustedPointerInput, _dragTarget: HTMLCanvasElement | null = null) => {
            void _dragTarget;
            return {
                adjustedClientX: ev.clientX,
                adjustedClientY: ev.clientY,
            };
        },
        [],
    );

    const getFineAdjustedPointerPosition = useCallback(
        (state: FineAdjustedPointerState, ev: FineAdjustedPointerInput) => {
            state.adjustedClientX = ev.clientX;
            state.adjustedClientY = ev.clientY;

            return {
                clientX: ev.clientX,
                clientY: ev.clientY,
                fineActive: false,
            };
        },
        [],
    );

    const isSnapToggleModifierHeld = useCallback(
        (ev: { ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey?: boolean }) => {
            // 修饰键手势只有一个绑定，取主绑定（见 types.ts 的 KeybindingMap）。
            const noSnapKb = firstBinding(keybindingMap?.["modifier.clipNoSnap" as ActionId]);
            if (noSnapKb && !isNoneBinding(noSnapKb)) {
                return Boolean(isModifierActive(noSnapKb, ev));
            }
            return Boolean(ev.shiftKey);
        },
        [keybindingMap],
    );

    const isEffectivePitchSnapActive = useCallback(
        (ev: { ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey?: boolean }) => {
            const snapToggled = isSnapToggleModifierHeld(ev);
            return Boolean(snapToggled ? !pitchSnapEnabled : pitchSnapEnabled);
        },
        [isSnapToggleModifierHeld, pitchSnapEnabled],
    );

    /**
     * 边缘淡化（delta 空间交叉淡化）的原地包装。
     * halfSpan 由调用方经 edgeHalfSpanForIndices 预先算好（毫秒定标）。
     */
    const blendDenseEdges = useCallback(
        (
            dense: number[],
            base: number[],
            editedStartIdx: number,
            editedLen: number,
            halfSpanFrames: number,
        ) => {
            if (!(halfSpanFrames > 0) || editedLen <= 0) return;
            applyEdgeBlend({
                dense,
                base,
                editedStartIdx,
                editedLen,
                halfSpanFrames,
                isEditable: editParam === "pitch" ? editablePitchValue : undefined,
            });
        },
        [editParam],
    );

    /**
     * 平滑度 → 每侧过渡带半宽（dense 索引）。
     * indicesLen 为 dense 索引数；strideValue 为 dense 索引的采样间距
     * （提交路径恒为 1，预览路径与 pv 的 stride 一致）。
     */
    const edgeHalfSpanForIndices = useCallback(
        (indicesLen: number, strideValue: number) => {
            const pv = paramViewRef.current;
            const fpMs = (pv?.framePeriodMs ?? 5) * Math.max(1, strideValue);
            return edgeHalfSpanFramesForSelection({
                strengthPercent: edgeSmoothnessPercent ?? 0,
                framePeriodMs: fpMs,
                editedLen: indicesLen,
            });
        },
        [edgeSmoothnessPercent, paramViewRef],
    );

    const morphOverlayRef = useRef<ParamMorphOverlay[] | null>(null);
    const morphDragRef = useRef<MorphDragState | null>(null);
    const morphModifierDownRef = useRef(false);
    const vibratoStateRef = useRef<VibratoDragState | null>(null);
    /**
     * 拖拽期间**当前按住**的颤音绑定槽（用于识别"双键同时按下"）。
     *
     * 按绑定槽而不是键位记录：用户可以把任一动作改绑到任意键。keydown 加入、
     * keyup 移除；拖拽结束与窗口失焦时整体清空，避免某次 keyup 被漏掉之后残留，
     * 让后续的单击被误判成"双键"。
     */
    const vibratoResetSlotsRef = useRef<Set<VibratoDragResetSlot>>(new Set());
    /**
     * 颤音拖拽期间捏合的整步累积器。
     *
     * 【为什么必须累积】触控板捏合吐出的是一串连续的小 delta，而 `steps` 的算法是
     * `Math.max(1, Math.round(|delta| / 100))` —— 那是给"一格一个事件"的机械滚轮
     * 写的。若不累积，每个小 delta 都会 `max(1, …)` 算作一整步，深度会以事件频率
     * 飞走（这正是一个既有缺陷）。累积到满一格才走一步，与滚轮同速。
     */
    const vibratoPinchRef = useRef<PinchStepState>(createPinchStepState());
    // Track last pointer position so we can synthesize pointermove when modifiers change
    const lastPointerPosRef = useRef<{
        clientX: number;
        clientY: number;
        pointerId?: number;
        buttons?: number;
    }>({
        clientX: 0,
        clientY: 0,
        pointerId: 0,
        buttons: 0,
    });
    const activePointerGestureEndRef = useRef<(() => void) | null>(null);
    /** 最近一次真实 pointermove 的设备类型：合成事件回放时复用。 */
    const lastPointerTypeRef = useRef<string | null>(null);
    const VIBRATO_DRAG_CAPTURE_ATTR = "data-piano-roll-vibrato-drag-active";
    /** 参数线拖拽进行中标记：全局快捷键为「拖动方向切换」键放行（见安装器）。 */
    const PARAM_DRAG_ATTR = "data-piano-roll-param-drag-active";

    const setVibratoDragCaptureActive = useCallback(
        (active: boolean) => {
            if (active) {
                document.body.setAttribute(VIBRATO_DRAG_CAPTURE_ATTR, "true");
            } else {
                document.body.removeAttribute(VIBRATO_DRAG_CAPTURE_ATTR);
            }
        },
        [VIBRATO_DRAG_CAPTURE_ATTR],
    );

    useEffect(() => {
        return () => {
            setVibratoDragCaptureActive(false);
        };
    }, [setVibratoDragCaptureActive]);

    const setActivePointerGestureEnd = useCallback((endGesture: () => void) => {
        activePointerGestureEndRef.current = endGesture;
    }, []);

    const clearActivePointerGestureEnd = useCallback((endGesture?: () => void) => {
        if (!endGesture || activePointerGestureEndRef.current === endGesture) {
            activePointerGestureEndRef.current = null;
        }
    }, []);

    /**
     * 拖拽期间按下「拖动方向」快捷键 → 切换本次拖拽方向（触控板替代右键）。
     *
     * 安装时置位 `PARAM_DRAG_ATTR`：全局 useKeybindings 检测到该属性后对
     * 本键放行（不消费、不派发），由这里唯一处理 —— 与拖拽中右键完全同义
     * （切换本次拖拽方向 + 循环持久化设置）。若不做这层放行，同一按键会先
     * 被全局派发一次（重复步进），并且叠按「精细调整」修饰键时还会撞上
     * Ctrl+D 的克隆轨道兜底。
     *
     * 允许叠按「精细调整」修饰键：拖拽中按下 Ctrl 表示微调，不应屏蔽切换。
     */
    const installDragDirectionKeyCycler = useCallback(
        (cycleLocalDragDir: () => void) => {
            const bindings = cycleDragDirectionKb;
            if (!bindings || isNoneBindingList(bindings)) {
                return () => {};
            }
            document.body.setAttribute(PARAM_DRAG_ATTR, "true");
            const onKeyDown = (e: globalThis.KeyboardEvent) => {
                if (e.repeat) return;
                if (!matchKeybindingAllowingFineModifier(e, bindings, paramFineAdjustKb)) return;
                e.preventDefault();
                e.stopPropagation();
                cycleLocalDragDir();
            };
            window.addEventListener("keydown", onKeyDown, true);
            return () => {
                window.removeEventListener("keydown", onKeyDown, true);
                document.body.removeAttribute(PARAM_DRAG_ATTR);
            };
        },
        [PARAM_DRAG_ATTR, cycleDragDirectionKb, paramFineAdjustKb],
    );

    useEffect(() => {
        const endActiveGesture = () => {
            activePointerGestureEndRef.current?.();
        };

        const onVisibilityChange = () => {
            if (document.visibilityState !== "visible") {
                endActiveGesture();
            }
        };

        window.addEventListener("blur", endActiveGesture);
        document.addEventListener("visibilitychange", onVisibilityChange);

        return () => {
            window.removeEventListener("blur", endActiveGesture);
            document.removeEventListener("visibilitychange", onVisibilityChange);
            endActiveGesture();
        };
    }, []);

    const setMorphOverlay = useCallback(
        (next: ParamMorphOverlay[] | null) => {
            morphOverlayRef.current = next;
            onMorphOverlayChange?.(next);
            invalidate();
        },
        [invalidate, onMorphOverlayChange],
    );

    /**
     * 由当前选区构建形变控制线：**每段一条**（每段各自计算基准线与四个控制点），
     * 断层不参与形变。无有效段时返回 null（null 而非空数组，调用方以
     * `!morphOverlayRef.current` 判断"尚未构建"）。
     */
    const buildMorphOverlaysFromSelection = useCallback(
        (): ParamMorphOverlay[] | null =>
            buildMorphOverlays(selectionRef.current, paramViewRef.current, editParam),
        [editParam, paramViewRef, selectionRef],
    );

    const buildMorphDense = useCallback(
        (overlay: ParamMorphOverlay, stride: number) =>
            buildMorphDenseValues(overlay, stride, editParam),
        [editParam],
    );

    const applyMorphOverlayPreview = useCallback(
        (overlays: ParamMorphOverlay[]) => {
            const pv = paramViewRef.current;
            if (!pv) return;
            ensureLiveEditBase(pv);
            for (const overlay of overlays) {
                const packed = buildMorphDense(overlay, pv.stride);
                applyDenseToLiveEdit(
                    pv,
                    packed.startFrame,
                    packed.dense,
                    packed.startFrame,
                    packed.endFrame,
                    "draw",
                );
            }
            // live 覆盖只改 ref：波形面不会自行重绘，显式请求一次。
            requestWaveformRepaint();
        },
        [
            applyDenseToLiveEdit,
            buildMorphDense,
            ensureLiveEditBase,
            paramViewRef,
            requestWaveformRepaint,
        ],
    );

    /**
     * 手绘结束后的自动平滑：单次高斯核（σ = 强度% × 40ms，毫秒定标）。
     * 只作用于绘制范围本身（旧实现会外溢 1% 并把绘制曲线整体替换为
     * 101 帧窗 ×3 遍的 box 均值 —— 手势细节被抹平）；trend 延拓消除端点
     * 内拉；pitch=0 哨兵帧不参与也不被改写；长未浊缺口不跨段桥接。
     */
    const applyPostStrokeSmoothing = useCallback(
        (points: StrokePoint[], mode: StrokeMode) =>
            applyPostStrokeSmoothingPass(points, mode, {
                rootTrackId,
                edgeSmoothnessPercent,
                editParam,
                paramViewRef,
                setParamView,
                bumpRefreshToken,
            }),
        [
            bumpRefreshToken,
            edgeSmoothnessPercent,
            editParam,
            paramViewRef,
            rootTrackId,
            setParamView,
        ],
    );

    /** Apply pitch snap to a drawn value when editParam is "pitch" and snap is enabled.
     *  When snapToggleHeld=true, the snap state is toggled (XOR with pitchSnapEnabled). */
    const snapDrawValue = useCallback(
        (v: number, snapToggleHeld = false, frame?: number): number =>
            snapDrawnValue(v, snapToggleHeld, frame, {
                pitchSnapEnabled,
                pitchSnapUnit,
                projectScale,
                scaleAtSec,
                pitchSnapToleranceCents,
                editParam,
                paramView: paramViewRef.current,
            }),
        [
            pitchSnapEnabled,
            pitchSnapUnit,
            projectScale,
            scaleAtSec,
            pitchSnapToleranceCents,
            editParam,
            paramViewRef,
        ],
    );

    // 选区 UI 状态合帧：拖拽路径逐事件调用 updateSelectionUi，而 setSelectionUi
    // 会让整个面板重渲。画布侧读 selectionRef（逐事件、无延迟），React 状态只喂
    // 非画布消费方（菜单 / 选区激活标记 / 总线发布），滞后一帧不可感知。
    const selectionUiRafRef = useRef<number | null>(null);
    const selectionUiPendingRef = useRef<{ value: ParamSelection | null } | null>(null);
    useEffect(() => {
        return () => {
            if (selectionUiRafRef.current != null) {
                cancelAnimationFrame(selectionUiRafRef.current);
                selectionUiRafRef.current = null;
            }
            selectionUiPendingRef.current = null;
        };
    }, []);

    const updateSelectionUi = useCallback(
        (next: ParamSelection | null) => {
            if (next === null) {
                // 清除必须立即生效并取消挂起设置：手势收尾后，过期选区不得在
                // 下一帧"复活"。
                if (selectionUiRafRef.current != null) {
                    cancelAnimationFrame(selectionUiRafRef.current);
                    selectionUiRafRef.current = null;
                }
                selectionUiPendingRef.current = null;
                setSelectionUi(null);
                if (morphModifierDownRef.current && !morphDragRef.current) {
                    setMorphOverlay(buildMorphOverlaysFromSelection());
                }
                return;
            }
            selectionUiPendingRef.current = { value: next };
            if (selectionUiRafRef.current == null) {
                selectionUiRafRef.current = requestAnimationFrame(() => {
                    selectionUiRafRef.current = null;
                    const pending = selectionUiPendingRef.current;
                    selectionUiPendingRef.current = null;
                    if (!pending) return;
                    setSelectionUi(pending.value);
                    if (morphModifierDownRef.current && !morphDragRef.current) {
                        setMorphOverlay(buildMorphOverlaysFromSelection());
                    }
                });
            }
        },
        [buildMorphOverlaysFromSelection, setMorphOverlay, setSelectionUi],
    );

    const {
        buildVibratoDense,
        vibratoHudAnchorRef,
        reportVibratoDragState,
        applyVibratoDragAdjustment,
        applyVibratoChoice,
        applyVibratoReset,
        finishVibratoDrag,
    } = useVibratoDragControls(args, {
        snapDrawValue,
        vibratoStateRef,
        pointerFineWheelScale,
        vibratoResetSlotsRef,
        vibratoPinchRef,
    });

    useMorphModifierEffects(args, {
        morphModifierDownRef,
        morphDragRef,
        setMorphOverlay,
        morphOverlayRef,
        buildMorphOverlaysFromSelection,
    });

    useModifierPointerSynthesis(args, { lastPointerPosRef, lastPointerTypeRef });

    /**
     * 视口 x → **连续**帧坐标（未取整）。
     *
     * 帧栅格是工程级常量（`frame_period_ms` 恒为 5.0），因此这个映射与 BPM 无关 ——
     * 选区的所有几何都由它决定，改 BPM 不会让选区移动。
     *
     * 【为什么不在这里量化】量化只发生在 `paramSelection` 的指针规则里
     * （`frameBoundLeftFromPointer` / `frameBoundRightFromPointer`）。曲线取值路径
     * （`frameToIndex`）自己会四舍五入；在这里量化会让"边界在哪"出现第二处定义。
     */
    const pointerFrame = useCallback(
        (clientX: number): number => {
            const canvas = canvasRef.current;
            if (!canvas) return 0;
            const rect = canvas.getBoundingClientRect();
            // 逆投影走 axis，与 pointerSec 同源（此前写作 `(scrollLeft + x) / pxPerBeat`，
            // 是又一套独立算式）。
            return frameFromViewportClientX({
                clientX,
                viewportLeft: rect.left,
                axis: axisFromRefs(),
                framePeriodMs,
            });
        },
        [canvasRef, axisFromRefs, framePeriodMs],
    );

    const pointerSec = useCallback(
        (clientX: number): number => {
            const canvas = canvasRef.current;
            if (!canvas) return 0;
            const rect = canvas.getBoundingClientRect();
            return secFromViewportClientX({
                clientX,
                viewportLeft: rect.left,
                // 与 `pointerFrame` 同源：一律走 `axisFromRefs`（内核真值的投影），
                // 不再就地用可能滞后的 refs 另建一份轴——那会让"同一指针位置"在两条
                // 路径上得到不同的秒数（量化残差），是框选偏移的同类根因。
                axis: axisFromRefs(),
            });
        },
        [canvasRef, axisFromRefs],
    );

    const pointerValue = useCallback(
        (clientY: number): number => {
            const canvas = canvasRef.current;
            if (!canvas) return 0;
            const rect = canvas.getBoundingClientRect();
            const y = clientY - rect.top;
            const raw = yToValue(editParam, y, rect.height);
            // render.ts 绘制 pitch 曲线时对值加了 +0.5（使曲线居于琴键中心），
            // 此处减去相同偏移，确保编辑点与显示位置对齐。
            return editParam === "pitch" ? raw - 0.5 : raw;
        },
        [canvasRef, editParam, yToValue],
    );

    const onRulerMouseDown = useCallback(
        (e: ReactMouseEvent<HTMLDivElement>) =>
            handleRulerPointerDown(
                {
                    axisFromRefs,
                    dispatch,
                },
                e,
            ),
        [axisFromRefs, dispatch],
    );

    const onScrollerAuxClick = useCallback((e: ReactMouseEvent) => {
        if (e.button === 1) e.preventDefault();
    }, []);

    /**
     * 原生滚动容器的 `scroll` 事件。
     *
     * 【已移出本 hook】本处原先无条件忽略该事件（当时的结论是"每个输入都有显式
     * 入口，事件永远只是镜像回声"）。该结论对**显式入口**成立，但原生容器仍是
     * `overflow: scroll`：触摸拖拽 / 触控板惯性 / 焦点滚入视口只会产生原生
     * `scroll`，在无条件忽略下这些输入完全失效。
     *
     * 现在由面板侧 `PianoRollPanel.onScrollerScroll` 处理，判据是"原生位置与内核
     * 当前持有的位置是否一致"（一致 = 回声，忽略；不一致 = 容器自己动了，采纳），
     * 既消掉"阶梯感"的回退，又不丢那三类输入。该处保留了完整的根因说明。
     */
    const onScrollerScroll = useCallback((e: UIEvent<HTMLDivElement>) => {
        void e;
    }, []);

    const onScrollerContextMenu = useCallback(
        (e: ReactMouseEvent) => {
            e.preventDefault();
            if (onContextMenu) {
                onContextMenu(e.clientX, e.clientY);
            }
        },
        [onContextMenu],
    );

    const onScrollerKeyDown = useCallback(
        (e: KeyboardEvent<HTMLDivElement>) =>
            handleScrollerKeyDown(
                {
                    editParam,
                    keybindingMap,
                    onEditAction,
                    pitchEnabled,
                    rootTrackId,
                    toolMode,
                },
                e,
            ),
        [rootTrackId, editParam, pitchEnabled, keybindingMap, onEditAction, toolMode],
    );

    useViewportPointerReplay();

    /**
     * 滚轮总入口（滚动 / 平移 / 缩放）。画布、标尺与自绘滚动条共用它。
     *
     * @param e 原生 wheel 事件。
     * @param forcedScrollbarZone 调用方**已判定**的滚动条轴，只有**自绘滚动条轨道**
     *   会传。轨道位于滚动容器之外（见 PianoRollPanel 的轨道注释），其上的滚轮不会
     *   冒泡到 `scroller`，因此由轨道自己把轴「托付」进来 —— 后续语义（该轴滚动 /
     *   `modifier.scrollbarZoom` 该轴缩放）与画布内的 `nativeScrollbarZoneAt` 同源，
     *   不存在第二套口径。
     *   省略时按指针位置自行判定：画布内命中原生滚动条区，而**标尺**在容器矩形
     *   之外 ⇒ 判定为 null ⇒ 走的就是画布内的那一套 keybinding 语义。
     */
    const onScrollerWheelNative = useCallback(
        (e: globalThis.WheelEvent, forcedScrollbarZone?: ScrollbarZone) =>
            handleScrollerWheel(
                {
                    applyVibratoDragAdjustment,
                    canvasRef,
                    clampViewport,
                    currentParamRange,
                    dynamicProjectSec,
                    editParam,
                    getPlayheadSec,
                    horizontalZoomChainRef,
                    horizontalZoomKb,
                    invalidate,
                    onHorizontalZoom,
                    paramViewsRef,
                    paramAxisDirectionsRef,
                    pitchViewRef,
                    playheadZoomEnabled,
                    prVerticalZoomKb,
                    pxPerSecRef,
                    scrollHorizontalKb,
                    scrollLeftRef,
                    scrollVerticalKb,
                    scrollbarZoomKb,
                    scrollerRef,
                    setParamViewport,
                    setPitchView,
                    syncScrollLeft,
                    syncTimelineEnabled,
                    timelineOffsetRef,
                    vibratoAmplitudeAdjustKb,
                    vibratoFrequencyAdjustKb,
                    vibratoPinchRef,
                    vibratoStateRef,
                    yToValue,
                    yToViewportT,
                },
                e,
                forcedScrollbarZone,
            ),
        [
            scrollerRef,
            canvasRef,
            editParam,
            yToViewportT,
            yToValue,
            pitchViewRef,
            paramViewsRef,
            paramAxisDirectionsRef,
            clampViewport,
            setPitchView,
            setParamViewport,
            invalidate,
            syncScrollLeft,
            horizontalZoomChainRef,
            onHorizontalZoom,
            syncTimelineEnabled,
            timelineOffsetRef,
            prVerticalZoomKb,
            scrollHorizontalKb,
            scrollVerticalKb,
            scrollbarZoomKb,
            horizontalZoomKb,
            vibratoAmplitudeAdjustKb,
            vibratoFrequencyAdjustKb,
            applyVibratoDragAdjustment,
            dynamicProjectSec,
            getPlayheadSec,
            playheadZoomEnabled,
            currentParamRange,
            pxPerSecRef,
            scrollLeftRef,
        ],
    );

    useVibratoDragKeyboard(args, {
        vibratoStateRef,
        vibratoResetSlotsRef,
        applyVibratoReset,
        applyVibratoChoice,
        applyVibratoDragAdjustment,
    });

    const {
        getDefaultCanvasCursor,
        getCurveValueNearPointer,
        lastPointerClientRef,
        hoverPreviewNearCurveRef,
        refreshParamValuePreview,
        isPointerNearDraggableSelection,
        findStretchSelectionEdge,
        isPointerNearStretchSelectionEdge,
        isPointerNearSelectionEdge,
    } = useCanvasHitTests(args, { pointerSec, frameToViewportPx });

    const onCanvasPointerMove = useCallback(
        (e: ReactPointerEvent<HTMLCanvasElement>) =>
            handleCanvasPointerMove(
                {
                    editParam,
                    getCurveValueNearPointer,
                    getDefaultCanvasCursor,
                    hoverPreviewNearCurveRef,
                    isEffectivePitchSnapActive,
                    isPointerNearDraggableSelection,
                    isPointerNearSelectionEdge,
                    isPointerNearStretchSelectionEdge,
                    lastPointerClientRef,
                    morphDragRef,
                    onParamValuePreviewChange,
                    panRef,
                    paramMultiSelectKb,
                    paramStretchKb,
                    paramValuePopupEnabled,
                    pitchSnapToleranceCents,
                    pitchSnapUnit,
                    pointerSec,
                    pointerValue,
                    projectScale,
                    scaleAtSec,
                    setCanvasCursor,
                    strokeRef,
                    toolMode,
                    rangeToolActive,
                },
                e,
            ),
        [
            editParam,
            getCurveValueNearPointer,
            getDefaultCanvasCursor,
            hoverPreviewNearCurveRef,
            isEffectivePitchSnapActive,
            isPointerNearDraggableSelection,
            isPointerNearSelectionEdge,
            isPointerNearStretchSelectionEdge,
            lastPointerClientRef,
            onParamValuePreviewChange,
            panRef,
            paramMultiSelectKb,
            paramStretchKb,
            paramValuePopupEnabled,
            pitchSnapToleranceCents,
            pitchSnapUnit,
            pointerSec,
            pointerValue,
            projectScale,
            scaleAtSec,
            setCanvasCursor,
            strokeRef,
            toolMode,
            rangeToolActive,
        ],
    );

    const onCanvasPointerLeave = useCallback(() => {
        if (panRef.current || strokeRef.current || morphDragRef.current) return;
        // 指针离开画布：悬停激活状态与最后位置一并失效，避免离画布后的
        // 数据刷新用过期坐标续显浮窗。
        hoverPreviewNearCurveRef.current = false;
        lastPointerClientRef.current = null;
        onParamValuePreviewChange?.(null);
        setCanvasCursor(getDefaultCanvasCursor());
    }, [
        panRef,
        strokeRef,
        hoverPreviewNearCurveRef,
        lastPointerClientRef,
        onParamValuePreviewChange,
        setCanvasCursor,
        getDefaultCanvasCursor,
    ]);

    const { onCanvasPointerDown } = useCanvasPointerDown(args, {
        activePointerGestureEndRef,
        applyMorphOverlayPreview,
        applyPostStrokeSmoothing,
        applyVibratoChoice,
        applyVibratoReset,
        axisFromRefs,
        blendDenseEdges,
        buildMorphDense,
        buildVibratoDense,
        clearActivePointerGestureEnd,
        createFineAdjustedPointerState,
        disposeFineAdjustedPointerState,
        edgeHalfSpanForIndices,
        findStretchSelectionEdge,
        finishVibratoDrag,
        frameToViewportPx,
        getDefaultCanvasCursor,
        getFineAdjustedPointerPosition,
        installDragDirectionKeyCycler,
        isEffectivePitchSnapActive,
        isPointerNearDraggableSelection,
        isSnapToggleModifierHeld,
        morphDragRef,
        morphModifierDownRef,
        morphOverlayRef,
        pointerFrame,
        pointerSec,
        pointerValue,
        reportVibratoDragState,
        setActivePointerGestureEnd,
        setMorphOverlay,
        setVibratoDragCaptureActive,
        snapDrawValue,
        updateSelectionUi,
        vibratoHudAnchorRef,
        vibratoStateRef,
    });

    useEffect(() => {
        if (!paramValuePopupEnabled) {
            onParamValuePreviewChange?.(null);
            return;
        }
        // pointerup/pointercancel 清除浮窗的同时复位悬停激活状态：拖拽/平移/
        // 点击结束后，激活与否必须由下一次 pointermove 重新判定，否则随后
        // 的数据刷新会在旧激活标记下用过期坐标续显浮窗。
        const clearPreview = () => {
            hoverPreviewNearCurveRef.current = false;
            onParamValuePreviewChange?.(null);
        };
        window.addEventListener("pointerup", clearPreview);
        window.addEventListener("pointercancel", clearPreview);
        return () => {
            window.removeEventListener("pointerup", clearPreview);
            window.removeEventListener("pointercancel", clearPreview);
        };
    }, [paramValuePopupEnabled, onParamValuePreviewChange, hoverPreviewNearCurveRef]);

    /**
     * 参数块选择模式右键幅度入口：与参数线选择共用同一份右键幅度实现。
     * 选区、参数视图与所有低层依赖都由 hook 作用域补齐；调用方只提供
     * 本次指针和块菜单回调。
     */
    const beginParamBlockMorph = useCallback(
        (args: {
            readonly selection: ParamSelection;
            readonly nativeEvent: globalThis.PointerEvent;
            readonly clientX: number;
            readonly clientY: number;
            readonly pointerId: number;
            readonly captureTarget: HTMLCanvasElement;
            readonly onCommitted?: () => void;
            readonly onContextMenu?: (x: number, y: number) => void;
            readonly commitAmplitude?: (
                segments: readonly { startFrame: number; values: number[] }[],
                authority: ParamCurveCommitAuthority,
            ) => Promise<void>;
        }): boolean => {
            const pv = paramViewRef.current;
            if (pv === null) return false;
            return beginParamSelectionMorph({
                ...args,
                applyDenseToLiveEdit,
                buildUploadSegments,
                bumpRefreshToken,
                clearActivePointerGestureEnd,
                createFineAdjustedPointerState,
                disposeFineAdjustedPointerState,
                edgeHalfSpanForIndices,
                editParam,
                ensureLiveEditBase,
                fetchCommitBaseSource,
                framePeriodMs: pv.framePeriodMs,
                getFineAdjustedPointerPosition,
                invalidate,
                liveEditActiveRef,
                liveEditOverrideRef,
                onContextMenu: args.onContextMenu ?? onContextMenu,
                onParamCommitSucceeded,
                onParamValuePreviewChange,
                paramValuePopupEnabled,
                paramView: pv,
                paramViewRef,
                requestWaveformRepaint,
                rootTrackId,
                setActivePointerGestureEnd,
                setCanvasCursor,
                setParamView,
                commitAmplitude: args.commitAmplitude,
            });
        },
        [
            applyDenseToLiveEdit,
            bumpRefreshToken,
            clearActivePointerGestureEnd,
            createFineAdjustedPointerState,
            disposeFineAdjustedPointerState,
            edgeHalfSpanForIndices,
            editParam,
            ensureLiveEditBase,
            getFineAdjustedPointerPosition,
            invalidate,
            liveEditActiveRef,
            liveEditOverrideRef,
            onContextMenu,
            onParamCommitSucceeded,
            onParamValuePreviewChange,
            paramValuePopupEnabled,
            paramViewRef,
            requestWaveformRepaint,
            rootTrackId,
            setActivePointerGestureEnd,
            setCanvasCursor,
            setParamView,
        ],
    );

    const onCanvasHoverPreview = useCallback(
        (e: ReactPointerEvent<HTMLCanvasElement>) =>
            handleCanvasHoverPreview(
                {
                    getCurveValueNearPointer,
                    hoverPreviewNearCurveRef,
                    lastPointerClientRef,
                    onParamValuePreviewChange,
                    paramValuePopupEnabled,
                },
                e,
            ),
        [
            getCurveValueNearPointer,
            hoverPreviewNearCurveRef,
            lastPointerClientRef,
            onParamValuePreviewChange,
            paramValuePopupEnabled,
        ],
    );

    /**
     * 触摸平移（双指拖动 / 选择工具在空白处单指拖动）。
     *
     * 【为什么是「按增量」而不是「按起点」】触摸手势层给的是逐帧位移，
     * 与中键平移同一种算术：横向写原生 scroller（再由 `syncScrollLeft`
     * 同任务重绘各图层），纵向写值域中心（与边缘自动滚屏同一落点）。
     *
     * 【为什么不走 dispatch】视口是命令式的（见 `pianoRollViewportBus`），
     * 每帧派发 Redux 会把 60fps 的手势变成 60 次 React 提交。
     */
    const onTouchPanBy = useCallback(
        (dx: number, dy: number) => {
            const scroller = scrollerRef.current;
            if (!scroller) return;
            if (dx !== 0) {
                scroller.scrollLeft = Math.max(0, scroller.scrollLeft - dx);
                syncScrollLeft(scroller);
            }
            if (dy !== 0) {
                const hPx = Math.max(1, viewSizeRef.current.h);
                const view =
                    editParam === "pitch"
                        ? pitchViewRef.current
                        : (paramViewsRef.current[editParam] ?? { center: 0.5, span: 1 });
                // 与中键平移同一符号约定：手指向下拖 = 值域窗口向上移动。
                const deltaCenter = (dy / hPx) * view.span;
                const next = clampViewport(editParam, {
                    span: view.span,
                    center: centerForPanDelta({
                        param: editParam,
                        directions: paramAxisDirectionsRef.current,
                        center: view.center,
                        deltaCenter,
                    }),
                });
                if (editParam === "pitch") {
                    setPitchView(next);
                } else {
                    setParamViewport(editParam, next);
                }
                invalidate();
            }
        },
        [
            clampViewport,
            editParam,
            invalidate,
            paramAxisDirectionsRef,
            paramViewsRef,
            pitchViewRef,
            scrollerRef,
            setParamViewport,
            setPitchView,
            syncScrollLeft,
            viewSizeRef,
        ],
    );

    /**
     * 取消当前正在进行的编辑手势（触摸第二根手指落下时调用）。
     *
     * 走既有的「登记收尾」通道：每个编辑手势在开始时都把收尾登记到
     * `activePointerGestureEndRef`，身份匹配才清除。因此这里调一次就等于
     * 用户按了 Esc —— 回滚乐观值、不提交、释放指针捕获。
     */
    const cancelActivePointerGesture = useCallback(() => {
        activePointerGestureEndRef.current?.();
    }, [activePointerGestureEndRef]);

    return {
        onRulerMouseDown,
        onScrollerAuxClick,
        onScrollerScroll,
        onScrollerContextMenu,
        onScrollerKeyDown,
        onScrollerWheelNative,
        onCanvasPointerMove,
        onCanvasHoverPreview,
        onCanvasPointerLeave,
        onCanvasPointerDown,
        beginParamBlockMorph,
        refreshParamValuePreview,
        /** 本工具的默认光标（块层的空白分支与通用处理器共用同一判据）。 */
        getDefaultCanvasCursor,
        /** 触摸平移（双指拖动 / 空白处单指拖动）。 */
        onTouchPanBy,
        /** 取消当前编辑手势（第二根手指落下）。 */
        cancelActivePointerGesture,
    };
}
