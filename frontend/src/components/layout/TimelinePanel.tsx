/**
 * TimelinePanel: Timeline panel UI component (slimmed down); logic lives in 4 hooks. The track area is always hosted by the WebGL2 kernel — no fallback path.
 * Design notes: docs/frontend/components/layout/TimelinePanel.md
 */
import React, { useMemo, Profiler } from "react";
import { Flex } from "@radix-ui/themes";
import { useI18n } from "../../i18n/I18nProvider";
import { useAppTheme } from "../../theme/AppThemeProvider";
import { useAppSelector } from "../../app/hooks";
import { DockGutter } from "../dock/DockGutter";
import { DEFAULT_GUTTER_SIZES, GUTTER_LIMITS } from "../../features/dock/dockSchema";
import { setGutterSize } from "../../features/dock/dockSlice";
import { resolveSplitTargetsAtSec } from "./timeline/splitTargets";
import { FadeContextMenuHost } from "./timeline/FadeContextMenuHost";
import { createPortal } from "react-dom";
import {
    setClipStateRemote,
    setClipActiveTakeRemote,
    closeTrackGapsRemote,
} from "../../features/session/thunks/timelineThunks";
import {
    closeClipFormantToolWindow,
    setClipFormantToolWindowPosition,
} from "../../features/session/slices/paramEditorPrefsSlice";
import {
    hydrateMidiTakeNotes,
    setMidiEditorBinding,
} from "../../features/session/slices/documentSlice";
import { setClipSelection as setClipSelectionAction } from "../../features/session/slices/selectionSlice";
import type { ClipSelectionSnapshot } from "../../features/selection/clipSelectionModel";
import { AppTooltipBubble } from "../AppTooltip";
import { QuickClipExportDialog } from "./QuickClipExportDialog";
import { SilenceDetectionDialog } from "./timeline/SilenceDetectionDialog";
import { store } from "../../app/store";
import { TrackAreaContextMenu, TimeRuler, TrackList } from "./timeline";
import { beginMiddlePan } from "./shared/middlePan";
import { timeRulerHeightPx } from "./timeline/rulerHeight";
import { clearSnapHighlights } from "../../utils/snapHighlight";
import { TimelineKernelView } from "./timeline/kernel/TimelineKernelView";
import { isKernelAvailable } from "./timeline/kernel/kernelAvailability";
import { KernelUnavailableNotice } from "./timeline/kernel/KernelUnavailableNotice";
import type { TimelineKernelHost } from "./timeline/kernel/host/timelineKernelHost";
import { TimelineDisplaySettingsDialog } from "./TimelineDisplaySettingsDialog";
import { resolveTimelineScrollRange } from "./timeline/runtime/timelineScrollRange";
import { useClipContextMenuEvent } from "./timeline/hooks/useClipContextMenuEvent";
import { useTimelineState } from "./timeline/hooks/useTimelineState";
import { useTimelineKernelSeekDrag } from "./timeline/hooks/useTimelineKernelSeekDrag";
import { useTimelineKernelTrim } from "./timeline/hooks/useTimelineKernelTrim";
import { useTimelineKernelFade } from "./timeline/hooks/useTimelineKernelFade";
import { useTimelineKernelSelection } from "./timeline/hooks/useTimelineKernelSelection";
import { useTimelineKernelGainCrossfade } from "./timeline/hooks/useTimelineKernelGainCrossfade";
import { useGainAudition } from "./timeline/hooks/useGainAudition";
import { useTimelineTrackActions } from "./timeline/hooks/useTimelineTrackActions";
import { useTimelineRuler } from "./timeline/hooks/useTimelineRuler";
import { useTimelineMidiActions } from "./timeline/hooks/useTimelineMidiActions";
import { useTimelineFileDrop } from "./timeline/hooks/useTimelineFileDrop";
import { useTimelineViewportController } from "./timeline/hooks/useTimelineViewportController";
import { TimelineTransportBridge } from "./timeline/TimelineTransportBridge";
import { useTimelineDragDrop } from "./timeline/hooks/useTimelineDragDrop";
import { useTimelineClipActions } from "./timeline/hooks/useTimelineClipActions";
import { useTimelineEventHandlers } from "./timeline/hooks/useTimelineEventHandlers";
import { useDebouncedPersist } from "../../hooks/useDebouncedPersist";
import { ClipRateEditorDialog } from "./timeline/ClipRateEditorDialog";
import { type ClipFormantMorph } from "../../features/session/sessionTypes";
import { ClipFormantToolWindow } from "./timeline/clip/ClipFormantToolWindow";
import { timelineViewportBus } from "../../utils/timelineViewportBus";
import { blurFocusedInputOnBackgroundPointerDown } from "./timelinePanel/blurFocusedInput";
import {
    buildKernelDropPreviewProp,
    buildKernelGhostProp,
    buildNewTrackDropProp,
} from "./timelinePanel/kernelOverlayProps";
import { SameSourceReplaceConfirmDialog } from "./timelinePanel/SameSourceReplaceConfirmDialog";
import { TimelineClipContextMenu } from "./timelinePanel/TimelineClipContextMenu";
import { TimelineImportMenus } from "./timelinePanel/TimelineImportMenus";
import { TimelineMidiDialogs } from "./timelinePanel/TimelineMidiDialogs";
import { useFadeShapeCycle } from "./timelinePanel/useFadeShapeCycle";
import { useKernelAvailability } from "./timelinePanel/useKernelAvailability";
import { useKernelClipPitchIntercept } from "./timelinePanel/useKernelClipPitchIntercept";
import {
    useKernelInteractions,
    type KernelClipPointerDownArgs,
} from "./timelinePanel/useKernelInteractions";
import {
    selectDisabledGroupIds,
    selectMidiEditorBinding,
    selectSilencePreviewSegments,
} from "../../features/session/selectors/document";
import { selectIgnoreGrouping } from "../../features/session/selectors/editorPrefs";
import { selectIsPlaying } from "../../features/session/selectors/transport";
import { selectClipSelectionSnapshot } from "../../features/session/selectors/selection";
import { useMidiTakeNoteHydration } from "./pianoRoll/panel/useMidiTakeNoteHydration";

export const TimelinePanel: React.FC = () => {
    const { t, tf, tVars } = useI18n();
    // The track header width is layout state: a user-resized width persists with the layout.
    const trackHeaderWidthPx = useAppSelector(
        (state) => state.dock.layout.gutters.timelineTrackHeaderPx,
    );
    const trackHeaderRef = React.useRef<HTMLDivElement | null>(null);
    const ignoreGrouping = useAppSelector(selectIgnoreGrouping);
    const disabledGroupIds = useAppSelector(selectDisabledGroupIds);
    /**
     * 静音检测预览区段（内核模式用）。
     *
     * 由静音检测对话框实时写入；内核把它画成半透明红色覆盖层。`TimelineSessionSlice`
     * 不含该字段，因此在这里单独选择（与旧实现 `ClipItem` 的取值方式一致）。
     */
    const silencePreviewSegments = useAppSelector(selectSilencePreviewSegments);
    // 时间轴 scroller 水平滚动条的占用高度（offsetHeight - clientHeight）。
    // 轨道头底部按此留出同高占位（bottomGutterHeightPx），保证轨道头与
    // 时间轴区域的竖直滚动范围严格一致。
    const [horizontalScrollbarGutterPx, setHorizontalScrollbarGutterPx] = React.useState(0);
    // 【已删除：timelineViewportHeightPx】它只为旧实现的 `TimelineSurface` 的
    // `playheadHeightPx` 供数（把播放光标延伸到时间轴可视区底部）。内核路径的
    // 播放头是内核容器（视口元素）的直接子节点、恒 `top-0 bottom-0`，高度天然
    // 等于可视区高度，无需测量——留着这个 state 只会是永不读取的死状态。
    const [quickExportDialog, setQuickExportDialog] = React.useState<{
        open: boolean;
        clipIds: string[];
    }>({ open: false, clipIds: [] });
    const [silenceDialogIds, setSilenceDialogIds] = React.useState<string[] | null>(null);

    const [replaceMidiDialog, setReplaceMidiDialog] = React.useState<{
        open: boolean;
        clipId: string | null;
        midiPath: string | null;
    }>({ open: false, clipId: null, midiPath: null });
    const [splitMidiDialog, setSplitMidiDialog] = React.useState<{
        open: boolean;
        clipId: string | null;
        midiPath: string | null;
    }>({ open: false, clipId: null, midiPath: null });
    const [timeDisplaySettingsOpen, setTimeDisplaySettingsOpen] = React.useState(false);

    // 文件浏览器拖入 HiFiShifter 工程（hshp/hsp）时的「打开工程 / 导入工程」菜单。
    const [projectActionMenu, setProjectActionMenu] = React.useState<{
        x: number;
        y: number;
        path: string;
    } | null>(null);

    // ── 1. State / refs / viewport / scroll / 坐标转换 ──────
    /**
     * 内核宿主句柄（仅内核模式下非空）。
     *
     * 用途：把「轨道头滚动」这类外部意图转发给内核（`setScrollTop`），以及让
     * 标尺点击 seek / 拖入落点 / 参数编辑器同步等需要「当前视口」的逻辑在两种
     * 模式下共用一份取值。
     *
     * 特殊说明：必须在 `useTimelineState()` **之前**声明——该 hook 需要它来
     * 落地「参数编辑器视图同步」（内核模式没有原生 scroller 可写）。
     */
    const kernelHostRef = React.useRef<TimelineKernelHost | null>(null);

    const { kernelUnavailableReason, handleKernelUnavailable } = useKernelAvailability();

    /**
     * 「clip 左键按下拦截」句柄（内核在启动自己的手势之前调用）。
     *
     * 【为什么用 ref 中转】拦截需要复用旧实现的 `useClipPitchDrag`（它在面板里
     * 于渲染流程的**后段**才实例化），而内核交互对象在**前段**构建。用 ref 中转
     * 既避免把 hook 调用提前（改动面大），也不产生 TDZ。
     *
     * @returns true = 面板已接管，内核不得再启动自己的手势。
     */
    const kernelClipInterceptRef = React.useRef<
        ((args: KernelClipPointerDownArgs) => boolean) | null
    >(null);
    const state = useTimelineState({ kernelHostRef });
    // 视觉插值播放头的共享读取点：bridge 的 onFrame 每帧写入（与绘制同源），
    // 缩放锚点与内核宿主（经 `playheadSec` getter）读取同一值——播放中缩放不得
    // 以 33Hz 轮询的 store 滞后值锚定，否则播放头会跳变 δ·Δpx（δ = 轮询间隔内的
    // 插值领先量）。
    const visualPlayheadSecRef = React.useRef(0);
    const getVisualPlayheadSec = React.useCallback(() => visualPlayheadSecRef.current, []);
    /**
     * 请求时间轴内核重绘播放头。
     *
     * 【为什么走 hostRef 而不是 React state】播放头每帧都可能移动，走 React 会
     * 把 60fps 的更新灌进渲染；这里只做一次命令式标脏。
     *
     * 特殊说明：**不是** `invalidateScene()`——那个会置 `sceneDirty` 并在下一帧
     * 重建全部 GPU 几何，播放中每帧重建等于自毁性能（见宿主接口说明）。
     */
    const handleRequestPlayheadRepaint = React.useCallback(() => {
        kernelHostRef.current?.invalidatePlayhead();
    }, []);
    // 面板卸载时清空吸附竖线高亮（拖拽手势异常中断的兜底）。
    React.useEffect(() => {
        return () => {
            clearSnapHighlights();
        };
    }, []);

    // 播放开始（键盘快捷键 / 播放按钮 / 远端传输皆可触发）＝拖拽视觉语境终止：
    // 按住鼠标拖拽期间开始播放时，吸附竖线高亮必须立即消失，而不是冻结在原地
    // 直到松手才被手势结束逻辑清理。
    const timelineRuntimeIsPlaying = useAppSelector(selectIsPlaying);
    React.useEffect(() => {
        if (timelineRuntimeIsPlaying) {
            clearSnapHighlights();
        }
    }, [timelineRuntimeIsPlaying]);
    const {
        dispatch,
        s,
        sessionRef,
        scrollRef,
        trackListScrollRef,
        rulerContentRef,
        rulerPlayheadLineRef,
        rulerPlayheadHeadRef,
        dropPreviewRef,
        lastClickedClipIdRef,
        pxPerSecRef,
        viewportWidthRef,
        rowHeightRef,
        pxPerSec,
        setPxPerSec,
        viewportWidth,
        setViewportWidth,
        rowHeight,
        setRowHeight,
        trackVolumeUi,

        setTrackVolumeUi,
        sameSourceConfirmOpen,
        setSameSourceConfirmOpen,
        sameSourceConfirmResolverRef,
        pxPerBeat,
        contentWidth,
        contentHeight,
        dynamicProjectSec,
        timelineTicks,
        scrollLeft,
        rulerScrollLeft,
        verticalZoomKb,
        paramFineAdjustKb,
        pitchDragKb,
        copyDragKb,
        dropPreview,
        setDropPreview,
        pendingDropDurationPathRef,
        syncScrollLeft,
        setScrollLeftState,
        beatFromClientX,
        rowTopForTrackId,
        ensureDropPreviewDuration,
        getDropPreviewWidthPx,
        snapTimeline,
        setPlayheadFromClientX,
        keyboardZoomPendingRef,
    } = state;

    /*
     * lite 载荷不带 clip 级 MIDI notes（只有 midi_take_note_count / hash）。
     * 冷启动时对缺少音符的 MIDI clip 按需取一次；同一 clip + hash 只请求一次。
     */
    /*
     * 音符补水：与参数编辑器共用同一个 hook（见 `useMidiTakeNoteHydration`）。
     * 两处各写一份会让"同一条 clip 被两个面板各请求一次"，而且补水的键
     * （clip + hash）会在两处各维护一份。
     */
    useMidiTakeNoteHydration({
        clips: s.clips,
        // 展开全部 Take 时，非活跃 MIDI Take 的 lane 才有内容要画 —— 也只有那时
        // 才值得为它补一次音符。
        includeInactiveTakes: s.showAllTakes,
        hydrate: React.useCallback(
            (payload: Parameters<typeof hydrateMidiTakeNotes>[0]) =>
                dispatch(hydrateMidiTakeNotes(payload)),
            [dispatch],
        ),
    });

    /**
     * 模式无关的视口访问器。
     *
     * 内核模式下旧滚动容器不挂载（`scrollRef.current === null`），凡是「读/写视口」
     * 的逻辑（拖入落点、自动滚屏、键盘缩放、聚焦光标、参数编辑器同步）都必须经它，
     * 而不是各自判断模式。
     *
     * 特殊说明：引用必须**稳定**——下游 hook 把它作为 effect 依赖，随渲染重建会
     * 导致事件监听反复重注册。因此惰性创建一次并缓存。
     */
    const {
        viewportAccess,
        resolveTrackIdAtClientY,
        resolveDropTrackIdAtClientY,
        resolveDropTrackIndexAtClientY,
        resolveDropRowFractionAtClientY,
        handleKernelScrollLeftCommit,
        handleKernelZoomRequest,
        handleRulerWheel,
    } = useTimelineViewportController({
        state,
        s,
        dispatch,
        kernelHostRef,
        setHorizontalScrollbarGutterPx,
        visualPlayheadSecRef,
    });

    const {
        timeContext,
        timeValueFormatCtx,
        projectScale,
        handleTempoMapChange,
        handleTempoMapCommit,
        handleRulerOpenSettings,
        handleRulerCopyPlayheadTime,
        handleRulerMouseDown,
    } = useTimelineRuler({
        state,
        s,
        dispatch,
        kernelHostRef,
        setTimeDisplaySettingsOpen,
    });
    const lastClickedClientXRef = React.useRef<number | null>(null);

    // ── 时间轴缩放与行高的持久化 ─────────────────────────────
    //
    // 旧实现由 `TimelineScrollArea`（原生滚动容器）负责写这两个键；"内核唯一路径"
    // 改造删掉该组件时**没有把写入点接回来**，于是读取侧（`useTimelineState` 初始化
    // 读 `hifishifter.pxPerSec` / `hifishifter.rowHeight`）一直在，但再没有人写
    // ——表现为每次重启都回到默认缩放与行高。这里接回同一对键名与取值语义。
    //
    // 用防抖 hook 而不是直接 `localStorage.setItem`：滚轮缩放是高频事件，同步落盘
    // 会与同帧的渲染 / 重绘挤在一起（见 `useDebouncedPersist` 文件头）。
    useDebouncedPersist("hifishifter.pxPerSec", pxPerSec);
    useDebouncedPersist("hifishifter.rowHeight", rowHeight);

    // ── 2. Clip 多选 + 操作回调 ─────────────────────────────
    const clipActions = useTimelineClipActions({
        sessionRef,
        scrollRef,
        // 模式无关视口：范围选择的「点击位置 → 工程秒」换算需要它（内核模式下
        // 原生 scroller 不存在，缺了它会退化成用 clip 起点近似）。
        viewport: viewportAccess,
        lastClickedClipIdRef,
        lastClickedClientXRef,
        pxPerSec,
        pxPerBeat,
        ignoreGrouping,
        disabledGroupIds,
        dispatch,
        sameSourceConfirmResolverRef,
        setSameSourceConfirmOpen,
        setPlayheadFromClientX,
    });
    /*
     * Clip 选择只有一个真值（`session.clipSelection`）。两个旧字段是它的投影，
     * 仍然从 `clipActions` 拿 —— 但框选写入走下面这个**一次写完整快照**的入口。
     */
    const clipSelection = useAppSelector(selectClipSelectionSnapshot);
    const setClipSelection = React.useCallback(
        (snapshot: ClipSelectionSnapshot) => dispatch(setClipSelectionAction(snapshot)),
        [dispatch],
    );
    const {
        multiSelectedClipIds,
        multiSelectedSet,
        setMultiSelectedClipIds,
        contextMenu,
        setContextMenu,
        trackAreaMenu,
        setTrackAreaMenu,
        importModeMenu,
        setImportModeMenu,
        clipboardAvailable,
        copyClips,
        cutClips,
        groupClips,
        ungroupClips,
        toggleGroupDisabled,
        normalizeClips,
        replaceClipSources,
        splitClipIdsAtPlayhead,
        splitSelectedAtPlayhead,
        pasteClipsAtPlayhead,
        clearContextMenu,
        toggleTrackLaneClipMuted,
        commitTrackLaneRename,
        commitTrackLaneGain,
        commitTrackLaneRate,
    } = clipActions;
    // 右键播放速率角标 → 高级编辑浮层（BPM 换算）的目标 Clip 与锚点。
    const [rateEditorClipId, setRateEditorClipId] = React.useState<string | null>(null);
    const [rateEditorPosition, setRateEditorPosition] = React.useState<{
        x: number;
        y: number;
    } | null>(null);
    const openRateBadgeMenu = React.useCallback(
        (clipId: string, screenX: number, screenY: number) => {
            setRateEditorClipId(clipId);
            setRateEditorPosition({ x: screenX, y: screenY });
        },
        [],
    );

    useClipContextMenuEvent(setContextMenu);

    // Callbacks passed to the memoized TrackList / TrackLane must stay referentially stable.
    const handleToggleGroupDisabled = React.useCallback(
        (groupId: string) => {
            toggleGroupDisabled(groupId);
        },
        [toggleGroupDisabled],
    );
    const commitTrackLaneFormantMorph = React.useCallback(
        (clipId: string, value: ClipFormantMorph, checkpoint: boolean) => {
            void dispatch(
                setClipStateRemote({
                    clipId,
                    formantMorph: value,
                    checkpoint,
                }),
            );
        },
        [dispatch],
    );
    const activateTrackLaneTake = React.useCallback(
        (clipId: string, takeId: string) => {
            void dispatch(setClipActiveTakeRemote({ clipId, takeId }));
            /*
             * **切 Take 要把编辑器带过去**。
             *
             * 点一条非活跃 lane 的语义是"我要看/改这一条"，而 MIDI 编辑器此刻可能
             * 还绑在同一个 Clip 的另一条 Take 上 —— 只切 active 会让"时间轴上高亮
             * 的是 B、编辑器里改的是 A"。只在这条 Clip 已经被绑定时才跟，避免用户
             * 在时间轴上随手点一下就把编辑器换源。
             */
            if (selectMidiEditorBinding(store.getState())?.clipId === clipId) {
                dispatch(setMidiEditorBinding({ clipId, takeId }));
            }
        },
        // `store` 是模块级单例（不是 state），不参与依赖比较。
        [dispatch],
    );
    const { handleFadeShapeCycleClick, handleCrossfadeCycleClick } = useFadeShapeCycle({
        dispatch,
        sessionRef,
        multiSelectedClipIds,
        multiSelectedSet,
    });
    const activeFormantToolClip = React.useMemo(
        () =>
            s.clipFormantToolWindow.clipId
                ? (s.clips.find((clip) => clip.id === s.clipFormantToolWindow.clipId) ?? null)
                : null,
        [s.clipFormantToolWindow.clipId, s.clips],
    );

    // ── MIDI clip drag-drop handler ──────────────────────
    const {
        handleDirectMidiImport,
        handleReplaceMidiImport,
        handleSplitMidiTracks,
        openReplaceMidiForClip,
        openSplitMidiForClip,
        handleExportMidi,
    } = useTimelineMidiActions({
        dispatch,
        s,
        sessionRef,
        replaceMidiDialog,
        setReplaceMidiDialog,
        splitMidiDialog,
        setSplitMidiDialog,
    });
    const { tauriDraggedPathRef, tauriLastDropPathRef, tauriDropHandledAtRef } =
        useTimelineDragDrop({
            dispatch,
            viewport: viewportAccess,
            sessionRef,
            pxPerSecRef,
            rowHeightRef,
            dropPreviewRef,
            pendingDropDurationPathRef,
            beatFromClientX,
            snapTimeline,
            trackIdFromClientY: resolveTrackIdAtClientY,
            dropTrackIdFromClientY: resolveDropTrackIdAtClientY,
            dropTrackIndexFromClientY: resolveDropTrackIndexAtClientY,
            dropRowFractionFromClientY: resolveDropRowFractionAtClientY,
            rowTopForTrackId,
            setDropPreview,
            dropPreview,
            ensureDropPreviewDuration,
            getDropPreviewWidthPx,
            setImportModeMenu,
            setProjectActionMenu,
            pxPerSec,
            rowHeight,
            // 轨道头也是拖放接收者（落点 = 播放头）：原生通道需要它的宽度。
            dropHeaderWidthPx: trackHeaderWidthPx,
            onMidiDrop: (payload) => {
                // 拖入 .mid 的**默认**行为：立即导入。想挑轨道走文件菜单的
                // 「导入 MIDI（选择轨道）…」，那条路径会显式打开选择器。
                void handleDirectMidiImport(payload.midiPath, payload.trackId, payload.startSec);
            },
        });

    /**
     * 拖入几何用的水平滚动量（模式无关）。
     *
     * 内核模式下时间轴是**自绘滚动**，DOM 容器的 scrollLeft 恒为 0——真值在内核
     * 宿主里。旧模式仍取容器自身的 scrollLeft。
     *
     * @param el 事件目标容器（旧模式下即滚动容器）。
     * @returns 当前水平滚动量（CSS px）。
     */
    const {
        handleKernelSeek,
        handleKernelSeekTo,
        handleKernelSelectClip,
        handleKernelDragPreview,
        handleKernelDragCommit,
        kernelDropToNewTrack,
        kernelGhost,
        beginKernelGestureInteraction,
        endKernelGestureInteraction,
    } = useTimelineKernelSeekDrag({ state, clipActions, s, dispatch, kernelHostRef });

    const {
        handleKernelTrimPreview,
        handleKernelTrimCommit,
        handleKernelSnapOffsetPreview,
        handleKernelSnapOffsetCommit,
    } = useTimelineKernelTrim({
        state,
        s,
        dispatch,
        multiSelectedClipIds,
        timeValueFormatCtx,
        tVars,
        beginKernelGestureInteraction,
        endKernelGestureInteraction,
    });

    const gainAudition = useGainAudition();
    const {
        handleKernelClipHover,
        handleKernelFadePreview,
        handleKernelFadeCommit,
        fadeTooltipAnchor,
        publishFadeGripInfo,
    } = useTimelineKernelFade({
        state,
        dispatch,
        multiSelectedClipIds,
        timeValueFormatCtx,
        t,
        tVars,
        beginKernelGestureInteraction,
        endKernelGestureInteraction,
        audition: gainAudition,
    });

    const {
        handleKernelBoxSelectPreview,
        handleKernelBoxSelectCommit,
        handleKernelBoxSelectToParamSelection,
        handleKernelContextMenu,
        handleKernelFadeContextMenu,
        handleKernelFadeHover,
        handleKernelActivateTake,
        handleKernelClipParamSelectionGesture,
        handleKernelToggleClipMute,
        handleKernelOpenClipFormant,
        handleKernelRateBadgeMenu,
    } = useTimelineKernelSelection({
        sessionRef,
        clipSelection,
        setClipSelection,
        dispatch,
        clearContextMenu,
        setContextMenu,
        setTrackAreaMenu,
        fadeTooltipAnchor,
        timeValueFormatCtx,
        t,
        timelineRuntimeIsPlaying,
        activateTrackLaneTake,
        toggleTrackLaneClipMuted,
        setRateEditorClipId,
        setRateEditorPosition,
    });

    const {
        handleKernelGainDragPreview,
        handleKernelGainDragCommit,
        handleKernelGainReset,
        handleKernelRenameClipStart,
        handleKernelBadgeEditStart,
        kernelInlineEditProp,
        handleKernelCrossfadeGripPreview,
        handleKernelCrossfadeGripCommit,
    } = useTimelineKernelGainCrossfade({
        state,
        s,
        dispatch,
        multiSelectedClipIds,
        paramFineAdjustKb,
        t,
        commitTrackLaneGain,
        commitTrackLaneRename,
        commitTrackLaneRate,
        publishFadeGripInfo,
        fadeTooltipAnchor,
        beginKernelGestureInteraction,
        endKernelGestureInteraction,
        audition: gainAudition,
    });
    const kernelInteractions = useKernelInteractions(
        {
            handleCrossfadeCycleClick,
            handleFadeShapeCycleClick,
            handleKernelActivateTake,
            handleKernelBadgeEditStart,
            handleKernelBoxSelectCommit,
            handleKernelBoxSelectPreview,
            handleKernelBoxSelectToParamSelection,
            handleKernelClipHover,
            handleKernelClipParamSelectionGesture,
            handleKernelContextMenu,
            handleKernelCrossfadeGripCommit,
            handleKernelCrossfadeGripPreview,
            handleKernelDragCommit,
            handleKernelDragPreview,
            handleKernelFadeCommit,
            handleKernelFadeContextMenu,
            handleKernelFadeHover,
            handleKernelFadePreview,
            handleKernelGainDragCommit,
            handleKernelGainDragPreview,
            handleKernelGainReset,
            handleKernelOpenClipFormant,
            handleKernelRateBadgeMenu,
            handleKernelRenameClipStart,
            handleKernelSeek,
            handleKernelSeekTo,
            handleKernelSelectClip,
            handleKernelSnapOffsetCommit,
            handleKernelSnapOffsetPreview,
            handleKernelToggleClipMute,
            handleKernelTrimCommit,
            handleKernelTrimPreview,
            handleToggleGroupDisabled,
        },
        kernelClipInterceptRef,
        { dispatch, sessionRef },
    );

    // ── 4. 全局事件监听 ─────────────────────────────────────
    useTimelineEventHandlers({
        dispatch,
        sessionRef,
        getPlayheadSec: getVisualPlayheadSec,
        scrollRef,
        viewport: viewportAccess,
        trackListScrollRef,
        pxPerSecRef,
        viewportWidthRef,
        keyboardZoomPendingRef,
        pxPerSec,
        setPxPerSec,
        commitScrollLeftState: setScrollLeftState,
        rowHeight,
        setMultiSelectedClipIds,
        copyClips,
        cutClips,
        pasteClipsAtPlayhead,
        splitSelectedAtPlayhead,
        normalizeClips,
        groupClips,
        ungroupClips,
        contextMenu,
        trackAreaMenu,
        setContextMenu,
        setTrackAreaMenu,
        syncScrollLeft,
    });

    // ── 5. 拖拽 hooks 桥接 ──────────────────────────────────
    const { pitchDragTooltip } = useKernelClipPitchIntercept({
        t,
        sessionRef,
        dispatch,
        paramFineAdjustKb,
        pitchDragKb,
        kernelClipInterceptRef,
    });

    const {
        handleSelectTrack,
        handleRemoveTrack,
        handleMoveTrack,
        handleToggleTrackMute,
        handleToggleTrackSolo,
        handleToggleTrackCompose,
        handleTrackVolumeUiChange,
        handleTrackVolumeCommit,
        handleAddTrack,
        handleTrackColorChange,
        handleTrackAlgoChange,
        handleTrackNameChange,
        handleDuplicateTrack,
        handleDuplicateTrackTo,
        handleCreateTrackBelow,
        handleTrackListScrollTopChange,
        kernelActiveGroupIds,
    } = useTimelineTrackActions({
        dispatch,
        sessionRef,
        setTrackVolumeUi,
        kernelHostRef,
        s,
        multiSelectedClipIds,
        disabledGroupIds,
    });
    // 主题切换 → darkMode prop 变化 → clip 体画布同帧按新主题重绘配色。
    const { mode: themeMode } = useAppTheme();
    const darkMode = themeMode === "dark";
    const timelineScrollRange = useMemo(
        () => resolveTimelineScrollRange({ contentWidth, viewportWidth }),
        [contentWidth, viewportWidth],
    );
    // ═════════════════════════════════════════════════════════
    // JSX 渲染
    // ═════════════════════════════════════════════════════════

    // scrollLeft 按 REACT_SCROLL_STEP_PX 量化提交，React 渲染期用 `timelineAxis`
    // 算出的位置最多滞后一个步长。轨道区播放头由内核自绘，其重绘请求由
    // TimelineTransportBridge 的 onFrame 逐帧发起（那里读的是视觉插值真值）；
    // 这里不需要再纠正任何 DOM。

    /**
     * 标尺播放头元素（竖线 / 倒三角）的挂载回调。
     *
     * 【为什么挂载时要请求一帧】两者的位置只由内核在帧提交里写，而元素可能在
     * **播放头静止**时被重建（面板重挂载 / 视图切换）：新节点没有任何 `left`，
     * 等价于 `left: auto` ⇒ 落在静态位置（左缘 = 工程起始处）。此时若没有任何东西
     * 弄脏帧（暂停且不滚动），内核不提交，元素就**停在工程起始处不动**。元素一出现
     * 就请求一帧，写入器随即按当前视口定位它（去重键含元素身份，见
     * `createPlayheadElementWriter`）。
     */
    const attachRulerPlayheadLine = React.useCallback(
        (element: HTMLDivElement | null) => {
            rulerPlayheadLineRef.current = element;
            if (element !== null) kernelHostRef.current?.invalidatePlayhead();
        },
        [rulerPlayheadLineRef],
    );
    const attachRulerPlayheadHead = React.useCallback(
        (element: HTMLDivElement | null) => {
            rulerPlayheadHeadRef.current = element;
            if (element !== null) kernelHostRef.current?.invalidatePlayhead();
        },
        [rulerPlayheadHeadRef],
    );

    /**
     * 标尺节点（内核模式与旧模式共用同一实例）。
     *
     * 标尺是重交互、低频变化的 DOM 子树（刻度标签 / Tempo Map 旗帜拖拽 / 内联编辑 /
     * 右键菜单），搬进 canvas 等于整体重写且收益极低。让两种渲染模式共用它，视觉与
     * 交互天然与旧实现一致；内核只把「跟随水平滚动」的部分收敛为 rAF 内一次
     * transform 写入（见 kernel host 的 syncDom）。
     */
    const timeRulerNode = (
        // playheadSec 传提交值（而非渲染期读 ref）：`positionPlayheadFromProps={false}`
        // 时 React **不写**这两个元素的位置，视觉插值完全由内核逐帧命令式驱动
        // （含倒三角，见 `TimelineKernelDomSync.rulerPlayheadHead`）；`playheadSec`
        // 只作为其它消费方（如内联编辑）的提交值来源。
        //
        // 标尺不消费实时滚动位置：刻度与可见范围都按量化的 `rulerScrollLeft` 生成
        // （缓冲已保证覆盖视口），这样滚动期间 `TimeRulerMarks` 的 memo 不会失效，
        // 整棵刻度子树不必每帧重渲染。内核模式下水平滚动由内核在 rAF 内直接写
        // 内容层 transform（不经 React），这条量化约定依然成立。
        <TimeRuler
            // `scrollLeft` 仍是量化 state：只服务随 React 重渲染的低频几何
            // （Tempo Map 可见段 / 浮动标签）。鼠标交互换算一律走 `scrollLeftLive`
            // 读取内核逐帧真值 —— 用 state 会把 ToolTip/点击落点算偏一个量化残差。
            scrollLeft={scrollLeft}
            scrollLeftLive={state.getScrollLeftLive}
            tickWindowAnchorPx={rulerScrollLeft}
            ticks={timelineTicks}
            pxPerSec={pxPerSec}
            viewportWidth={viewportWidth}
            playheadSec={s.playheadSec}
            positionPlayheadFromProps={false}
            onRulerWheel={handleRulerWheel}
            playheadLineRef={attachRulerPlayheadLine}
            playheadHeadRef={attachRulerPlayheadHead}
            contentRef={rulerContentRef}
            timeContext={timeContext}
            primaryUnit={s.primaryTimeUnit}
            secondaryUnit={s.secondaryTimeUnit}
            onOpenSettings={handleRulerOpenSettings}
            onCopyPlayheadTime={handleRulerCopyPlayheadTime}
            t={tf}
            tempoMap={s.tempoMap}
            tempoMapVisible={s.tempoMapVisible}
            projectSec={dynamicProjectSec}
            grid={s.grid}
            snapEnabled={s.snapEnabled}
            timelineSnap={s.timelineSnap}
            projectScale={projectScale}
            projectScaleName={
                s.project.useCustomScale ? (s.project.customScale?.name ?? undefined) : undefined
            }
            fallbackDenominator={s.project.timeSignatureDenominator}
            customScalePresets={s.customScalePresets}
            onTempoMapChange={handleTempoMapChange}
            onTempoMapCommit={handleTempoMapCommit}
            subscribeViewport={timelineViewportBus.subscribe}
            onMouseDown={handleRulerMouseDown}
        />
    );

    const { handleTimelineDragOver, handleTimelineDrop } = useTimelineFileDrop({
        tauriDraggedPathRef,
        tauriLastDropPathRef,
        tauriDropHandledAtRef,
        /*
         * 几何全部来自**视口**与**轨道头**两个矩形，而不是事件目标：
         * HTML5 处理器挂在面板根（轨道头 + 视口），用面板根算 x 会整体偏移一个
         * 轨道头宽度 —— 落点永远偏左（I26 的另一半：位置决定接收者，也决定落点）。
         */
        viewRect: () => viewportAccess.getRect(),
        headerRect: () => trackHeaderRef.current?.getBoundingClientRect() ?? null,
        scrollLeftPx: () => viewportAccess.getScrollLeft(),
        pxPerSec,
        // 播放头是**读**出来的（`sessionRef` 由 store.subscribe 同步），不是渲染期快照：
        // 面板不因播放头变化而重渲染（见 `TIMELINE_VOLATILE_SESSION_KEYS`）。
        playheadSec: () => sessionRef.current.playheadSec ?? 0,
        snapDropStartSec: (sec, trackId) =>
            s.timelineSnap.enabled
                ? snapTimeline(sec, "clip", {
                      anchorTrackId: trackId,
                      originSec: sec,
                      highlight: { sources: [{ trackId }] },
                  })
                : sec,
        resolveTrackIdAtClientY: resolveDropTrackIdAtClientY,
        dropPreview,
        setDropPreview,
        ensureDropPreviewDuration,
        dispatch,
        onDirectMidiImport: handleDirectMidiImport,
    });
    /*
     * 中键平移：轨道区两轴、标尺横轴、轨道头纵轴。区域表与参数编辑器 / MIDI
     * 同一份原语；光标由根属性统一表达。
     */
    const onMiddlePanPointerDown = React.useCallback(
        (event: React.PointerEvent<HTMLDivElement>) => {
            const host = kernelHostRef.current;
            beginMiddlePan({
                event: event.nativeEvent,
                root: event.currentTarget,
                regions: [
                    {
                        axis: "none",
                        matches: (target) => target.closest("[data-hs-scrollbar]") != null,
                        onPan: () => undefined,
                    },
                    {
                        axis: "y",
                        matches: (target) => target.closest("[data-track-list-panel]") != null,
                        onPan: ({ dy }) => {
                            const list = trackListScrollRef.current;
                            if (!list) return;
                            list.scrollTop -= dy;
                        },
                    },
                    {
                        axis: "x",
                        matches: (target) => target.closest("[data-hs-time-ruler]") != null,
                        onPan: ({ dx }) => {
                            if (!host) return;
                            host.setScrollLeft(host.getViewport().scrollLeft - dx);
                        },
                    },
                    {
                        axis: "xy",
                        matches: (target) =>
                            target.closest("[data-hs-timeline-track-area]") != null,
                        onPan: ({ dx, dy }) => {
                            if (!host) return;
                            const view = host.getViewport();
                            host.setScrollLeft(view.scrollLeft - dx);
                            host.setScrollTop(view.scrollTop - dy);
                        },
                    },
                ],
            });
        },
        [kernelHostRef, trackListScrollRef],
    );

    return (
        <Profiler
            id="TimelinePanel"
            onRender={(_id, _phase, actualDuration) => {
                // dev 帧率探针：经 globalThis 挂钩上报 React 提交耗时。
                // 未启用探针时只有一次属性查找，零成本。
                (
                    globalThis as unknown as {
                        __hfsFrameProfiler?: { recordReact(ms: number): void };
                    }
                ).__hfsFrameProfiler?.recordReact(actualDuration);
            }}
        >
            <Flex
                // 【顶部 hairline 是主编辑面板的共同契约】参数编辑器（PianoRollPanel）
                // 根节点一直有 `border-t border-qt-border`，时间轴没有 —— 于是两个面板
                // 并排时，上半部分的窗口拖动条与标尺之间少一条分隔线（用户报障）。
                // 这条线属于**面板根节点**，不是标尺自己的装饰：标尺高度会随 Tempo Map
                // 行变化，挂在那里会让线跟着上下跳。
                className="h-full w-full bg-qt-graph-bg border-t border-qt-border overflow-hidden"
                // 编辑表面声明：文档级 pointerdown/focusin 捕获据此把本面板
                // 解析为「timeline」表面（轨道列在其内部以 trackHeader 就近
                // 覆盖，见 focusSurface.ts / data-hs-surface）。
                data-hs-surface="timeline"
                data-panel-hairline="timeline"
                onPointerDownCapture={(e) => {
                    onMiddlePanPointerDown(e);
                    blurFocusedInputOnBackgroundPointerDown(e);
                }}
                /*
                 * 拖放处理器挂在**面板根**（轨道头 + 标尺 + 轨道区），不是轨道区。
                 *
                 * 【为什么】轨道头也是时间轴的一部分：拖到轨道头 = 在该轨道、以播放头
                 * 为起点导入（REAPER 的 TCP 拖放惯例）。挂在轨道区时轨道头没有任何
                 * 接收者，拖上去什么都不发生（S-10）。而"这一次是谁的"由位置唯一决定
                 * （`resolveDropRegion`），所以两个接收者不会各接一次。
                 */
                onDragOver={handleTimelineDragOver}
                onDrop={handleTimelineDrop}
                onDragLeave={(event) => {
                    const related = event.relatedTarget as Node | null;
                    if (related !== null && event.currentTarget.contains(related)) {
                        return;
                    }
                    setDropPreview(null);
                }}
            >
                {/*
                 * 轨道头宽度由布局状态驱动（`gutters.timelineTrackHeaderPx`），
                 * 取代原先写死的 `w-64`。外层 div 持有宽度：拖动时只改它的
                 * 内联样式，TrackList 自身填满即可，避免 memo 组件因宽度 prop
                 * 变化而重渲染。
                 */}
                <div
                    ref={trackHeaderRef}
                    className="shrink-0 flex min-h-0"
                    style={{ width: trackHeaderWidthPx }}
                >
                    <TrackList
                        t={t}
                        tracks={s.tracks}
                        selectedTrackId={s.selectedTrackId}
                        rowHeight={rowHeight}
                        setRowHeight={setRowHeight}
                        verticalZoomKb={verticalZoomKb}
                        paramFineAdjustKb={paramFineAdjustKb}
                        trackVolumeUi={trackVolumeUi}
                        listScrollRef={trackListScrollRef}
                        onSelectTrack={handleSelectTrack}
                        onRemoveTrack={handleRemoveTrack}
                        onMoveTrack={handleMoveTrack}
                        copyDragKb={copyDragKb}
                        onDuplicateTrackTo={handleDuplicateTrackTo}
                        onToggleMute={handleToggleTrackMute}
                        onToggleSolo={handleToggleTrackSolo}
                        onToggleCompose={handleToggleTrackCompose}
                        onVolumeUiChange={handleTrackVolumeUiChange}
                        onVolumeCommit={handleTrackVolumeCommit}
                        audition={gainAudition}
                        onAddTrack={handleAddTrack}
                        onTrackColorChange={handleTrackColorChange}
                        onAlgoChange={handleTrackAlgoChange}
                        onTrackNameChange={handleTrackNameChange}
                        onDuplicateTrack={handleDuplicateTrack}
                        onCreateTrackBelow={handleCreateTrackBelow}
                        onScrollTopChange={handleTrackListScrollTopChange}
                        headerHeight={timeRulerHeightPx(
                            Boolean(
                                s.tempoMap && s.tempoMap.points.length > 0 && s.tempoMapVisible,
                            ),
                        )}
                        bottomGutterHeightPx={horizontalScrollbarGutterPx}
                    />
                </div>
                <DockGutter
                    dir="col"
                    value={trackHeaderWidthPx}
                    min={GUTTER_LIMITS.timelineTrackHeaderPx.min}
                    max={GUTTER_LIMITS.timelineTrackHeaderPx.max}
                    label={t("aria_resize_track_header")}
                    onLive={(px) => {
                        const element = trackHeaderRef.current;
                        if (element) element.style.width = `${px}px`;
                    }}
                    onCommit={(px) => dispatch(setGutterSize({ key: "timelineTrackHeaderPx", px }))}
                    onReset={() =>
                        dispatch(
                            setGutterSize({
                                key: "timelineTrackHeaderPx",
                                px: DEFAULT_GUTTER_SIZES.timelineTrackHeaderPx,
                            }),
                        )
                    }
                />

                {/* Timeline View (Right) */}
                <Flex direction="column" className="flex-1 relative overflow-hidden bg-qt-graph-bg">
                    {/* 新渲染内核（自绘滚动 + 单 WebGL2）渲染**轨道区**。
                        标尺（`timeRulerNode`）与左侧轨道头保留 DOM：它们重交互、低频
                        变化，搬进 canvas 等于重写 Tempo 旗帜拖拽与电平表，收益极低；
                        内核只把「跟随视口」的部分收敛为 rAF 内一次 transform / scrollTop
                        写入。轨道区（网格 / clip / 波形 / 交互）才是滚动瓶颈，由内核自绘。

                        内核是**唯一**渲染路径：旧实现（原生滚动 + Canvas2D 的
                        `TimelineScrollArea` / `TimelineSurface` / `TrackLane` 等）已随
                        阶段 2/3 删除，此处没有运行期二选一，也没有可回退的第二条路径。
                        WebGL2 不可用时内核视图会回报失败，此处改渲染可自助排障的
                        失败界面（见 `KernelUnavailableNotice` 与
                        `timeline/kernel/kernelAvailability`）——没有回退渲染路径。 */}
                    {isKernelAvailable(kernelUnavailableReason !== null) ? (
                        <>
                            {timeRulerNode}
                            <TimelineKernelView
                                rowHeight={rowHeight}
                                onRowHeightChange={setRowHeight}
                                initialPxPerSec={pxPerSec}
                                onPxPerSecChange={setPxPerSec}
                                onZoomRequest={handleKernelZoomRequest}
                                onScrollLeftCommit={handleKernelScrollLeftCommit}
                                onScrollLeftFrame={state.syncScrollLeftFrame}
                                onViewportWidthChange={setViewportWidth}
                                onUnavailable={handleKernelUnavailable}
                                getPlayheadSec={getVisualPlayheadSec}
                                rulerContentRef={rulerContentRef}
                                trackListScrollerRef={trackListScrollRef}
                                rulerPlayheadLineRef={rulerPlayheadLineRef}
                                rulerPlayheadHeadRef={rulerPlayheadHeadRef}
                                hostRef={kernelHostRef}
                                interactions={kernelInteractions}
                                activeGroupIds={kernelActiveGroupIds}
                                disabledGroupIds={disabledGroupIds}
                                silenceSegmentsByClipId={silencePreviewSegments ?? undefined}
                                showAllTakes={s.showAllTakes}
                                inlineEdit={kernelInlineEditProp}
                                snapHighlight={{
                                    pxPerSec,
                                    contentWidth: timelineScrollRange.paddedContentWidth,
                                    contentHeight,
                                }}
                                ghost={buildKernelGhostProp(
                                    kernelGhost,
                                    s.tracks,
                                    darkMode,
                                    timelineScrollRange.paddedContentWidth,
                                    contentHeight,
                                )}
                                dropPreview={buildKernelDropPreviewProp(
                                    dropPreview,
                                    pxPerSec,
                                    timelineScrollRange.paddedContentWidth,
                                    contentHeight,
                                )}
                                // 拖放处理器在**面板根**（见那里的说明）：轨道头也是接收者。
                                // 预览内层元素的 ref：`useTimelineDragDrop` 拖动期间
                                // 直接写它的 style 移动预览（不 setState）。不接上时
                                // 同一条轨道内移动指针预览不动（见该 prop 的说明）。
                                dropPreviewItemRef={dropPreviewRef}
                                newTrackDrop={buildNewTrackDropProp(
                                    kernelDropToNewTrack,
                                    s.clips,
                                    pxPerSec,
                                    timelineScrollRange.paddedContentWidth,
                                )}
                            />
                        </>
                    ) : (
                        <KernelUnavailableNotice reason={kernelUnavailableReason ?? "unknown"} />
                    )}

                    {/* 共振峰工具窗口：`fixed` 定位（视口坐标），与渲染模式无关。
                        原先它随旧子树一起被包在内核开关内，内核模式下右键
                        「共振峰变形」后窗口不出现——这里移到开关之外，两种模式共用。 */}
                    {s.clipFormantToolWindow.open && activeFormantToolClip ? (
                        <ClipFormantToolWindow
                            clip={activeFormantToolClip}
                            status={s.clipFormantStatus[activeFormantToolClip.id] ?? "ready"}
                            x={s.clipFormantToolWindow.x}
                            y={s.clipFormantToolWindow.y}
                            onCommit={commitTrackLaneFormantMorph}
                            onMove={(x, y) => dispatch(setClipFormantToolWindowPosition({ x, y }))}
                            onClose={() => dispatch(closeClipFormantToolWindow())}
                        />
                    ) : null}

                    {/*
                      导入模式选择菜单 / 工程文件拖放菜单。

                      这两处此前是手写模态（`fixed inset-0` + 绝对定位卡片）：没有 Esc、
                      没有焦点管理、不抑制全局快捷键，菜单项的悬停/焦点样式也与全应用
                      其它菜单不同。它们的内容是**扁平项列表**，正好是 `AppContextMenu`
                      的形态 —— 迁过去即得到位置夹紧、方向键、Home/End、Esc、外部点击
                      关闭这一整套，且与剪辑右键菜单视觉一致。
                    */}
                    <TimelineImportMenus
                        importModeMenu={importModeMenu}
                        setImportModeMenu={setImportModeMenu}
                        projectActionMenu={projectActionMenu}
                        setProjectActionMenu={setProjectActionMenu}
                        dispatch={dispatch}
                        t={t}
                        tf={tf}
                    />

                    <FadeContextMenuHost />
                    {contextMenu ? (
                        <TimelineClipContextMenu
                            contextMenu={contextMenu}
                            s={s}
                            sessionRef={sessionRef}
                            dispatch={dispatch}
                            beatFromClientX={beatFromClientX}
                            viewportAccess={viewportAccess}
                            multiSelectedClipIds={multiSelectedClipIds}
                            setContextMenu={setContextMenu}
                            setMultiSelectedClipIds={setMultiSelectedClipIds}
                            copyClips={copyClips}
                            cutClips={cutClips}
                            replaceClipSources={replaceClipSources}
                            splitClipIdsAtPlayhead={splitClipIdsAtPlayhead}
                            groupClips={groupClips}
                            ungroupClips={ungroupClips}
                            normalizeClips={normalizeClips}
                            openReplaceMidiForClip={openReplaceMidiForClip}
                            openSplitMidiForClip={openSplitMidiForClip}
                            handleExportMidi={handleExportMidi}
                            setQuickExportDialog={setQuickExportDialog}
                            setSilenceDialogIds={setSilenceDialogIds}
                            openRateBadgeMenu={openRateBadgeMenu}
                        />
                    ) : null}

                    {trackAreaMenu
                        ? createPortal(
                              <TrackAreaContextMenu
                                  x={trackAreaMenu.x}
                                  y={trackAreaMenu.y}
                                  canPaste={clipboardAvailable}
                                  // 与 `splitSelectedAtPlayhead` 共用同一个解析：
                                  // 有选区时看选区，**无选区**时看播放头处有没有
                                  // 可分割的 Clip —— 否则这条菜单项会在"能切但
                                  // 没选东西"时被误判为不可用。
                                  //
                                  // 这里按**未吸附**的播放头判断（与改动前的谓词
                                  // 同口径）：razor 吸附只在执行时发生，把整条吸附
                                  // 管线搬进渲染只为消除"播放头偏离网格半格且跨过
                                  // Clip 边缘"这一种罕见情形的可用性误差，不划算。
                                  canSplit={
                                      resolveSplitTargetsAtSec({
                                          clips: s.clips,
                                          splitSec: Math.max(
                                              0,
                                              Number(sessionRef.current.playheadSec ?? 0) || 0,
                                          ),
                                          selectedIds:
                                              multiSelectedClipIds.length > 0
                                                  ? multiSelectedClipIds
                                                  : s.selectedClipId
                                                    ? [s.selectedClipId]
                                                    : [],
                                      }).ids.length > 0
                                  }
                                  canCloseGaps={s.clips.some(
                                      (c) =>
                                          c.trackId === trackAreaMenu.trackId &&
                                          c.startSec > trackAreaMenu.timeSec + 1e-9,
                                  )}
                                  onCloseGaps={() => {
                                      void dispatch(
                                          closeTrackGapsRemote({
                                              trackId: trackAreaMenu.trackId,
                                              fromSec: trackAreaMenu.timeSec,
                                          }),
                                      );
                                  }}
                                  onPaste={pasteClipsAtPlayhead}
                                  onSplit={splitSelectedAtPlayhead}
                                  onClose={() => setTrackAreaMenu(null)}
                              />,
                              document.body,
                          )
                        : null}

                    <SilenceDetectionDialog
                        open={silenceDialogIds != null}
                        clipIds={silenceDialogIds ?? []}
                        onOpenChange={(open) => {
                            if (!open) setSilenceDialogIds(null);
                        }}
                    />
                    <QuickClipExportDialog
                        open={quickExportDialog.open}
                        clipIds={quickExportDialog.clipIds}
                        onOpenChange={(open) =>
                            setQuickExportDialog((prev) =>
                                open ? prev : { open: false, clipIds: [] },
                            )
                        }
                    />

                    <TimelineMidiDialogs
                        handleReplaceMidiImport={handleReplaceMidiImport}
                        handleSplitMidiTracks={handleSplitMidiTracks}
                        replaceMidiDialog={replaceMidiDialog}
                        setReplaceMidiDialog={setReplaceMidiDialog}
                        splitMidiDialog={splitMidiDialog}
                        setSplitMidiDialog={setSplitMidiDialog}
                    />

                    <SameSourceReplaceConfirmDialog
                        open={sameSourceConfirmOpen}
                        setSameSourceConfirmOpen={setSameSourceConfirmOpen}
                        sameSourceConfirmResolverRef={sameSourceConfirmResolverRef}
                        t={t}
                    />

                    <TimelineTransportBridge
                        pxPerSecRef={pxPerSecRef}
                        viewport={viewportAccess}
                        visualPlayheadRef={visualPlayheadSecRef}
                        syncScrollLeft={syncScrollLeft}
                        autoScrollEnabled={s.autoScrollEnabled}
                        autoScrollMode={s.autoScrollMode}
                        projectSec={dynamicProjectSec}
                        requestPlayheadRepaint={handleRequestPlayheadRepaint}
                    />

                    {/* 右键播放速率角标 → 高级编辑（倍率 + BPM 换算，批量应用） */}
                    <ClipRateEditorDialog
                        open={rateEditorClipId != null && rateEditorPosition != null}
                        clip={
                            rateEditorClipId
                                ? (s.clips.find((entry) => entry.id === rateEditorClipId) ?? null)
                                : null
                        }
                        tempoMap={s.tempoMap}
                        position={rateEditorPosition}
                        projectBpm={s.bpm}
                        targetCount={
                            rateEditorClipId != null &&
                            multiSelectedClipIds.length > 0 &&
                            multiSelectedSet.has(rateEditorClipId)
                                ? multiSelectedClipIds.length
                                : 1
                        }
                        formatCtx={timeValueFormatCtx}
                        onApply={(rate, adjustLength, durationSec) => {
                            if (rateEditorClipId != null) {
                                commitTrackLaneRate(rateEditorClipId, {
                                    rate,
                                    durationSec: durationSec ?? undefined,
                                    autoLength: adjustLength,
                                });
                            }
                        }}
                        onOpenChange={(o) => {
                            if (!o) setRateEditorClipId(null);
                        }}
                    />

                    <TimelineDisplaySettingsDialog
                        open={timeDisplaySettingsOpen}
                        onOpenChange={setTimeDisplaySettingsOpen}
                    />

                    {/* 音高拖拽悬浮 ToolTips：跟随指针展示 Clip 范围内音高变化量 */}
                    <AppTooltipBubble
                        text={pitchDragTooltip?.text ?? null}
                        position={pitchDragTooltip?.position ?? null}
                    />
                </Flex>
            </Flex>
        </Profiler>
    );
};
