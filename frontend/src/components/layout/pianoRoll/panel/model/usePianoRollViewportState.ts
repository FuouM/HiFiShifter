/**
 * Viewport section of the piano-roll model: value viewports, root track and
 * separation gates, toolbar tier, canvas/scrollbar refs, scroll kernel and
 * value projection.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { setEditParam } from "../../../../../features/session/slices/paramEditorPrefsSlice";
import { resolveRootTrackId } from "../../../../../features/session/trackUtils";
import {
    buildPitchAlgoOptions,
    resolveEffectivePitchAlgo,
} from "../../../../../features/tracks/pitchAlgoOptions";
import {
    SEPARATION_PARAM_ID,
    firstGatedParamId,
    isSeparationEnabled,
} from "../../../../../features/pitch/separationGate";
import { resolveTimelineScrollRange } from "../../../timeline/runtime/timelineScrollRange";
import { TOOLBAR_MAX_TIER } from "../../../shared/toolbarOverflow";
import { useToolbarOverflowTier } from "../../../shared/useToolbarOverflowTier";
import { type PanAxisDirections } from "../../paramPan";
import { pianoRollViewportBus } from "../../pianoRollViewportBus";
import { pianoRollGestureViewportBus } from "../../pianoRollGestureViewportBus";
import { createTimelineAxis, playheadLineLeftPx } from "../../../renderKernel/timelineAxis.js";
import {
    buildChildPitchOffsetCentsParam,
    buildChildPitchOffsetDegreesParam,
    buildChildFormantOffsetCentsParam,
    isChildPitchOffsetCentsParam,
    isChildPitchOffsetDegreesParam,
    isChildFormantOffsetCentsParam,
    isChildPitchOffsetParam,
} from "../../childPitchOffsetParams";
import { readDevicePixelRatio } from "../../../../../utils/devicePixelLine";
import { useDevicePixelRatio } from "../../../../../hooks/useDevicePixelRatio";
import { toggleSecondaryParamVisibility } from "../../secondaryOverlaySelection";
import type { ParamName, ParamViewSegment, ValueViewport } from "../../types";
import type {
    MutablePianoRollKernelData,
    PianoRollGridSpec,
} from "../../kernel/host/pianoRollKernelData";
import { resolvePanelRenderViewport } from "../../kernel/viewportSource";
import { usePianoRollParamGates } from "../usePianoRollParamGates";
import { usePianoRollScrollKernel } from "../usePianoRollScrollKernel";
import {
    buildGridSpec as buildGridSpecImpl,
    yToViewportT as yToViewportTImpl,
    clampViewport as clampViewportImpl,
    getParamValueBoundsForScrollbar as getParamValueBoundsForScrollbarImpl,
    getCurrentViewportForScrollbar as getCurrentViewportForScrollbarImpl,
    syncVerticalScrollbarForViewport as syncVerticalScrollbarForViewportImpl,
} from "../sceneBuilders";
import { usePianoRollViewport } from "../usePianoRollViewport";
import { usePianoRollProjection } from "../usePianoRollProjection";
import { useProcessorParams } from "../useProcessorParams";
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";

export function usePianoRollViewportState(
    dockFormId: string | undefined,
    core: PianoRollCoreStateResult,
) {
    const {
        captureBandsRef,
        childPitchOffsetCentsParam,
        childPitchOffsetDegreesParam,
        dispatch,
        drawRef,
        editParam,
        editParamAxisDirection,
        editParamAxisUnit,
        editParamRef,
        effectiveProjectScale,
        effectiveSelectedTrackId,
        fontFamily,
        getVisualPlayheadSec,
        hostRef,
        hoveredReferenceRootTrackId,
        invalidate,
        rafRef,
        rulerPlayheadHeadRef,
        rulerPlayheadLineRef,
        s,
        selectedIsChildTrack,
        setHoveredReferenceRootTrackId,
        t,
        tVars,
        themeMode,
        visualPlayheadSecRef,
    } = core;
    // 视口（滚动 / 缩放 / 与时间轴同步）整块在 ``usePianoRollViewport`` 里。调用点必须留
    // 在原位：hook 顺序、以及 `useLayoutEffect` 的提交时机（"缩放先提交 state，再由
    // layout effect 落地"）都是行为的一部分。
    //
    // `commitViewportNow` 在下方以**函数声明**定义（hoisted），所以这里能提前把它交出去；
    // 它只在事件期被调用，不存在渲染期读到未初始化绑定的问题。
    const {
        scrollLeft,
        setScrollLeft,
        pxPerSec,
        pxPerBeat,
        dynamicProjectSec,
        scrollLeftRef,
        pxPerSecRef,
        zoomRafRef,
        paramEditorSyncTimelineRef,
        timelineOffsetRef,
        timelineOffsetPx,
        timelineSyncApplyingRef,
        horizontalZoomChainRef,
        lastScrollLeftRef,
        scrollerRef,
        viewSizeRef,
        getScrollLeftLive,
        contentWidthAt,
        handleHorizontalZoom,
    } = usePianoRollViewport({
        s,
        hostRef,
        dockFormId,
        getVisualPlayheadSec,
        commitViewportNow,
    });
    // 副参数独立显示开关，默认全部关闭
    const [secondaryParamVisible, setSecondaryParamVisible] = useState<
        Partial<Record<ParamName, boolean>>
    >({});

    const toggleSecondaryParam = useCallback((param: ParamName) => {
        setSecondaryParamVisible((prev) => toggleSecondaryParamVisibility(prev, param));
    }, []);

    const pitchViewRef = useRef<ValueViewport>({
        center: 72,
        span: 24,
    });
    type ValueViewportCommitMode = "immediate" | "coalesced";
    /**
     * The single value-viewport commit entry.
     *
     * "immediate" is for wheel / middle-pan: DOM and GL must land in the same
     * task. "coalesced" is for edge auto-scroll: the gesture's own rAF already
     * draws this frame, so another synchronous full-frame paint would double
     * the work (the reported vertical jank).
     */
    function commitValueViewport(
        param: ParamName,
        next: ValueViewport,
        mode: ValueViewportCommitMode,
    ): void {
        const clamped = clampViewport(param, next);
        if (param === "pitch") pitchViewRef.current = clamped;
        else paramViewsRef.current = { ...paramViewsRef.current, [param]: clamped };
        syncVerticalScrollbarForViewport(param, clamped);
        publishInteractionViewport(param, clamped);
        if (mode === "immediate") {
            paintNow();
            return;
        }
        const host = hostRef.current;
        if (host) host.invalidate();
        else invalidate();
    }

    const setPitchView = useCallback(
        (next: ValueViewport) => {
            // 值域视口是**竖轴的手势提交点**：滚动条 thumb 已同步写下 DOM，曲线 /
            // 音高键 / 数值轴（GL）必须在**同一任务**里提交，否则竖轴平移/缩放时
            // 这些线比滚动条慢一帧到几帧（见 `paintNow`）。
            commitValueViewport("pitch", next, "immediate");
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [invalidate],
    );

    const paramViewsRef = useRef<Record<string, ValueViewport>>({});
    const paramAxisDirectionsRef = useRef<PanAxisDirections>(s.paramAxisDirections);
    paramAxisDirectionsRef.current = s.paramAxisDirections;
    const setParamViewport = useCallback(
        (param: string, next: ValueViewport) => {
            // 同 `setPitchView`：竖轴的手势提交点，DOM 与 GL 必须同任务。
            commitValueViewport(param as ParamName, next, "immediate");
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [invalidate],
    );

    function publishInteractionViewport(param: string, view: ValueViewport): void {
        const size = viewSizeRef.current;
        pianoRollGestureViewportBus.publish({
            scrollLeftPx: scrollLeftRef.current,
            pxPerSec: pxPerSecRef.current,
            viewportWidthPx: size.w,
            viewportHeightPx: size.h,
            param,
            valueCenter: view.center,
            valueSpan: view.span,
            dpr: readDevicePixelRatio(),
        });
    }

    /**
     * Edge auto-scroll lands here for the value axis.
     *
     * Only refs / kernel writes; the current gesture's rAF (or the host frame
     * loop) owns the paint. The old path called setPitchView() -> paintNow()
     * on every driver tick, which is exactly the vertical jank.
     *
     * 【为什么只收「中心」而不是 scrollTop】值轴的积分器直接产出 Δ值（见
     * kernel/valueAxisEdgeScroller）。把中心再翻译成 1600px 的 scrollTop 代理域
     * 会让单帧步长在值域上失去上限 —— 那正是"上下滚动手感极差"的根因。
     */
    const applyValueScrollCenter = useCallback(
        (center: number) => {
            const param = editParamRef.current;
            const current = getCurrentViewportForScrollbar(param);
            commitValueViewport(param, { center, span: current.span }, "coalesced");
        },
        // All reads are refs / hoisted functions; a stable identity keeps the
        // edge driver and the interaction callback from rebuilding every frame.
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [],
    );

    const rootTrackId = useMemo(() => {
        return resolveRootTrackId(s.tracks, effectiveSelectedTrackId);
    }, [effectiveSelectedTrackId, s.tracks]);

    const rootTrack = useMemo(() => {
        if (!rootTrackId) return null;
        return s.tracks.find((tr) => tr.id === rootTrackId) ?? null;
    }, [s.tracks, rootTrackId]);

    // 算法下拉的选项与取值：唯一来源（见 pitchAlgoOptions.ts）。不可用时
    // vslib 从列表消失；当前值已是 vslib 时保留并标注"不可用"，避免下拉框
    // 回退显示成 nsf-hifigan 而谎报轨道真实算法。
    const pitchAlgoOptions = useMemo(
        () =>
            buildPitchAlgoOptions({
                noneLabel: t("common_none"),
                vslibAvailable: s.vslibAvailable,
                formatUnavailable: (label) => tVars("algo_unavailable_label", { name: label }),
                currentValue: rootTrack?.pitchAnalysisAlgo,
            }),
        [t, tVars, s.vslibAvailable, rootTrack?.pitchAnalysisAlgo],
    );

    const childFormantOffsetParam = useMemo(() => {
        if (!effectiveSelectedTrackId || !selectedIsChildTrack) return null;
        // 归一后再判：未识别的算法在后端按默认算法（nsf-hifigan）渲染，而
        // nsf-hifigan 链路是支持子轨道共振峰偏移的（见
        // `does_clip_need_processor_render` 的 `has_child_formant_offset`）——
        // 用原始字符串判断会把这个控件藏掉，功能在后端生效、界面却给不了入口。
        const algo = resolveEffectivePitchAlgo(rootTrack?.pitchAnalysisAlgo);
        if (algo !== "nsf_hifigan_onnx" && algo !== "vslib") return null;
        return buildChildFormantOffsetCentsParam(effectiveSelectedTrackId);
    }, [effectiveSelectedTrackId, selectedIsChildTrack, rootTrack?.pitchAnalysisAlgo]);

    const pitchGroupActive =
        editParam === "pitch" ||
        editParam === childPitchOffsetCentsParam ||
        editParam === childPitchOffsetDegreesParam;
    // 工具栏上的音高组按钮使用简写（非中文语系为 PIT），完整名称放入 ToolTip。
    const pitchGroupLabel =
        editParam === childPitchOffsetCentsParam
            ? t("child_pitch_mode_cents")
            : editParam === childPitchOffsetDegreesParam
              ? t("child_pitch_mode_degrees")
              : t("param_btn_pitch");
    const pitchGroupTooltip =
        editParam === childPitchOffsetCentsParam
            ? t("child_pitch_offset_cents_label")
            : editParam === childPitchOffsetDegreesParam
              ? t("child_pitch_offset_degrees_label")
              : t("common_pitch");

    // 声码器参数描述符 + 当前参数元数据 + 三个标签映射。
    const {
        processorParams,
        processorParamsRef,
        processorStaticParams,
        processorStaticValues,
        orderedProcessorParams,
        currentParamRange,
        currentParamDefaultValue,
        currentParamQuantizeUnit,
        handleStaticParamChange,
        getProcessorParamLabel,
        getProcessorParamShortLabel,
        getStaticOptionLabel,
    } = useProcessorParams({
        rootTrack,
        rootTrackId,
        editParam,
        paramViewsRef,
        invalidate,
        t,
    });

    // 当 processorParams 变化时，若 editParam 不在可用集合内，自动回退到 pitch
    useEffect(() => {
        const available = new Set([
            "pitch",
            ...processorParams.map((p) => p.id),
            ...(childPitchOffsetCentsParam ? [childPitchOffsetCentsParam] : []),
            ...(childPitchOffsetDegreesParam ? [childPitchOffsetDegreesParam] : []),
            ...(childFormantOffsetParam ? [childFormantOffsetParam] : []),
        ]);
        if (isChildPitchOffsetParam(editParam)) {
            if (!selectedIsChildTrack || !effectiveSelectedTrackId) {
                dispatch(setEditParam("pitch"));
                return;
            }
            if (isChildPitchOffsetCentsParam(editParam)) {
                const expected = buildChildPitchOffsetCentsParam(effectiveSelectedTrackId);
                if (editParam !== expected) {
                    dispatch(setEditParam(expected));
                    return;
                }
            }
            if (isChildPitchOffsetDegreesParam(editParam)) {
                const expected = buildChildPitchOffsetDegreesParam(effectiveSelectedTrackId);
                if (editParam !== expected) {
                    dispatch(setEditParam(expected));
                    return;
                }
            }
            if (isChildFormantOffsetCentsParam(editParam)) {
                const expected = buildChildFormantOffsetCentsParam(effectiveSelectedTrackId);
                if (editParam !== expected) {
                    dispatch(setEditParam(expected));
                    return;
                }
            }
        }

        if (!available.has(editParam)) {
            dispatch(setEditParam("pitch"));
        }
    }, [
        processorParams,
        editParam,
        dispatch,
        childPitchOffsetCentsParam,
        childPitchOffsetDegreesParam,
        childFormantOffsetParam,
        effectiveSelectedTrackId,
        selectedIsChildTrack,
    ]);

    // ── 气声分离开关状态 ────────────────────────────────────────────────────
    //
    // 开关值为 1 表示"做谐波/噪声分离"。它是气声音量与张力共同的前提：
    // 关闭时两者置灰、不可编辑，且不参与合成（后端在 `ClipProcessContext`
    // 构造点剥离这两条曲线，因此也不会走 HNSEP）。
    // 阈值语义见 `separationGate.ts`（与后端 `extra_param_enabled` 同口径）。
    //
    // `separationDesc` 同时决定开关**是否存在**：该描述符只挂在 nsf-hifigan 的
    // 描述符表里（见 `renderer/chain.rs` 的 `HIFIGAN_PARAM_DESCRIPTORS`），
    // 因此 world / vslib 下开关不渲染 —— 那两种算法本就没有气声 / 张力参数。
    const separationDesc = useMemo(
        () => processorStaticParams.find((sp) => sp.id === SEPARATION_PARAM_ID) ?? null,
        [processorStaticParams],
    );
    const separationEnabled = useMemo(() => {
        const defaultValue =
            separationDesc && separationDesc.kind.type === "static_enum"
                ? separationDesc.kind.default_value
                : 0;
        return isSeparationEnabled(processorStaticValues[SEPARATION_PARAM_ID], defaultValue);
    }, [separationDesc, processorStaticValues]);

    // 分离开关在工具栏上的落点：被门禁组（气声 + 张力）的**组首**。
    //
    // 【为什么是组首而不是"算法下拉之前"】开关只随 nsf-hifigan 出现；若把它放在
    // 工具栏最右端（算法下拉左侧），切换算法时它整块消失 / 出现，会把音量、声像、
    // 算法选项一起推来推去。放在参数组内部后，它右侧紧邻的就是固定的
    // 「音量 → 动态 → 声像」，消失时右侧纹丝不动。
    //
    // 位置由 `firstGatedParamId` 从门禁列表推导（见该函数说明），不写死具体 id。
    const separationSwitchAnchorParamId = useMemo(
        () => (separationDesc ? firstGatedParamId(orderedProcessorParams.map((p) => p.id)) : null),
        [separationDesc, orderedProcessorParams],
    );

    // ── 工具栏横向不足时的分级隐藏 ──────────────────────────────────────────
    //
    // 参数编辑器工具栏是**一整行**（标题 / 工具 / 平滑度在左，参数药丸 / 算法在右，
    // 同属 `h-qt-bar-main` 这一个容器），因此只观察这一个容器：任一处放不下即升级。
    // 完整层级见 `toolbarOverflow.ts` 的 `TOOLBAR_MAX_TIER`：
    //   1 标题 · 2 算法文本 · 3 张力药丸 · 4 气声药丸（开关保留）· 5 平滑度文本 ·
    //   6 平滑度数值 · 7 平滑度滑块 · 8 导入 MIDI · 9 参考轨道组文本 ·
    //   10 静态参数 + 算法下拉 → 「⋯」· 11 参数药丸整排 → 「⋯」
    // 原则是**只砍冗余、不砍入口**：被隐藏项要么是纯装饰文字（旁边控件已表达同一信息），
    // 要么功能另有入口；唯一入口（如参考轨道组、分离开关）只瘦身、不隐藏。
    // 平滑度滑块是**控件**、数值只是读数，故数值（6）先于滑块（7）让位。
    //
    // 【层级只能改 `display`】任何"到了某一级就不渲染"的写法都会让判据自反馈并振荡 ——
    // 铁律见 `toolbarOverflow` 模块头。视图侧只允许用 `<ToolbarSlot hideAt/showAt>`。
    const toolbarRowRef = useRef<HTMLDivElement | null>(null);
    const toolbarTier = useToolbarOverflowTier(toolbarRowRef, TOOLBAR_MAX_TIER);

    // 门禁与可见性（Compose / 分离两道门禁、药丸让位、参考轨道与副参数的眼睛）
    // 整块在 `usePianoRollParamGates` 里（见该文件头）。调用点留在原位：它内部注册的
    // 两个 effect 的相对顺序是行为的一部分。
    const {
        gatedPillHideOrder,
        composeEnabled,
        groupTrackIds,
        referenceRootTrackOptions,
        visibleReferenceRootTrackIds,
        pitchHardDisableReason,
        childPitchHardDisableReason,
        pitchEnabled,
        visibleSecondaryParamIds,
        updateVisibleReferenceRootTrackIds,
    } = usePianoRollParamGates({
        dispatch,
        editParam,
        s,
        rootTrackId,
        rootTrack,
        orderedProcessorParams,
        processorParams,
        separationEnabled,
        secondaryParamVisible,
        setSecondaryParamVisible,
        hoveredReferenceRootTrackId,
        setHoveredReferenceRootTrackId,
        t,
    });

    // 【已删除 `secPerBeat = 60 / bpm`】参数编辑器的选区、剪贴板映射、交互换算、
    // 取数窗口全部改为**帧制**（工程级常量栅格，见 `paramSelection.ts`），BPM 只
    // 剩下一个消费者：网格与标尺（`buildTimelineTicks` 直接读 `s.bpm` + Tempo Map）。
    // 因此这里不再需要"每拍秒数"，改 BPM 也不会再牵动选区或触发曲线重取。
    const contentWidth = contentWidthAt(pxPerSec);

    const axisCanvasRef = useRef<HTMLCanvasElement | null>(null);
    const axisWrapRef = useRef<HTMLDivElement | null>(null);
    const scrollStateRafRef = useRef<number | null>(null);
    /**
     * **上一次镜像写入 scroller 的原生偏移**（两轴各自记录）。
     *
     * 用途只有一个：判定原生 `scroll` 事件是不是镜像回写造成的**回声**
     * （见 `timeline/scrollEcho` 的 `isMirrorEcho`）。判据必须拿"我上次写下的值"做
     * 基准，而不是拿内核的当前值——连续滚动 / 缩放时事件报的是**上一帧**镜像的值，
     * 与内核此刻已差一整帧位移，用它判会稳定地把回声误收成用户输入，进而把量化误差
     * 推回共享视口，让时间轴跟着抽动。
     *
     * 初值 `NaN` = 从未写过 → 一律判"不是回声"（宁可多采纳一次也不吞掉首帧前的输入）。
     */
    const lastMirroredScrollLeftRef = useRef(Number.NaN);
    const lastMirroredScrollTopRef = useRef(Number.NaN);

    const rulerContentRef = useRef<HTMLDivElement | null>(null);
    const gridLayerRef = useRef<HTMLDivElement | null>(null);

    // ── 渲染内核（滚动 / 视口所有权）────────────────────────────────────
    //
    // 【所有权在谁手里】内核是唯一渲染路径，宿主持有滚动真值，**原生 scroller 只是
    // 被动镜像**——宿主每帧把真值写回它，使尚未迁移的输入代码（中键拖拽、框选自动
    // 滚动等直接读写 `scroller.scrollLeft` 的地方）读到的仍是同一份位置，行为不变。
    // 各图层由宿主的帧回调 `applyScrollLayers` 驱动（取代此前的 `scroll` 事件）。
    //
    /**
     * 内核数据镜像（每次 render 更新字段，宿主每帧现读）。
     *
     * 特殊说明：显式标注为 `PianoRollKernelData` 而不是让它靠初始值推断——推断出的
     * 窄类型会让后续写入 `grid`（可选字段）报错，也会漏掉字段名拼写错误。
     */
    const kernelDataRef = useRef<MutablePianoRollKernelData>({
        projectSec: 1,
        valueDomain: { min: 0, max: 1, span: 1 },
        grid: null,
        overlay: null,
        selectionBand: null,
        paramBlocks: null,
        paramBlocksVisible: false,
        paramBlockSamples: null,
    });
    /**
     * 块手势事务的曲线帧。存在时，曲线层和块样本都只读这一份冻结窗口；
     * React 的 paramView / live 层即使异步刷新也不能参与当前帧。
     */
    const paramBlockInteractionCurveRef = useRef<ParamViewSegment | null>(null);
    /** 自绘滚动条的 thumb（恒挂载）。 */
    const hScrollbarThumbRef = useRef<HTMLDivElement | null>(null);
    const vScrollbarThumbRef = useRef<HTMLDivElement | null>(null);
    /** 自绘滚动条的**轨道**（承接「点空白翻页」，恒挂载）。 */
    const hScrollbarTrackRef = useRef<HTMLDivElement | null>(null);
    const vScrollbarTrackRef = useRef<HTMLDivElement | null>(null);
    /** GL 静态层画布：网格 / 键盘几何，恒挂载（它是这些图层的唯一绘制者）。 */
    const glCanvasRef = useRef<HTMLCanvasElement | null>(null);
    /** 键盘轴 GL 画布（阶段 2/3）：键盘几何 + 音名标签。独立画布：轴列不随横向滚动移动。 */
    const glAxisCanvasRef = useRef<HTMLCanvasElement | null>(null);
    /** 动态叠加层 GL 画布（阶段 2/3）：播放头，位于曲线层之上，恒挂载。 */
    const glOverlayCanvasRef = useRef<HTMLCanvasElement | null>(null);

    const [viewSize, setViewSize] = useState({ w: 1, h: 1 });
    /**
     * 当前 dpr（React 形态）：仅供**渲染期内联样式**里的物理像素线宽使用。
     * 命令式绘制路径每帧现读 `readDevicePixelRatio()`，不经此值。
     */
    const devicePixelRatio = useDevicePixelRatio();
    const [timeDisplaySettingsOpen, setTimeDisplaySettingsOpen] = useState(false);
    // 参数编辑器的内容绘制在 sticky 视口层中，滚动范围由后面的 spacer 提供。
    // 两个子元素按垂直方向堆叠，因此 scrollWidth 取二者宽度最大值；
    // 想让原生最大滚动位置为「工程宽」，spacer 需再加一个视口宽。
    //
    // 【不变量：与轨道视图同一份可滚范围】这里复用轨道视图的同一个函数
    // （`resolveTimelineScrollRange`），两者都传自己的视口宽——于是两个面板的
    // 最大滚动位置**逐值相等**（都 = 内容宽）。
    //
    // 【为什么同步偏移不进这里（用户报告的「工程结尾右侧空白长度不同」）】spacer 的
    // 宽度决定原生最大滚动位置。此前同步开启时会再加一个 `timelineOffsetPx`，参数
    // 编辑器因此比轨道视图多出一段「只有自己能滚」的空白：滚到最右时轨道视图停在
    // 内容宽处（工程结尾落在轨道区左缘），参数编辑器却能再滚一个偏移量（工程结尾落到
    // 轨道区左缘以左），两个面板不再对齐。偏移是**纯投影量**，只改内容画在屏幕上的
    // 位置（见内核宿主的 `horizontalOffsetPx`），不参与可滚范围。
    const timelineScrollRange = useMemo(
        () => resolveTimelineScrollRange({ contentWidth, viewportWidth: viewSize.w }),
        [contentWidth, viewSize.w],
    );
    const paddedContentWidth = timelineScrollRange.paddedContentWidth;

    useLayoutEffect(() => {
        const el = scrollerRef.current;
        if (!el) return;
        const ro = new ResizeObserver(() => {
            // 【为什么用 clientWidth（整数）而不是 getBoundingClientRect（分数）】
            // 这个值同时是下方 sticky 包裹层的 CSS `width`（`style={{ width: viewSize.w }}`）
            // 与各画布 `rasterize` 的 CSS 尺寸入参。包裹层是 `overflow: hidden`，
            // 画布被 `rasterize` 吸附到设备像素后最多比它宽 `0.5 / dpr` CSS px ——
            // 这点亚像素差被裁掉、不产生滚动条；反过来若取分数宽度，包裹层与画布
            // 会各自落在不同的亚像素相位上，投影锚点（left: 0）之外的边缘更容易露缝。
            // 用整数是"最不易出错"的一侧；`Math.floor` 在此是恒等操作
            //（clientWidth 已是整数），保留只为显式表达"这里要的是整数 CSS 宽"。
            const w = Math.max(1, Math.floor(el.clientWidth));
            const h = Math.max(1, Math.floor(el.clientHeight));
            viewSizeRef.current = { w, h };
            setViewSize({ w, h });
            // 视口尺寸（含首次测量）必须立即同步到参数编辑器总线：总线
            // 初始窗口是 1px 占位，PianoRollWaveformSurface 按总线 axis
            // 裁剪（窗口外 clip 直接跳过、不发起取数）——fresh 应用在
            // 首次滚动/缩放之前总线永远不会被 emit，波形因此无法显示。
            pianoRollViewportBus.emit(scrollLeftRef.current, pxPerSecRef.current, w);
            // ResizeObserver 只在挂载时注册，回调必须读**当前**参数轴（切换参数后
            // 再触发 resize 时，用 mount 时的 editParam 会把旧参数的 valueCenter /
            // valueSpan 广播到交互视口总线）。同文件 applyValueScrollCenter 的惯例。
            const param = editParamRef.current;
            publishInteractionViewport(param, getCurrentViewportForScrollbar(param));
        });
        ro.observe(el);
        return () => ro.disconnect();
        // 刻意只挂载一次：ResizeObserver 的回调只读 ref / 稳定总线，
        // publishInteractionViewport 与 getCurrentViewportForScrollbar 是每次
        // render 重建的普通函数，进 deps 会让缩放/参数切换时反复重注册 observer。
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [pxPerSecRef, scrollLeftRef, scrollerRef, viewSizeRef]);

    /**
     * 标尺播放头线的**首帧与缩放后**定位。
     *
     * 【为什么位置不再交给 React 渲染】见 `TimeRulerPlayhead.positionFromProps`：
     * React 只持有 30Hz 的已提交播放头，而画布/GL 上的播放头用的是 60Hz 插值
     * 位置，两者同时写 `style.left` 会让标尺上的线落在旧位置 —— 用户看到的就是
     * "标尺的播放头与参数编辑器里的播放头分离"。
     *
     * 这里用 layout effect（绘制前执行）补上首帧与缩放后的位置，播放/滚动期间的
     * 逐帧位置由 `PianoRollPlayheadBridge` 的共享视觉时钟与 `applyScrollLayers` 负责。
     */
    useLayoutEffect(() => {
        // 内核宿主每帧都在写这两个元素（单写者原则，见 4b0bbb40）：此 effect 只在
        // 无宿主的回退路径补首帧/缩放后定位，否则一次一帧过期的 React 提交会把
        // 播放头拉回旧位置（"标尺播放头与主体分离"回归）。
        if (hostRef.current !== null) {
            return;
        }
        // 缩放取**内核真值**（与 GL 播放头、标尺平移同一口径）：面板的 React
        // `pxPerSec` 是请求值，内核可能因视口宽度变化而钳制它，用请求值定位会与
        // 主体播放头差一个 `播放头秒数 × 缩放差`。此分支只在无宿主时执行，
        // 因此没有内核视口可取，直接退回面板值。
        const view = resolvePanelRenderViewport({
            kernelView: null,
            refPxPerSec: pxPerSecRef.current,
            refScrollLeftPx: scrollLeftRef.current,
        });
        const leftPx = playheadLineLeftPx(
            createTimelineAxis({
                pxPerSec: view.pxPerSec,
                scrollLeftPx: view.scrollLeftPx,
                viewportWidthPx: viewSizeRef.current.w,
                dpr: readDevicePixelRatio(),
            }),
            visualPlayheadSecRef.current,
        );
        if (rulerPlayheadLineRef.current) {
            rulerPlayheadLineRef.current.style.left = `${leftPx}px`;
        }
        if (rulerPlayheadHeadRef.current) {
            rulerPlayheadHeadRef.current.style.left = `${leftPx}px`;
        }
    }, [
        hostRef,
        pxPerSec,
        pxPerSecRef,
        rulerPlayheadHeadRef,
        rulerPlayheadLineRef,
        scrollLeftRef,
        viewSizeRef,
        visualPlayheadSecRef,
    ]);

    useEffect(() => {
        return () => {
            if (scrollStateRafRef.current != null) {
                cancelAnimationFrame(scrollStateRafRef.current);
                scrollStateRafRef.current = null;
            }
            if (zoomRafRef.current != null) {
                cancelAnimationFrame(zoomRafRef.current);
                zoomRafRef.current = null;
            }
            if (rafRef.current != null) {
                cancelAnimationFrame(rafRef.current);
                rafRef.current = null;
            }
        };
    }, [rafRef, zoomRafRef]);

    // 内核宿主 + 各图层的同帧落地整块在 `usePianoRollScrollKernel` 里（见该文件头）。
    // 调用点留在原位：这几个函数的声明位置就是它们的**使用顺序**——`syncScrollLeft` 在
    // 各交互与滚动路径里被延迟读取（与 `commitViewportNow` 提前交给
    // `usePianoRollViewport` 是同一模式），其余调用者都在本行之后。
    const {
        applyScrollLayers,
        applyHorizontalScrollPosition,
        applyEdgeScrollLeft,
        syncScrollLeft,
    } = usePianoRollScrollKernel({
        s,
        hostRef,
        scrollerRef,
        scrollLeftRef,
        lastScrollLeftRef,
        lastMirroredScrollLeftRef,
        lastMirroredScrollTopRef,
        pxPerSecRef,
        viewSizeRef,
        paramEditorSyncTimelineRef,
        timelineOffsetRef,
        timelineSyncApplyingRef,
        scrollStateRafRef,
        setScrollLeft,
        visualPlayheadSecRef,
        rulerPlayheadLineRef,
        rulerPlayheadHeadRef,
        captureBandsRef,
        rulerContentRef,
        gridLayerRef,
        drawRef,
        kernelDataRef,
        editParamRef,
        pitchViewRef,
        paramViewsRef,
        hScrollbarThumbRef,
        vScrollbarThumbRef,
        hScrollbarTrackRef,
        vScrollbarTrackRef,
        glCanvasRef,
        glAxisCanvasRef,
        glOverlayCanvasRef,
        getCurrentViewportForScrollbar,
        getParamValueBoundsForScrollbar,
        /*
         * 块由宿主按实时轴 + 实时值域直接绘制与命中，视口变化不需要 React
         * 重新投影；宿主自己的滚动订阅已经会请求完整帧提交。
         */
    });

    /**
     * **立即**提交一帧（有宿主时同任务提交，否则退回标脏 rAF）。
     *
     * 【为什么需要它：DOM / Canvas2D 与 GL 必须落在同一个任务里】
     * 面板的权威写入点（缩放落地、共享视口应用、值域平移/缩放）会同步写 DOM /
     * Canvas2D。若 GL 侧（参数线 / 原始音高线 / 播放头）等下一帧才跟上，同一份视口
     * 就被两套图层分帧呈现——用户看到的就是"这些线迟缓几帧渲染"。
     *
     * 实测（Chrome，参数编辑器内滚轮缩小，按帧记录两个绘制路径的 scrollLeft）：
     * 面板在 t=6384 写下 DOM/Canvas2D，GL 到 t=6446 才用同一个值重绘（React 提交 +
     * rAF 重新排队，慢一帧到数帧）。改用本方法后两者同任务提交，手感与旧实现
     * （原生滚动 + 在事件里同步重绘）一致。
     *
     * 与 `invalidate()` 的分工：数据变更（编辑结果、主题、音阶）仍走 rAF 合并；
     * **用户手势的视口提交**走本方法。
     */
    function paintNow(): void {
        const host = hostRef.current;
        if (host) {
            host.paintNow();
            return;
        }
        invalidate();
    }

    /**
     * 视口提交的统一入口：内核写入 + 各图层**同任务**提交。
     *
     * 流程：内核写入（含钳制与标脏）→ `paintNow()`（同一任务的 GL + DOM + Canvas2D 提交）。
     *
     * 【缩放必须与位置**一起**写入内核（否则画布层会抽搐一帧）】
     * 只写位置时，内核仍是**旧缩放**：本函数紧接着的同帧绘制（波形 / 参数线 / 播放头 /
     * 选区都在 GL 或 Canvas2D 上）就会用旧缩放画出新位置，而 DOM 侧的标尺 / 网格（由
     * React 的 `pxPerSec` 驱动）已经是新缩放——一屏之内两套缩放，下一帧才被纠正。
     * 实测（Chrome，参数编辑器内滚轮缩放，日志打在绘制前）：`kernelPps=150 targetPps=165`
     * ——画布按 150 画、DOM 按 165 画。传 `pxPerSecAtCommit` 后内核先原子换到新缩放，
     * 同帧绘制即与 DOM 一致（`kernelPps=165 targetPps=165`）。
     *
     * 特殊说明：宿主尚未创建（挂载期）时退回 `applyScrollLayers` 直接写 DOM，与各调用点
     * 原本的兜底语义一致。
     *
     * @param drawingScrollLeft 目标水平位置（绘制坐标）。
     * @param pxPerSecAtCommit 本次提交应生效的缩放；缺省表示缩放不变（纯滚动）。
     */
    function commitViewportNow(drawingScrollLeft: number, pxPerSecAtCommit?: number): void {
        const host = hostRef.current;
        if (host) {
            if (pxPerSecAtCommit !== undefined && Number.isFinite(pxPerSecAtCommit)) {
                // 缩放 + 位置**一次原子写入**：内核用新缩放算上限并钳制，随后同帧绘制
                // 用的就是新缩放（见上方说明）。
                host.setViewport({ pxPerSec: pxPerSecAtCommit, scrollLeft: drawingScrollLeft });
            } else {
                applyHorizontalScrollPosition(drawingScrollLeft);
            }
            host.paintNow();
            return;
        }
        applyHorizontalScrollPosition(drawingScrollLeft);
        applyScrollLayers(drawingScrollLeft);
    }

    // 内核数据镜像：每次 render 更新字段（宿主每帧现读，不触发重建）。
    //
    // 特殊说明 1：`projectSec` 必须是**秒**而不是 `contentWidth`（像素）——宿主内部
    // 会自行乘以 pxPerSec 得到内容宽，传像素会让内容宽度被放大 pxPerSec 倍，
    // 横向滚动条 thumb 缩成一条线。
    //
    // 特殊说明 2：值域（`min/max/span`）必须与面板当前视口同源。宿主用它把像素位置
    // 换算成值域中心；若停留在占位值，竖向换算的比例就错了——表现为钢琴键盘整体
    // 偏移一个八度、竖向滚动条 thumb 位置也不对（曾实际发生）。
    //
    // 特殊说明 3：`span` 用**当前视口**的跨度（而非值域全长）。竖向像素位置 ↔ 值域
    // 中心的映射依赖 span，用错会让滚到同一位置对应的中心值不同。

    /**
     * 构建 GL 场景层的网格输入（阶段 2）。
     *
     * 流程：由 `editParam` 判定网格种类 → 取值域边界与当前视口 → 解析该主题的两条
     * 网格线颜色（以及钢琴背景 / 音阶高亮颜色）为数值 RGBA → 绑定 `valueToY` →
     * pitch 下再补键盘颜色与音阶音级。
     *
     * 特殊说明 1：`valueToY` 传的是**面板自己的**那个函数（只绑定 `editParam`），
     * 与 Canvas2D 路径共用同一份投影——这正是两种渲染模式网格不会错位的原因。
     *
     * 特殊说明 2：颜色经 `parseRgbaColor` 解析为 0..1 浮点，因为 GL 上传统一用浮点；
     * 在渲染热路径上反复解析 CSS 字符串是纯浪费，故在镜像更新（低频）时做。
     * 解析失败（拿到 NaN）时退回**不透明黑**——宁可颜色不对也不要上传 NaN，
     * NaN 会让整个实例属性失效、整层消失。
     *
     * 特殊说明 3（音阶高亮）：条件与旧 Canvas2D 分支**逐字对齐**——`always` 模式且
     * 存在工程音阶时才给音级集合（`off` / 无音阶时给空数组，等价于不高亮）。
     * 有 Tempo Map 音阶变化时走**分段**路径（每段按自己的音阶、全工程范围），宿主
     * 逐帧投影 + 实例层裁剪负责"哪些段可见"；无分段时退回单一工程音阶的均匀路径。
     *
     * 特殊说明 4（钢琴背景）：黑键行背景带**恒开**、无开关、无持久化设置；它只是
     * 纹理，与音阶高亮（语义）互不影响，后者在 GL 实例顺序上压在它之上。
     *
     * @returns 网格输入；GL 关闭或无法解析时返回 null（宿主按"没有网格"处理）。
     */
    function buildGridSpec(): PianoRollGridSpec | null {
        return buildGridSpecImpl({
            clampViewport,
            dynamicProjectSec,
            editParam,
            editParamAxisUnit,
            paramAxisDirectionsRef,
            effectiveProjectScale,
            fontFamily,
            getCurrentViewportForScrollbar,
            getParamValueBoundsForScrollbar,
            processorParamsRef,
            s,
            themeMode,
            valueToY,
        });
    }

    /**
     * 内核数据镜像：项目时长 / 值域 / 网格输入。
     *
     * 特殊说明 1：网格输入必须每次构建——它是 GL 静态层的唯一来源（Canvas2D 侧的
     * 音高网格分支已整体删除，网格只有 GL 一个绘制者）。颜色解析会创建 DOM 探针
     * （`normalizeCssColor`），但这是唯一路径，没有可省的余地。
     *
     * 特殊说明 2（**依赖项必须覆盖 buildGridSpec 读取的全部输入**）：本 effect 是
     * 镜像里 `grid` 的**唯一**写入点，因此 `buildGridSpec` 读到的每一个输入都必须
     * 在依赖里出现，否则该输入变化时镜像不刷新、签名不变、GL 几何不重建——症状
     * 正是"点了按钮但画面纹丝不动"。因此除视口 / 参数外，还必须含：
     * - `themeMode`：决定两套配色（切主题后背景带与网格线都要换色）；
     * - `s.scaleHighlightMode`：决定音阶高亮是否产生音级集合（缺陷 #6）；
     * - `effectiveProjectScale`：换调 / 换音阶后高亮的音级集合变化。
     *
     * 实测（补依赖之前）：点击「音阶高亮」按钮后 Redux 状态确实翻转（按钮 variant
     * `ghost → solid`），但 GL 画布的像素**完全不变**——本 effect 没重跑，镜像里的
     * `grid` 还是旧对象（连带旧签名），几何自然不重建。补上依赖后同样操作能画出
     * 琥珀色强调线（像素级实测：变化行数 = 音阶音级数 × 每线设备像素行数，且再点
     * 一次回到逐像素相同）。
     */
    useLayoutEffect(() => {
        const bounds = getParamValueBoundsForScrollbar(editParam);
        const view = clampViewport(editParam, getCurrentViewportForScrollbar(editParam));
        kernelDataRef.current.projectSec = dynamicProjectSec;
        kernelDataRef.current.valueDomain = {
            min: bounds.min,
            max: bounds.max,
            span: view.span,
        };
        kernelDataRef.current.grid = buildGridSpec();
        // pxPerSec 由面板解析后写入内核（阶段 1 不迁移缩放，见宿主文件头）。
        hostRef.current?.setPxPerSec(pxPerSec);
        // 同步偏移会改变**水平上限**（原生域 = 内容宽 + 偏移），必须按新边界重钳。
        hostRef.current?.reclamp();
        hostRef.current?.invalidate();
        // `pitchViewRef` / `paramViewsRef` 是 ref（变更不触发渲染），故依赖项里无法列出；
        // 值域跨度变化由下面的显式同步点负责（`syncVerticalScrollbarForViewport`）。
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [
        dynamicProjectSec,
        pxPerSec,
        editParam,
        processorParams,
        s.paramEditorSyncTimeline,
        timelineOffsetPx,
        // 见特殊说明 2：buildGridSpec 读到的主题 / 高亮 / 音阶都必须在此列出。
        themeMode,
        // 字形字体：buildGridSpec 把它嵌进 spec（宿主据此重建键盘 / 轴文字的字形
        // 图集）；换字体后漏了它，GL 文字会停留在旧字体上，直到别的输入变化。
        fontFamily,
        s.scaleHighlightMode,
        effectiveProjectScale,
        // 纵轴展示单位（倍率 / dB）：同样是 buildGridSpec 的输入，漏了就是
        // "点了切换但刻度纹丝不动"（签名不变 → GL 几何与文字都不重建）。
        editParamAxisUnit,
        // pan 方向：只改刻度文字/投影，不改内部值；必须触发网格镜像重建。
        editParamAxisDirection,
        // Tempo Map 分段音阶（缺陷 #6）：换 Tempo Map 会换分段。
        s.tempoMap,
    ]);

    // 渲染期刷新 syncScrollLeft 引用（useCallback 化后引用仅在同步开关变化时更新）：
    // 供只注册一次的原生 `wheel` 监听器调用，避免闭包捕获陈旧实现。
    const syncScrollLeftRef = useRef(syncScrollLeft);
    syncScrollLeftRef.current = syncScrollLeft;

    // 【已删除：每帧对账自愈循环】
    // 该循环的存在前提是「原生 scroller 是滚动/缩放的唯一事实源」。内核是唯一渲染
    // 路径后真值源反转（内核持有、原生是被动镜像），用原生值反向对账会变成两个方向
    // 的自愈互相打架：内核刚写镜像，循环又把镜像读回来当作"权威"重发一次。内核自己
    // 每帧提交、且镜像由内核回写，故该职责整体消失。

    const { valueToY, yToValue } = usePianoRollProjection({
        paramAxisDirectionsRef,
        paramViewsRef,
        pitchViewRef,
        processorParamsRef,
    });
    const yToViewportT = yToViewportTImpl;

    function clampViewport(param: ParamName, v: ValueViewport): ValueViewport {
        return clampViewportImpl({ processorParamsRef }, param, v);
    }

    function getParamValueBoundsForScrollbar(param: ParamName): { min: number; max: number } {
        return getParamValueBoundsForScrollbarImpl({ processorParamsRef }, param);
    }

    function getCurrentViewportForScrollbar(param: ParamName): ValueViewport {
        return getCurrentViewportForScrollbarImpl(
            { getParamValueBoundsForScrollbar, paramViewsRef, pitchViewRef },
            param,
        );
    }

    /** 值域视口 → 竖向滚动位置；提交前先刷新镜像 span（竖向缩放只改 ref，不触发镜像 effect）。 */
    function syncVerticalScrollbarForViewport(param: ParamName, view: ValueViewport): void {
        return syncVerticalScrollbarForViewportImpl(
            {
                clampViewport,
                getParamValueBoundsForScrollbar,
                hostRef,
                kernelDataRef,
                lastMirroredScrollTopRef,
                scrollerRef,
            },
            param,
            view,
        );
    }

    return {
        applyEdgeScrollLeft,
        applyValueScrollCenter,
        axisCanvasRef,
        axisWrapRef,
        childFormantOffsetParam,
        childPitchHardDisableReason,
        clampViewport,
        composeEnabled,
        contentWidth,
        currentParamDefaultValue,
        currentParamQuantizeUnit,
        currentParamRange,
        devicePixelRatio,
        dynamicProjectSec,
        gatedPillHideOrder,
        getCurrentViewportForScrollbar,
        getParamValueBoundsForScrollbar,
        getProcessorParamLabel,
        getProcessorParamShortLabel,
        getScrollLeftLive,
        getStaticOptionLabel,
        glAxisCanvasRef,
        glCanvasRef,
        glOverlayCanvasRef,
        gridLayerRef,
        groupTrackIds,
        hScrollbarThumbRef,
        hScrollbarTrackRef,
        handleHorizontalZoom,
        handleStaticParamChange,
        horizontalZoomChainRef,
        kernelDataRef,
        lastMirroredScrollLeftRef,
        lastMirroredScrollTopRef,
        orderedProcessorParams,
        paddedContentWidth,
        paramAxisDirectionsRef,
        paramBlockInteractionCurveRef,
        paramViewsRef,
        pitchAlgoOptions,
        pitchEnabled,
        pitchGroupActive,
        pitchGroupLabel,
        pitchGroupTooltip,
        pitchHardDisableReason,
        pitchViewRef,
        processorParams,
        processorParamsRef,
        processorStaticParams,
        processorStaticValues,
        pxPerBeat,
        pxPerSec,
        pxPerSecRef,
        referenceRootTrackOptions,
        rootTrack,
        rootTrackId,
        rulerContentRef,
        scrollLeft,
        scrollLeftRef,
        scrollerRef,
        secondaryParamVisible,
        separationEnabled,
        separationSwitchAnchorParamId,
        setParamViewport,
        setPitchView,
        setTimeDisplaySettingsOpen,
        syncScrollLeft,
        syncScrollLeftRef,
        syncVerticalScrollbarForViewport,
        timeDisplaySettingsOpen,
        timelineOffsetRef,
        timelineSyncApplyingRef,
        toggleSecondaryParam,
        toolbarRowRef,
        toolbarTier,
        updateVisibleReferenceRootTrackIds,
        vScrollbarThumbRef,
        vScrollbarTrackRef,
        valueToY,
        viewSize,
        viewSizeRef,
        visibleReferenceRootTrackIds,
        visibleSecondaryParamIds,
        yToValue,
        yToViewportT,
    };
}

export type PianoRollViewportStateResult = ReturnType<typeof usePianoRollViewportState>;
