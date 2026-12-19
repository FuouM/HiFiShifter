/**
 * Interaction section of the piano-roll model: param-block gesture refs, the
 * canvas interaction hook and scroller wiring.
 */
import { useCallback, useEffect, useRef } from "react";
import { persistUiSettings } from "../../../../../features/session/thunks/runtimeThunks";
import { cycleDragDirection } from "../../../../../features/session/slices/paramEditorPrefsSlice";
import type { ParamBlockSelectionAnchor } from "../../paramBlockSelectionGesture";
import { shouldUseParamBlockDragSnapshotForRender, splitParamBlock } from "../../paramBlocks";
import { type ParamBlockVisualTransaction } from "../../paramBlockVisualTransaction";
import {
    type ParamBlockDragSnapshot,
    type ParamBlockDragCommit,
    type ParamBlockDragActivity,
} from "../../paramBlockDrag";
import { paramWindowScope } from "../../paramWindowKey";
import { projectLiveEdit } from "../../strokeBuffer";
import { usePianoRollInteractions } from "../../usePianoRollInteractions";
import { resolveRootTrackId } from "../../../../../features/session/trackUtils";
import type { ParamBlockPointerDownResult } from "../../gestures/pointerDeps";
import type { EdgeScrollDriver } from "../../kernel/edgeScrollDriver";
import type { PianoRollParamBlockSpec } from "../../kernel/host/pianoRollKernelData";
import { usePianoRollScrollerWiring } from "../usePianoRollScrollerWiring";
import { type ParamBlockResizePreview } from "../useParamBlockRenderSpec";
import { useParamValuePreviewPublisher } from "../useParamValuePreviewPublisher";
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";
import type { PianoRollViewportStateResult } from "./usePianoRollViewportState";
import type { PianoRollCurveStateResult } from "./usePianoRollCurveState";

/** Display-only cached value of one param block (see `paramBlockValueCacheRef`). */
export type ParamBlockCachedValue = {
    readonly value: number;
    readonly startSec: number;
    readonly endSec: number;
};

export function usePianoRollInteractionState(
    core: PianoRollCoreStateResult,
    viewport: PianoRollViewportStateResult,
    curves: PianoRollCurveStateResult,
) {
    const {
        activeDragDirection,
        activeVibratoPreset,
        canvasRef,
        cycleDragDirectionKb,
        dispatch,
        editParam,
        editParamAxisDirection,
        effectiveProjectScale,
        enabledVibratoPresetList,
        formatParamValuePreview,
        getVisualPlayheadSec,
        horizontalZoomKb,
        hostRef,
        invalidate,
        mergedKeybindings,
        paramBlockToolActive,
        paramFineAdjustKb,
        paramMorphKb,
        paramMultiSelectKb,
        paramRangeSelectKb,
        pianoKeysVerticalScrollKb,
        pianoKeysVerticalZoomKb,
        prVerticalZoomKb,
        projectScaleAtSec,
        rangeToolActive,
        s,
        scrollHorizontalKb,
        scrollVerticalKb,
        scrollbarZoomKb,
        setAxisValuePreview,
        setCtxMenu,
        setParamValuePreview,
        setSnapGestureActive,
        setVibratoDragHud,
        straightVibratoPreset,
        stretchKb,
        vibratoAmplitudeAdjustKb,
        vibratoDragAmplitudeDecreaseKb,
        vibratoDragAmplitudeIncreaseKb,
        vibratoDragFrequencyDecreaseKb,
        vibratoDragFrequencyIncreaseKb,
        vibratoFrequencyAdjustKb,
        vibratoPresetNextKb,
        vibratoPresetPrevKb,
    } = core;
    const {
        applyEdgeScrollLeft,
        applyValueScrollCenter,
        axisWrapRef,
        clampViewport,
        currentParamRange,
        dynamicProjectSec,
        getCurrentViewportForScrollbar,
        getParamValueBoundsForScrollbar,
        hScrollbarTrackRef,
        handleHorizontalZoom,
        horizontalZoomChainRef,
        kernelDataRef,
        lastMirroredScrollLeftRef,
        lastMirroredScrollTopRef,
        paramAxisDirectionsRef,
        paramBlockInteractionCurveRef,
        paramViewsRef,
        pitchEnabled,
        pitchViewRef,
        processorParams,
        processorParamsRef,
        pxPerSecRef,
        rootTrackId,
        scrollLeftRef,
        scrollerRef,
        setParamViewport,
        setPitchView,
        syncScrollLeft,
        syncScrollLeftRef,
        syncVerticalScrollbarForViewport,
        timelineOffsetRef,
        timelineSyncApplyingRef,
        vScrollbarTrackRef,
        valueToY,
        viewSizeRef,
        yToValue,
        yToViewportT,
    } = viewport;
    const {
        applyDenseToLiveEdit,
        bumpRefreshToken,
        commitStroke,
        ensureLiveEditBase,
        liveEditActiveRef,
        liveEditOverrideRef,
        onParamCommitSucceeded,
        panRef,
        paramView,
        paramViewRef,
        requestWaveformRepaint,
        resetLiveEditPreview,
        selectionRef,
        selectionUi,
        setCanvasCursor,
        setParamMorphOverlays,
        setParamView,
        setSelectionUi,
        strokeRef,
    } = curves;

    const handleEditActionRef = useRef<(op: string) => void>(() => {});
    const paramBlockSpecForDragSnapshotRef = useRef<
        ((snapshot: ParamBlockDragSnapshot) => PianoRollParamBlockSpec | null) | null
    >(null);
    /**
     * 块间圆滑手柄写入：**只改写右块**相接点之后的 `width` 帧。
     *
     * 过渡不是覆盖原曲线，而是从右块原曲线出发、按 smoothstep 权重拉向
     * 右块目标值；左块及其左侧帧始终不写。
     */
    /** 本次手势是否是拖拽块边缘（纵向拖动不启动）。 */
    const paramBlockResizeRef = useRef<ParamBlockResizePreview | null>(null);
    /**
     * 新建块松手后的交接。预览保持到 React 块记录与本轮权威曲线刷新都落地，
     * 然后跨越一帧再撤下，避免“预览 -> 空一帧 -> 正式块”闪烁。
     */
    type ParamBlockCreateHandoff = {
        readonly blockId: string;
        /** 松手提交的时刻；`resolveParamBlockRelease` 用它算超时。 */
        readonly startedAt: number;
        readonly curveRevisionAtStart: number;
        authorityRequestSeqAtCommit: number;
        requiresCurveAuthority: boolean;
        /** 提交成功回包里的新后端曲线代次（预览释放的唯一证据）。 */
        curveRevisionCommitted?: number;
        committedSegments?: readonly { startFrame: number; values: readonly number[] }[];
        committed: boolean;
    };
    const paramBlockCreateCommitRef = useRef<ParamBlockCreateHandoff | null>(null);
    const paramBlockCreateReleaseRafRef = useRef<number | null>(null);
    /**
     * 边缘伸缩刚提交后的短前向快照。
     *
     * `applyParamBlockEdit` 通过 React state 提交，宿主却可能在同一次 pointerup
     * 后先绘一帧旧派生几何；用户会看到“松手闪回旧位置，再跳到新位置”。
     * 这里冻结刚提交的两个块区间，直到下一次派生真正包含它们。
     */
    const paramBlockVisualTransactionRef = useRef<ParamBlockVisualTransaction | null>(null);
    /**
     * 纵向块拖动提交后的交接。
     *
     * 松手提交期间，曲线的 live 值已经到位，但 `paramView` 快照可能晚一帧。
     * 若此刻清拖动快照，宿主会按旧主簇画一次，块就闪回原位。这里保留快照与
     * 松手时的显示中心，直到提交后的权威曲线窗口同步。
     */
    const paramBlockDragCommitRef = useRef<ParamBlockDragCommit | null>(null);
    const paramBlockDragCommitReleaseRafRef = useRef<number | null>(null);
    /** 块手势是否进行中；只用于保护曲线悬停读数的所有权。 */
    const isParamBlockGestureActive = useCallback(
        () =>
            paramBlockDragActivityRef.current.pointerGestureToken !== null ||
            paramBlockDragActivityRef.current.pendingCommits > 0 ||
            paramBlockResizeRef.current !== null,
        [],
    );
    /** Pointer activity and queued writes independently hold the refresh guard. */
    const paramBlockDragActivityRef = useRef<ParamBlockDragActivity>({
        pointerGestureToken: null,
        pendingCommits: 0,
    });
    const paramBlockGestureSerialRef = useRef(0);
    const paramBlockActiveGestureTokenRef = useRef<number | null>(null);
    /**
     * 刚刚按下的块（供双击的第二次 pointerdown 复用稳定 id）。
     *
     * 【为什么只需要 blockId + at】旧实现还存了一个自增 token 字符串，但没有任何
     * 读者 —— 双击判定只比较 id 与时间窗。
     */
    const paramBlockClickCandidateRef = useRef<{
        readonly blockId: string;
        readonly at: number;
    } | null>(null);
    /** Shift 范围选择的锚点；不进入 Redux / undo / 持久化。 */
    const paramBlockAnchorRef = useRef<ParamBlockSelectionAnchor | null>(null);
    const hoveredParamBlockIdRef = useRef<string | null>(null);
    const hoveredTransitionLeftIdRef = useRef<string | null>(null);
    // Stable callback that delegates to the latest handleEditOp via ref
    const stableEditAction = useCallback((op: string) => {
        handleEditActionRef.current(op);
    }, []);
    /** 块编辑动作在指针回调之后才定义；用 ref 打断声明顺序依赖。 */
    const applyParamBlockEditRef = useRef<
        ((result: ReturnType<typeof splitParamBlock>) => void) | null
    >(null);
    /**
     * 每个 run 最后一次有效的显示值。
     *
     * 参数窗口刷新是异步的：新窗口还没到时，canonical 块不能因为采样失败就掉回
     * 值域中点（pitch 下那正好是 F#4，所有块会叠成一条线）。缓存只用于显示，
     * 不写回后端；作用域切换时清空，结构变化时按现存 run 裁剪。
     */
    const paramBlockValueCacheRef = useRef<Map<string, ParamBlockCachedValue>>(new Map());
    const paramBlockValueCacheKeyRef = useRef<string | null>(null);
    /** 让宿主下一次绘制读到刚更新的拖动快照，而不是等某个 React 状态变化。 */
    const latestParamBlockSpecRef = useRef<PianoRollParamBlockSpec | null>(null);
    const invalidateParamBlockSpec = useCallback(() => {
        const transaction = paramBlockVisualTransactionRef.current;
        if (transaction !== null) {
            kernelDataRef.current.paramBlocks = transaction.spec;
            invalidate();
            return;
        }
        const snapshot = paramBlockDragSnapshotRef.current;
        const pv = paramViewRef.current;
        if (
            snapshot !== null &&
            shouldUseParamBlockDragSnapshotForRender({
                snapshotKey: snapshot.key,
                paramViewKey: pv?.key ?? null,
                gestureActive: paramBlockActiveGestureTokenRef.current !== null,
                commitHeld: paramBlockDragCommitRef.current !== null,
            })
        ) {
            kernelDataRef.current.paramBlocks =
                paramBlockSpecForDragSnapshotRef.current?.(snapshot) ?? null;
            const live = liveEditOverrideRef.current;
            const interactionCurve = paramBlockInteractionCurveRef.current;
            kernelDataRef.current.paramBlockSamples = {
                /*
                 * 代表值必须来自**手势起点**的曲线窗口。提交期间后端可能先把
                 * `paramView` 换成新快照；若这里改读新窗口，冻结块的区间与
                 * 数组下标会短暂错配，块本体就会在两帧位置之间跳。
                 */
                values:
                    interactionCurve?.edit ??
                    (live !== null && live.scope === paramWindowScope(snapshot.key)
                        ? projectLiveEdit(live, {
                              key: snapshot.key,
                              edit: snapshot.baseValues,
                              startFrame: snapshot.startFrame,
                              stride: snapshot.stride,
                          })
                        : snapshot.baseValues),
                startFrame: interactionCurve?.startFrame ?? snapshot.startFrame,
                stride: interactionCurve?.stride ?? snapshot.stride,
                framePeriodMs: interactionCurve?.framePeriodMs ?? snapshot.framePeriodMs,
                isPitch: editParam === "pitch",
                param: editParam,
            };
        } else {
            kernelDataRef.current.paramBlocks = latestParamBlockSpecRef.current;
        }
        invalidate();
    }, [
        editParam,
        invalidate,
        kernelDataRef,
        liveEditOverrideRef,
        paramBlockInteractionCurveRef,
        paramViewRef,
    ]);
    const paramBlockPointerRef = useRef<
        (args: {
            sec: number;
            localY: number;
            clientY: number;
            clientX: number;
            contextMenu: boolean;
            add: boolean;
            toggle: boolean;
            multiSelect: boolean;
            rangeSelect: boolean;
            pointerFrame?: (clientX: number) => number;
            clampSelectionFrame?: (frame: number) => number;
            edgeScroll?: EdgeScrollDriver;
            pointerType: string;
            nativeEvent: globalThis.PointerEvent;
            pointerId: number;
            captureTarget: HTMLCanvasElement;
            setActivePointerGestureEnd: (endGesture: () => void) => void;
            clearActivePointerGestureEnd: (endGesture?: () => void) => void;
            pointerValue: (clientY: number) => number;
            secAtClientX: (clientX: number) => number;
            altKey?: boolean;
            shiftKey?: boolean;
            ctrlKey?: boolean;
            metaKey?: boolean;
        }) => ParamBlockPointerDownResult
    >(() => ({ handled: false }));
    const splitParamBlockAtPlayheadRef = useRef<((snapToggleHeld?: boolean) => void) | null>(null);
    const splitParamBlockAtSecRef = useRef<
        | ((args: {
              readonly rawSec: number;
              readonly targetBlockId?: string;
              readonly snapToggleHeld?: boolean;
              readonly movePlayhead?: boolean;
              readonly selectResult?: boolean;
              readonly snapMode?: "none" | "grid";
          }) => boolean)
        | null
    >(null);
    const suppressBlockDoubleClickUntilRef = useRef(0);
    const deleteSelectedParamBlocksRef = useRef<(() => void) | null>(null);
    const groupSelectedParamBlocksRef = useRef<(() => void) | null>(null);
    const ungroupSelectedParamBlocksRef = useRef<(() => void) | null>(null);
    const restoreParamBlocksRef = useRef<(() => void) | null>(null);
    const restoreGameParamBlocksRef = useRef<(() => void) | null>(null);
    const normalizeSelectedParamBlockPitchRef = useRef<(() => void) | null>(null);
    const createParamBlocksFromSelectionRef = useRef<(() => void) | null>(null);
    /**
     * 正在拖动的块几何快照。
     *
     * 手势开始时冻结成员区间与起点曲线；拖动过程中宿主只读这份快照，不再
     * 每帧从“当前派生块集合”重算。否则合并记录、自动重叠归并与提交后的
     * paramView 刷新会在同一帧给出两套几何，正是块在两个位置快速闪烁的来源。
     */
    const paramBlockDragSnapshotRef = useRef<ParamBlockDragSnapshot | null>(null);

    /** 块命中容差（CSS px）：触摸 / 笔比鼠标更容易漂，分别给不同容差。 */
    const paramBlockHitSlopPx = 4;

    /**
     * 参数值浮窗的唯一入口（合帧后 setState）。
     *
     * 【为什么提成具名常量】它同时喂给 usePianoRollInteractions（参数线 / 颤动 / 四点
     * 编辑）与块手势（拖块 / 新建）。内联在 interactions 的入参对象里，块手势就只能
     * 另写一份 setState —— 那会绕过合帧，并且出现两个写入者。
     */
    const publishParamValuePreview = useParamValuePreviewPublisher({
        canvasRef,
        setPreview: setParamValuePreview,
    });
    /** MIDI 音高吸附：按当前范围找覆盖该时刻的最近音符。 */
    const midiSnapPitchAtSec = useCallback(
        (sec: number, value: number, toleranceSemitone: number): number | null => {
            const scope = s.timelineSnap.midiPitchSnapScope;
            let best: { distance: number; note: number } | null = null;
            for (const clip of s.clips) {
                if (clip.muted) continue;
                const root = resolveRootTrackId(s.tracks, clip.trackId);
                if (scope === "clip" && clip.id !== s.selectedClipId) continue;
                if (scope === "root" && root !== rootTrackId) continue;
                if (scope === "reference" && root === rootTrackId) continue;
                const notes = clip.midiTakeNoteData;
                if (!notes || notes.length === 0) continue;
                const rate =
                    Number.isFinite(clip.playbackRate) && clip.playbackRate > 1e-6
                        ? clip.playbackRate
                        : 1;
                const local = sec - clip.startSec;
                if (!Number.isFinite(local) || local < -1e-9 || local > clip.lengthSec + 1e-9)
                    continue;
                const end =
                    Number.isFinite(clip.sourceEndSec) && clip.sourceEndSec > 0
                        ? clip.sourceEndSec
                        : clip.lengthSec * rate;
                const source = clip.reversed
                    ? end - local * rate
                    : Math.max(0, clip.sourceStartSec) + local * rate;
                for (const note of notes) {
                    if (source < note.startSec - 1e-6 || source > note.endSec + 1e-6) continue;
                    const distance = Math.abs(note.note - value);
                    if (distance > toleranceSemitone + 1e-9) continue;
                    if (
                        best == null ||
                        distance < best.distance ||
                        (distance === best.distance && note.note > best.note)
                    ) {
                        best = { distance, note: note.note };
                    }
                }
            }
            return best?.note ?? null;
        },
        [rootTrackId, s.clips, s.selectedClipId, s.timelineSnap.midiPitchSnapScope, s.tracks],
    );
    const interactions = usePianoRollInteractions({
        dispatch,
        rootTrackId,
        editParam,
        pitchEnabled,
        toolMode: s.toolMode,
        paramBlockToolActive,
        isParamBlockGestureActive,
        rangeToolActive,
        framePeriodMs: paramView?.framePeriodMs ?? 5,
        dynamicProjectSec,
        scrollLeftRef,
        pxPerSecRef,
        // 交互侧坐标换算的视口真值：与渲染侧（`resolvePanelRenderViewport`）同源，
        // 避免框选 / 命中测试读到量化提交滞后的 `scrollLeftRef`。见该字段的说明。
        getViewportTruth: useCallback(() => hostRef.current?.getViewport() ?? null, [hostRef]),
        horizontalZoomChainRef,
        onHorizontalZoom: handleHorizontalZoom,
        syncTimelineEnabled: s.paramEditorSyncTimeline,
        timelineOffsetRef,
        setPitchView,
        setParamViewport,
        pitchViewRef,
        paramViewsRef,
        paramAxisDirectionsRef,
        scrollerRef,
        canvasRef,
        viewSizeRef,
        selectionRef,
        selectionUi,
        setSelectionUi,
        setCanvasCursor,
        strokeRef,
        panRef,
        paramView,
        paramViewRef,
        bumpRefreshToken,
        syncScrollLeft,
        applyEdgeScrollLeft,
        applyValueScrollCenter,
        invalidate,
        yToViewportT,
        yToValue,
        valueToY,
        clampViewport,
        getCurrentViewportForScrollbar,
        getParamValueBoundsForScrollbar,
        ensureLiveEditBase,
        applyDenseToLiveEdit,
        resetLiveEditPreview,
        onParamCommitSucceeded,
        onParamBlockPointerDown: (args) => paramBlockPointerRef.current(args),
        requestWaveformRepaint,
        commitStroke,
        setParamView,
        liveEditOverrideRef,
        liveEditActiveRef,
        prVerticalZoomKb,
        horizontalZoomKb,
        scrollHorizontalKb,
        scrollVerticalKb,
        scrollbarZoomKb,
        paramMorphKb,
        paramMultiSelectKb,
        paramRangeSelectKb,
        paramStretchKb: stretchKb,
        vibratoAmplitudeAdjustKb,
        vibratoFrequencyAdjustKb,
        vibratoDragAmplitudeIncreaseKb,
        vibratoDragAmplitudeDecreaseKb,
        vibratoDragFrequencyIncreaseKb,
        vibratoDragFrequencyDecreaseKb,
        vibratoPresetPrevKb,
        vibratoPresetNextKb,
        vibratoPreset: activeVibratoPreset,
        straightVibratoPreset,
        vibratoPresetCycleList: enabledVibratoPresetList,
        onVibratoDragStateChange: setVibratoDragHud,
        onVibratoDragEnd: useCallback(() => {
            setVibratoDragHud(null);
        }, [setVibratoDragHud]),
        cycleDragDirectionKb,
        paramFineAdjustKb,
        onContextMenu: useCallback(
            (x: number, y: number) => {
                setCtxMenu({ x, y });
            },
            [setCtxMenu],
        ),
        getPlayheadSec: getVisualPlayheadSec,
        playheadZoomEnabled: s.playheadZoomEnabled,
        paramEditorSeekPlayheadEnabled: s.paramEditorSeekPlayheadEnabled,
        pitchSnapEnabled: s.pitchSnapEnabled,
        pitchSnapUnit: s.pitchSnapUnit === "midi_note" ? "semitone" : s.pitchSnapUnit,
        projectScale: effectiveProjectScale,
        /** Tempo Map 感知：按帧时刻解析生效音阶。 */
        scaleAtSec: projectScaleAtSec,
        pitchSnapToleranceCents: s.pitchSnapToleranceCents,
        midiSnapPitchAtSec,
        keybindingMap: mergedKeybindings,
        onEditAction: stableEditAction,
        dragDirection: activeDragDirection,
        onCycleDragDirection: useCallback(
            (tool: "select" | "draw" | "vibrato") => {
                dispatch(cycleDragDirection(tool));
                void dispatch(persistUiSettings());
            },
            [dispatch],
        ),
        edgeSmoothnessPercent: s.edgeSmoothnessPercent,
        onMorphOverlayChange: setParamMorphOverlays,
        currentParamRange,
        onPitchSnapGestureActiveChange: useCallback(
            (active: boolean) => {
                setSnapGestureActive(active);
            },
            [setSnapGestureActive],
        ),
        paramValuePopupEnabled: s.showParamValuePopup,
        onParamValuePreviewChange: publishParamValuePreview,
    });
    const beginParamBlockMorphRef = useRef(interactions.beginParamBlockMorph);
    beginParamBlockMorphRef.current = interactions.beginParamBlockMorph;

    // 参数数据更新后重算当前悬停浮窗：键盘平移参数线（"=" / "-" / "]" / "["
    // 及其 Shift/Ctrl 变体）、撤销/重做、远端写入都只更新 paramView 数据，
    // 不会触发 pointermove —— 悬停值是 pointermove 时的快照，若不在此重算，
    // 浮窗会一直显示旧值直到用户再次移动鼠标。声明顺序在 paramViewRef 同步
    // effect（上方）之后，重算读到的是本次渲染的最新数据。
    // refreshParamValuePreview 先解构出稳定引用：直接依赖 interactions 对象
    // 会让 effect 每次渲染都触发（setState 新对象 → 无限重渲染）。
    const { refreshParamValuePreview } = interactions;
    useEffect(() => {
        refreshParamValuePreview();
    }, [paramView, refreshParamValuePreview]);

    // 滚动容器与轴列的输入接线（原生 scroll 采纳、滚动条滚轮/翻页、标尺滚轮、
    // 轴列两个交互 hook、工具模式的光标与右键菜单复位）整块在
    // `usePianoRollScrollerWiring` 里（见该文件头）。调用点留在原位：轴列两个 hook
    // 的状态槽与 effect 顺序取决于这个位置。
    const {
        onScrollerScroll,
        attachVerticalScrollbarTrack,
        attachHorizontalScrollbarTrack,
        handleRulerWheel,
    } = usePianoRollScrollerWiring({
        s,
        dispatch,
        editParam,
        scrollerRef,
        axisWrapRef,
        hScrollbarTrackRef,
        vScrollbarTrackRef,
        viewSizeRef,
        hostRef,
        lastMirroredScrollLeftRef,
        lastMirroredScrollTopRef,
        timelineSyncApplyingRef,
        syncScrollLeftRef,
        pitchViewRef,
        paramViewsRef,
        paramAxisDirectionsRef,
        editParamAxisDirection,
        processorParamsRef,
        processorParams,
        invalidate,
        clampViewport,
        getCurrentViewportForScrollbar,
        yToValue,
        setPitchView,
        setParamViewport,
        syncVerticalScrollbarForViewport,
        syncScrollLeft,
        formatParamValuePreview,
        interactions,
        horizontalZoomKb,
        scrollHorizontalKb,
        pianoKeysVerticalScrollKb,
        pianoKeysVerticalZoomKb,
        setCanvasCursor,
        setCtxMenu,
        setAxisValuePreview,
    });

    return {
        applyParamBlockEditRef,
        attachHorizontalScrollbarTrack,
        attachVerticalScrollbarTrack,
        beginParamBlockMorphRef,
        createParamBlocksFromSelectionRef,
        deleteSelectedParamBlocksRef,
        groupSelectedParamBlocksRef,
        handleEditActionRef,
        handleRulerWheel,
        hoveredParamBlockIdRef,
        hoveredTransitionLeftIdRef,
        interactions,
        invalidateParamBlockSpec,
        latestParamBlockSpecRef,
        normalizeSelectedParamBlockPitchRef,
        onScrollerScroll,
        paramBlockActiveGestureTokenRef,
        paramBlockAnchorRef,
        paramBlockClickCandidateRef,
        paramBlockCreateCommitRef,
        paramBlockCreateReleaseRafRef,
        paramBlockDragActivityRef,
        paramBlockDragCommitRef,
        paramBlockDragCommitReleaseRafRef,
        paramBlockDragSnapshotRef,
        paramBlockGestureSerialRef,
        paramBlockHitSlopPx,
        paramBlockPointerRef,
        paramBlockResizeRef,
        paramBlockSpecForDragSnapshotRef,
        paramBlockValueCacheKeyRef,
        paramBlockValueCacheRef,
        paramBlockVisualTransactionRef,
        publishParamValuePreview,
        restoreGameParamBlocksRef,
        restoreParamBlocksRef,
        splitParamBlockAtPlayheadRef,
        splitParamBlockAtSecRef,
        suppressBlockDoubleClickUntilRef,
        ungroupSelectedParamBlocksRef,
    };
}

export type PianoRollInteractionStateResult = ReturnType<typeof usePianoRollInteractionState>;
