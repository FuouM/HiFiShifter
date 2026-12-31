/**
 * Param-block state section of the piano-roll model: edit commands, block
 * state/view/epoch, selection sync, auto analysis and block persistence.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useAppSelector } from "../../../../../app/hooks";
import { timelineApi } from "../../../../../services/api";
import { emitWindowEvent } from "../../../../../features/dock/windowEventBridge";
import { persistUiSettings } from "../../../../../features/session/thunks/runtimeThunks";
import { isParamBlockLayerVisible } from "../../../../../features/session/sessionSlice/settings";
import { markProjectEdited } from "../../../../../features/session/slices/documentSlice";
import { setParamSelectionActive } from "../../../../../features/session/slices/selectionSlice";
import { toggleAlwaysShowParamBlocks as toggleAlwaysShowParamBlocksAction } from "../../../../../features/session/slices/paramEditorPrefsSlice";
import { type ParamSelection } from "../../paramSelection";
import {
    expandParamBlockSelection,
    paramBlockIdsInSelection,
    selectAllParamBlockRanges,
} from "../../paramBlockSelection";
import { HISTORY_JUMP_EVENT } from "../../../../../features/session/historyJump";
import { createSyllableAnalysisQueue } from "../../syllableAnalysisQueue";
import { useParamBlockPersistence } from "../../useParamBlockPersistence";
import { useParamBlockState } from "../../useParamBlockState";
import { useLatestRef } from "../../useLatestRef";
import { composeParamBlockView } from "../../paramBlockComposition";
import { publishParamBlockWriteFailure } from "../../paramBlockFeedback";
import { paramBlockStructureToken } from "../../paramBlockStructureToken";
import { toParamBlockSourceClip } from "../../paramBlockProjection";
import { type ParamBlockView } from "../../paramBlockTypes";
import { resolveParamBlockGeometryClips } from "../../paramBlockGeometryFreeze";
import { EMPTY_PARAM_BLOCK_STATE, clearParamBlockValues } from "../../paramBlocks";
import { type ParamBlockEpoch } from "../../paramBlockVisualTransaction";
import { publishBlockAnalysisProgress } from "../../blockAnalysisProgress";
import { clearParamBlockSnapHighlight } from "../../paramBlockSnap";
import {
    clearPianoRollLoading,
    selectClipGeometryPreviewClips,
    setPianoRollLoading,
} from "../../../../../features/session/interactionSlice";
import { usePianoRollSelectionActions } from "../usePianoRollSelectionActions";
import { usePianoRollEditCommands } from "../usePianoRollEditCommands";
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";
import type { PianoRollViewportStateResult } from "./usePianoRollViewportState";
import type { PianoRollCurveStateResult } from "./usePianoRollCurveState";
import type { PianoRollInteractionStateResult } from "./usePianoRollInteractionState";

export function useParamBlockStateModel(
    dockFormId: string | undefined,
    core: PianoRollCoreStateResult,
    viewport: PianoRollViewportStateResult,
    curves: PianoRollCurveStateResult,
    interaction: PianoRollInteractionStateResult,
) {
    const {
        activeVibratoPresetId,
        dispatch,
        editParam,
        effectiveProjectScale,
        hostRef,
        invalidate,
        openVibratoDialog,
        paramBlockToolActive,
        projectScaleAtSec,
        resolveScaleFromToken,
        resolvedVibratoPresets,
        s,
        setPitchMidiExportDraft,
        store,
        t,
        tf,
        vibratoBaseline,
    } = core;
    const {
        currentParamDefaultValue,
        currentParamQuantizeUnit,
        currentParamRange,
        dynamicProjectSec,
        kernelDataRef,
        paramBlockInteractionCurveRef,
        pitchEnabled,
        processorParamsRef,
        rootTrackId,
        scrollerRef,
    } = viewport;
    const {
        bumpRefreshToken,
        clearLiveEditOverride,
        clipboardRef,
        isLoading,
        liveEditActiveRef,
        midiDialogOpenParamsRef,
        midiDialogSourceRef,
        paramBlockClips,
        paramBlockSyllableSpans,
        paramView,
        paramViewRef,
        selectionRef,
        setClipboardGuid,
        setMidiDialogOpen,
        setMidiDialogSelection,
        setMidiPath,
        setParamView,
        setSelectionUi,
    } = curves;
    const {
        handleEditActionRef,
        paramBlockAnchorRef,
        paramBlockDragActivityRef,
        paramBlockDragCommitRef,
        paramBlockResizeRef,
        paramBlockVisualTransactionRef,
    } = interaction;

    // 同步数据加载状态到 interaction 切片。状态栏只订阅该字段的派生子集，
    // 不会因整片 interaction 变化而重渲染；独立窗口的发布经桥复制到主窗口。
    //
    // 按**窗体 id** 记账：参数编辑器可以多开，共用一个 boolean 会让一个实例卸载时
    // 抹掉另一个实例的状态。
    const loadingPublisherId = dockFormId ?? "param-editor";
    useEffect(() => {
        dispatch(setPianoRollLoading({ publisherId: loadingPublisherId, loading: isLoading }));
    }, [dispatch, isLoading, loadingPublisherId]);

    // 卸载时注销（否则本实例的最后状态会永远粘住，状态栏再也不会收起）。
    useEffect(
        () => () => {
            dispatch(clearPianoRollLoading(loadingPublisherId));
        },
        [dispatch, loadingPublisherId],
    );

    // 编辑命令（全选、命令分发、剪贴板键盘与外部同步接线）整块在
    // `usePianoRollEditCommands` 里（见该文件头）。
    /**
     * 曲线被参数命令改写之后，pitch 块的持久化中心已经过期。
     *
     * 只清 `value` 并按**布局变更**提交（checkpoint=false）：用户撤销一次就回到
     * 曲线命令之前，不会被"清中心"多插一个撤销步。
     *
     * 【名字说的是「清中心」，不是「刷新显示值」】旧名 `refreshParamBlockValuesAfterParamEdit`
     * 让人以为它只重算显示，于是很容易被当成纯刷新调用 —— 它其实会写一次编辑集。
     */
    const clearStaleBlockCentersAfterParamEdit = useCallback(
        (_op: string) => {
            if (editParam !== "pitch") return;
            const state = paramBlockStateRef.current;
            if (state.editSet.blocks.length === 0) return;
            const next = clearParamBlockValues(state);
            if (next === state) return;
            setParamBlockState(next);
            void blockPersistence.commit(next, false).catch(() => undefined);
            bumpRefreshToken();
            invalidate();
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps -- blockPersistence 是稳定 facade；只读其 commit。
        [bumpRefreshToken, editParam, invalidate],
    );
    const { selectAllParamRange, handleEditOp } = usePianoRollEditCommands({
        activeVibratoPresetId,
        bumpRefreshToken,
        clipboardRef,
        currentParamDefaultValue,
        currentParamQuantizeUnit,
        currentParamRange,
        dispatch,
        dynamicProjectSec,
        paramBlockToolActive,
        paramBlockSelectAllRanges: () => {
            const view = paramBlockViewRef.current;
            return view === null ? null : selectAllParamBlockRanges(view.blocks);
        },
        editParam,
        effectiveProjectScale,
        handleEditActionRef,
        invalidate,
        midiDialogOpenParamsRef,
        midiDialogSourceRef,
        openVibratoDialog,
        paramView,
        paramViewRef,
        pitchEnabled,
        processorParamsRef,
        projectScaleAtSec,
        resolvedVibratoPresets,
        resolveScaleFromToken,
        rootTrackId,
        s,
        scrollerRef,
        selectionRef,
        setClipboardGuid,
        setMidiDialogOpen,
        setMidiDialogSelection,
        setMidiPath,
        setParamView,
        setSelectionUi,
        store,
        vibratoBaseline,
        onParamEditApplied: clearStaleBlockCentersAfterParamEdit,
    });

    // Dispatch helper: context menu dialog ops → open MenuBar dialogs.
    // 独立窗口没有 MenuBar；对话框宿主在主窗口，因此以 main 为目标经桥发送。
    const openEditDialog = useCallback((dialog: string) => {
        emitWindowEvent("main", "hifi:openEditDialog", { dialog });
    }, []);

    // 以选区为作用域的动作（提取/套用颤音、另存为音高参考、导出 MIDI）整块在
    // `usePianoRollSelectionActions` 里（见该文件头）。调用点留在原位：这几个回调的
    // 引用身份决定 `vibratoApplyTarget` 是否稳定。
    const { vibratoApplyTarget, handleSaveAsPitchRef, handleExportMidiFromEditor } =
        usePianoRollSelectionActions({
            currentParamRange,
            dispatch,
            editParam,
            handleEditOp,
            paramView,
            rootTrackId,
            s,
            selectAllParamRange,
            selectionRef,
            setPitchMidiExportDraft,
            t,
        });

    // Pitch Snap 设置弹窗状态
    const [pitchSnapOpen, setPitchSnapOpen] = useState(false);

    /**
     * 块层是否绘制：唯一派生点是 isParamBlockLayerVisible；面板要的是「现在画不画」。
     *
     * 【必须与参数线同生共死】块是参数线的附属产物。`pitchEnabled` 现在表示
     * 「当前参数线是否允许展示」（覆盖 Compose 门禁的共振峰/气声/张力等，
     * 不再只针对音高），作为第三根轴传进同一个派生函数 —— 当前参数线不画
     * （例如 Compose 关闭时的音高/共振峰），即使处于块选择模式或开了常显，
     * 块层也必须为空。
     */
    const alwaysShowParamBlocks = s.alwaysShowParamBlocks;
    const paramBlocksLayerVisible = isParamBlockLayerVisible({
        alwaysShowParamBlocks,
        toolMode: s.toolMode,
        selectToolMode: s.selectToolMode,
        paramLineVisible: pitchEnabled,
    });
    useLayoutEffect(() => {
        kernelDataRef.current.paramBlocksVisible = paramBlocksLayerVisible;
        hostRef.current?.invalidate();
    }, [hostRef, kernelDataRef, paramBlocksLayerVisible]);
    /**
     * 显式打破 `paramBlockSpec` 的 memo 缓存。
     *
     * 拖拽快照是 ref：开始拖动写入、松手清空，二者都不会让 memo 重算。
     * 若某次渲染恰好缓存了“快照存在”的无手柄几何，清空 ref 后必须换一个
     * 依赖值才能回到正常派生。
     */
    const [paramBlockStructureTick, setParamBlockStructureTick] = useState(0);
    const bumpParamBlockStructure = useCallback(() => {
        setParamBlockStructureTick((value) => value + 1);
    }, []);
    const {
        state: paramBlockState,
        stateRef: paramBlockStateRef,
        setState: setParamBlockState,
    } = useParamBlockState(EMPTY_PARAM_BLOCK_STATE);
    /** Explicit history jumps only; self commits advance history depth too. */
    const [paramBlockExternalHistoryToken, setParamBlockExternalHistoryToken] = useState(0);
    /** Incremented after every successful parameter-block commit. */
    useEffect(() => {
        const onHistoryJump = () => setParamBlockExternalHistoryToken((value) => value + 1);
        window.addEventListener(HISTORY_JUMP_EVENT, onHistoryJump);
        return () => window.removeEventListener(HISTORY_JUMP_EVENT, onHistoryJump);
    }, []);
    /*
     * 【几何只有一个权威】块视图是 `(clips, editSet, framePeriodMs)` 的纯函数。
     *
     * 它**不落状态**：落下来就有两个写入者（本地合成与后端回读），而回读在手势
     * 期间拿到的是旧几何 —— 屏幕上的块于是逐帧来回跳，切分 / 伸缩也读到过期边界
     * （"切分点离边缘太近"）。派生值只该被现算。
     */
    const paramBlockSourceClipsLive = useMemo(
        () => paramBlockClips.map(toParamBlockSourceClip),
        [paramBlockClips],
    );
    /*
     * 【手势期间冻结块几何】块是参数线的分段，两者必须同源。而手势期间 clip 只做
     * Redux 乐观更新、参数线要等落库才重取 —— 不冻结就会出现"块跟着 Clip 走、
     * 线原地不动"（块从曲线上滑走）。
     *
     * 快照来自 interaction.clipGeometryPreview：它在**任何乐观写入之前**建立，
     * 并经 detachBridge 复制到独立窗口；松手后由 end action 统一清空，块层在
     * 下一帧跟上权威几何 —— 与 Clip 图层换新同步，只有一次跳变。
     */
    const frozenGestureClips = useAppSelector(selectClipGeometryPreviewClips);
    useEffect(() => {
        // 块层换了一份几何 ⇒ 必须重绘（宿主不会因为状态变化自己提交帧）。
        invalidate();
    }, [frozenGestureClips, invalidate]);
    const paramBlockSourceClips = useMemo(
        () => resolveParamBlockGeometryClips(paramBlockSourceClipsLive, frozenGestureClips),
        [paramBlockSourceClipsLive, frozenGestureClips],
    );
    const paramBlockView = useMemo<ParamBlockView | null>(
        () =>
            rootTrackId === null
                ? null
                : composeParamBlockView(
                      rootTrackId,
                      paramBlockSourceClips,
                      paramBlockState.editSet,
                      paramBlockState.framePeriodMs,
                  ),
        [
            rootTrackId,
            paramBlockSourceClips,
            paramBlockState.editSet,
            paramBlockState.framePeriodMs,
        ],
    );
    const paramBlockViewRef = useRef<ParamBlockView | null>(paramBlockView);
    useLayoutEffect(() => {
        paramBlockViewRef.current = paramBlockView;
    }, [paramBlockView]);
    const paramBlockEpoch = useMemo<ParamBlockEpoch>(
        () => ({
            rootTrackId,
            param: editParam,
            layoutKey: paramBlockView?.layoutKey ?? null,
            /*
             * 结构令牌取代 revision：revision 前端是内容代次、后端是 CAS 代次，
             * 不可比；而预览只关心「块的形状有没有被第三方改过」。
             */
            structureToken: paramBlockStructureToken(paramBlockState.editSet),
            externalHistoryToken: `${rootTrackId ?? ""}:${paramBlockExternalHistoryToken}`,
            framePeriodMs: paramBlockState.framePeriodMs,
        }),
        [
            rootTrackId,
            editParam,
            paramBlockView?.layoutKey,
            paramBlockState.editSet,
            paramBlockState.framePeriodMs,
            paramBlockExternalHistoryToken,
        ],
    );
    const paramBlockEpochRef = useLatestRef(paramBlockEpoch);
    /** Clip snapshot used by editing functions to split/merge source spans. */
    const paramBlockSourceClipsRef = useRef(paramBlockSourceClips);
    useLayoutEffect(() => {
        paramBlockSourceClipsRef.current = paramBlockSourceClips;
    }, [paramBlockSourceClips]);
    /** Recompose from the live edit set, never a stale view ref. */
    const composeParamBlockViewNow = useCallback((): ParamBlockView | null => {
        if (rootTrackId === null) return null;
        const state = paramBlockStateRef.current;
        return composeParamBlockView(
            rootTrackId,
            paramBlockSourceClipsRef.current,
            state.editSet,
            state.framePeriodMs,
        );
    }, [paramBlockSourceClipsRef, paramBlockStateRef, rootTrackId]);

    /** Logical ids fully covered by the current selection, from live geometry. */
    const selectedParamBlockIdsNow = useCallback((): string[] => {
        const view = composeParamBlockViewNow();
        if (view === null) return [];
        return paramBlockIdsInSelection(
            view.blocks.map((block) => ({
                id: block.id,
                ...(block.userBlockId === undefined ? {} : { userBlockId: block.userBlockId }),
                startFrame: block.startFrame,
                endFrameExclusive: block.endFrameExclusive,
            })),
            selectionRef.current,
        );
    }, [composeParamBlockViewNow, selectionRef]);

    /*
     * 块选择不是第二份状态：selectedParamBlockIds 由 selectionUi 在块层投影派生。
     */
    /*
     * 块的纵向几何与拖动位移都在宿主里按实时值域计算；这里不再保留
     * “视口版本号 / 拖动位移”两份 React 状态，避免出现视觉与命中各自刷新。
     */
    /*
     * 【没有 warning 通道】块动作的前置条件（选了几个、是不是编组块、有没有
     * 可还原的区间）都是**瞬时状态**：菜单已经置灰，用户再点一下就变。为它们
     * 弹一条要读三秒的提示，等于把"当前选择还不满足条件"说成了一次错误。
     * 只有真正的失败 —— 后端拒绝、IPC 异常 —— 才进状态栏，且必须是
     * `tone: "danger"` + 后端原文 tooltip（见下方的 `publishParamBlockFeedback`）。
     */
    const [paramBlockContextMenu, setParamBlockContextMenu] = useState<{
        x: number;
        y: number;
    } | null>(null);
    /*
     * 【一个根只有一个权威】根切换后，旧根的 editSet / 选择 / 删除快照绝不能
     * 进入新根。持久化钩子的 ready 判据是 rootTrackId + state.rootTrackId，
     * 因此这里必须同步清空 state；否则第一次按 S 会把 A 根的编辑集提交到 B 根。
     *
     * projectEpoch 目前没有独立字段：打开工程时根轨道几乎总会变化；若未来加入
     * 工程代次，把它拼进 authorityKey 即可，不影响其余逻辑。
     */
    const rootTrackIdRef = useLatestRef(rootTrackId);
    const paramBlockAuthorityKey = rootTrackId ?? "";
    const lastParamBlockAuthorityRef = useRef(paramBlockAuthorityKey);
    useEffect(() => {
        // 外部布局 / 历史变化后，右键菜单里的旧块快照已不再可信。
        setParamBlockContextMenu(null);
    }, [
        paramBlockEpoch.layoutKey,
        paramBlockEpoch.externalHistoryToken,
        paramBlockEpoch.rootTrackId,
    ]);
    useEffect(() => {
        // Any external epoch change must not leave a guide from the old view.
        clearParamBlockSnapHighlight();
    }, [
        paramBlockEpoch.layoutKey,
        paramBlockEpoch.externalHistoryToken,
        paramBlockEpoch.rootTrackId,
    ]);
    useEffect(() => {
        // Undo/redo can invalidate a live preview even when no drag snapshot
        // exists anymore. Clear the override as well as the interaction curve.
        clearLiveEditOverride();
        paramBlockInteractionCurveRef.current = null;
        if (
            liveEditActiveRef.current &&
            paramBlockDragActivityRef.current.pointerGestureToken === null &&
            paramBlockDragActivityRef.current.pendingCommits === 0 &&
            paramBlockDragCommitRef.current === null
        ) {
            liveEditActiveRef.current = false;
        }
    }, [
        paramBlockExternalHistoryToken,
        clearLiveEditOverride,
        liveEditActiveRef,
        paramBlockDragCommitRef,
        paramBlockInteractionCurveRef,
        paramBlockDragActivityRef,
    ]);
    useEffect(() => {
        const clear = () => clearParamBlockSnapHighlight();
        const onVisibility = () => {
            if (document.visibilityState === "hidden") clear();
        };
        window.addEventListener("blur", clear);
        document.addEventListener("visibilitychange", onVisibility);
        return () => {
            window.removeEventListener("blur", clear);
            document.removeEventListener("visibilitychange", onVisibility);
        };
    }, []);
    /**
     * The only writer for parameter-block selection.
     *
     * Keeping selectionRef and selectionUi in one function removes the window
     * where a command reads the ref while the UI still shows the old range (or
     * vice versa). It also keeps session.paramSelectionActive in sync for
     * immediate Ctrl+C / Ctrl+X after a block click.
     */
    const setParamBlockSelection = useCallback(
        (next: ParamSelection | null) => {
            selectionRef.current = next;
            setSelectionUi(next);
            dispatch(setParamSelectionActive(next !== null));
            invalidate();
        },
        [dispatch, invalidate, selectionRef, setSelectionUi],
    );
    useEffect(() => {
        if (lastParamBlockAuthorityRef.current === paramBlockAuthorityKey) return;
        lastParamBlockAuthorityRef.current = paramBlockAuthorityKey;
        setParamBlockState(EMPTY_PARAM_BLOCK_STATE);
        paramBlockVisualTransactionRef.current = null;
        paramBlockResizeRef.current = null;
        paramBlockAnchorRef.current = null;
        setParamBlockSelection(null);
        setParamBlockContextMenu(null);
    }, [
        paramBlockAnchorRef,
        paramBlockAuthorityKey,
        paramBlockResizeRef,
        paramBlockVisualTransactionRef,
        setParamBlockSelection,
        setParamBlockState,
    ]);
    const clearParamBlockSelection = useCallback(() => {
        paramBlockAnchorRef.current = null;
        setParamBlockSelection(null);
        setParamBlockContextMenu(null);
    }, [paramBlockAnchorRef, setParamBlockSelection]);
    const previousBlockToolActiveRef = useRef(paramBlockToolActive);
    useEffect(() => {
        if (previousBlockToolActiveRef.current === paramBlockToolActive) return;
        previousBlockToolActiveRef.current = paramBlockToolActive;
        setParamBlockContextMenu(null);
        /*
         * 选区属于参数编辑器，不随工具切换消失。进入参数块选择模式时把自由选区
         * 规整到被碰到的逻辑块；离开只关闭块菜单，块高亮由工具门控隐藏。
         */
        if (paramBlockToolActive) {
            const next = expandParamBlockSelection(
                paramBlockViewRef.current?.blocks ?? [],
                selectionRef.current,
            );
            if (next.length > 0) {
                setParamBlockSelection(next);
            }
        }
        invalidate();
    }, [invalidate, paramBlockToolActive, selectionRef, setParamBlockSelection]);
    const toggleAlwaysShowParamBlocks = useCallback(() => {
        dispatch(toggleAlwaysShowParamBlocksAction());
        void dispatch(persistUiSettings());
    }, [dispatch]);
    /** Per-session auto-analysis attempts; manual refresh is never blocked. */
    const autoAnalysisAttemptsRef = useRef<Set<string>>(new Set());
    /** 上一轮"有音节区间"的 Clip 集合；用于发现分析结果被意外清空。 */
    const analyzedClipIdsRef = useRef<Set<string>>(new Set());
    const autoAnalysisQueueRef = useRef(createSyllableAnalysisQueue());
    const autoAnalysisRootRef = useRef<string | null>(null);
    useEffect(() => {
        autoAnalysisRootRef.current = paramBlocksLayerVisible && pitchEnabled ? rootTrackId : null;
        return () => {
            if (autoAnalysisRootRef.current !== null) publishBlockAnalysisProgress(null);
            autoAnalysisRootRef.current = null;
        };
    }, [paramBlocksLayerVisible, pitchEnabled, rootTrackId]);
    /*
     * 层关闭 / 切根 = 取消在飞分析。
     *
     * 【为什么不能只靠"下一次不再发"】GAME 是注意力图推理，一次可能跑十几秒；
     * 用户关掉块层之后，后台还在为一条看不见的 Clip 烧 GPU，而这期间任何新
     * 编辑都要排在它后面。取消让"关掉"真的是关掉。
     */
    useEffect(() => {
        return () => {
            void timelineApi.cancelClipSyllableAnalysis();
        };
    }, [paramBlocksLayerVisible, rootTrackId]);
    /** Geometry/window changes create a fresh request key; stale results stay visible. */
    useEffect(() => {
        const current = new Set(paramBlockSyllableSpans.keys());
        for (const clipId of analyzedClipIdsRef.current) {
            if (!current.has(clipId)) autoAnalysisAttemptsRef.current.delete(clipId);
        }
        analyzedClipIdsRef.current = current;
    }, [paramBlockSyllableSpans]);
    /**
     * 历史位置镜像。块编辑的 persist 写入会打后端撤销点，但 React 的
     * `paramBlockState` 不会自动回读；只在历史深度变化时 reload，避免普通
     * 重渲染或拖动中的每次进度提交都发一轮 IPC。
     */
    const blockPersistence = useParamBlockPersistence({
        rootTrackId,
        // 块层在画 = 块选择模式或常显设置开着；两者都由 isParamBlockLayerVisible 派生。
        enabled: paramBlocksLayerVisible,
        onCommitted: () => {
            dispatch(markProjectEdited());
        },
        /*
         * 只跟历史位置走。clip 几何不进这个键：块视图是派生的，clip 一变就
         * 自动跟上；把它拼进来会让一次 Clip 拖动每帧发一轮回读，而那时的回包
         * 带的是旧几何 —— 闪烁就是这么来的。
         */
        historyKey: `${s.historyUndoDepth}:${s.historyRedoDepth}`,
        state: paramBlockState,
        setState: setParamBlockState,
        /* 写入失败按**类别**反馈：rejected / conflict / transport / silent。 */
        onWriteError: (failure, error) => {
            publishParamBlockWriteFailure({ failure, error, tf });
        },
        /*
         * 【只挡参数块手势】deferral 的唯一职责是保护**正在进行中的本地编辑集**
         * ——块拖动 / 过渡手柄逐帧改它，回包此刻落地会把预览打断。
         *
         * 时间轴内核手势（移动 / 裁剪 / Slip / 淡化 / 增益）**不算**：它不改编辑集，
         * 而几何早已是派生值（回包不携带几何，也就无从"带回旧几何"）。反过来把
         * 它挡掉是有害的 —— 撤销之后、手势仍在进行时权威编辑集回不来，镜像留在
         * 旧代次，下一次块编辑必定被 CAS 拒绝（"点了没反应"）。
         */
        deferReadback: () =>
            paramBlockDragActivityRef.current.pointerGestureToken !== null ||
            paramBlockDragActivityRef.current.pendingCommits > 0,
    });

    return {
        alwaysShowParamBlocks,
        autoAnalysisAttemptsRef,
        autoAnalysisQueueRef,
        autoAnalysisRootRef,
        blockPersistence,
        bumpParamBlockStructure,
        clearParamBlockSelection,
        clearStaleBlockCentersAfterParamEdit,
        composeParamBlockViewNow,
        handleEditOp,
        handleExportMidiFromEditor,
        handleSaveAsPitchRef,
        openEditDialog,
        paramBlockContextMenu,
        paramBlockEpoch,
        paramBlockEpochRef,
        paramBlockSourceClipsRef,
        paramBlockState,
        paramBlockStateRef,
        paramBlockStructureTick,
        paramBlockView,
        paramBlockViewRef,
        paramBlocksLayerVisible,
        pitchSnapOpen,
        rootTrackIdRef,
        selectAllParamRange,
        selectedParamBlockIdsNow,
        setParamBlockContextMenu,
        setParamBlockSelection,
        setParamBlockState,
        setPitchSnapOpen,
        toggleAlwaysShowParamBlocks,
        vibratoApplyTarget,
    };
}

export type ParamBlockStateModelResult = ReturnType<typeof useParamBlockStateModel>;
