/**
 * Param-block editing section of the piano-roll model: transition persistence,
 * visual preview invalidation, blocks with values, selection sets, colors and block drag.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import { applyClipSyllableAnalysis } from "../../../../../features/session/sessionActions";
import { timelineApi } from "../../../../../services/api";
import {
    firstBinding,
    isModifierActive,
    isNoneBinding,
} from "../../../../../features/keybindings/keybindingsSlice";
import { paramBlockIdsInSelection } from "../../paramBlockSelection";
import {
    paramBlockStaleAnalysisCandidates,
    shouldRetrySyllableAnalysis,
} from "../../paramBlockAnalysisCandidate";
import { reportParamBlockWriteFailure } from "../paramBlockFailureReporting";
import { logicalBlockId } from "../../paramBlockTypes";
import { useParamBlockTransitionPersistence } from "../useParamBlockTransitionPersistence";
import { normalizeCssColor } from "../../colors";
import { parseRgbaColor } from "../../../timeline/runtime/timelineClipGlRenderer";
import {
    materializeParamBlocks,
    logicalBlockKey,
    type ParamBlock,
    type ParamBlockState,
} from "../../paramBlocks";
import { resolveParamBlockPanelValues } from "../../paramBlockFrame";
import {
    buildParamBlockRenderSpec,
    type ParamBlockRenderBlock,
    type ParamBlockSpecColors,
} from "../../paramBlockRenderSpec";
import {
    adoptParamBlockVisualStructureAfterEdits,
    isParamBlockVisualEpochCurrent,
    sameParamBlockEpochLayout,
    type ParamBlockVisualTransactionKind,
} from "../../paramBlockVisualTransaction";
import {
    beginParamBlockDrag,
    type ParamBlockDragStart,
    type ParamBlockDragSnapshot,
} from "../../paramBlockDrag";
import { publishBlockAnalysisProgress } from "../../blockAnalysisProgress";
import {
    clearParamBlockSnapHighlight,
    resolveParamBlockPitchSnapDelta,
} from "../../paramBlockSnap";
import { publishParamBlockFeedback } from "../../paramBlockFeedback";
import type { PianoRollParamBlockSpec } from "../../kernel/host/pianoRollKernelData";
import { EMPTY_BLOCK_ID_SET } from "../panelSessionSubscription";
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";
import type { PianoRollViewportStateResult } from "./usePianoRollViewportState";
import type { PianoRollCurveStateResult } from "./usePianoRollCurveState";
import type {
    ParamBlockCachedValue,
    PianoRollInteractionStateResult,
} from "./usePianoRollInteractionState";
import type { ParamBlockStateModelResult } from "./useParamBlockStateModel";

/**
 * "没有块"的**同一份**空数组。
 *
 * 【为什么不能每次 `[]`】面板块会进若干 `useMemo` / `useLayoutEffect` 的依赖。
 * 每次给一个新数组，等于每次都说"块变了" —— 块层关闭时那条链会永久自激。
 */
const NO_PARAM_BLOCKS: ParamBlock[] = [];

export function useParamBlockEditingModel(
    core: PianoRollCoreStateResult,
    viewport: PianoRollViewportStateResult,
    curves: PianoRollCurveStateResult,
    interaction: PianoRollInteractionStateResult,
    blockState: ParamBlockStateModelResult,
) {
    const {
        dispatch,
        editParam,
        effectiveProjectScale,
        hostRef,
        invalidate,
        mergedKeybindings,
        paramBlockToolActive,
        projectScaleAtSec,
        s,
        tf,
        themeMode,
    } = core;
    const {
        currentParamDefaultValue,
        getParamValueBoundsForScrollbar,
        paramBlockInteractionCurveRef,
        pitchEnabled,
        rootTrackId,
        valueToY,
    } = viewport;
    const {
        applyDenseToLiveEdit,
        bumpRefreshToken,
        clearLiveEditOverride,
        getAuthorityWatermark,
        liveEditActiveRef,
        onParamCommitSucceeded,
        paramAuthoritySnapshot,
        paramBlockClips,
        paramBlockSyllableSpans,
        paramView,
        paramViewRef,
        requestWaveformRepaint,
        resetLiveEditPreview,
        selectionUi,
        setParamView,
    } = curves;
    const {
        invalidateParamBlockSpec,
        paramBlockActiveGestureTokenRef,
        paramBlockAnchorRef,
        paramBlockCreateCommitRef,
        paramBlockCreateReleaseRafRef,
        paramBlockDragActivityRef,
        paramBlockDragCommitRef,
        paramBlockDragCommitReleaseRafRef,
        paramBlockDragSnapshotRef,
        paramBlockGestureSerialRef,
        paramBlockResizeRef,
        paramBlockSpecForDragSnapshotRef,
        paramBlockValueCacheKeyRef,
        paramBlockValueCacheRef,
        paramBlockVisualTransactionRef,
        publishParamValuePreview,
    } = interaction;
    const {
        autoAnalysisAttemptsRef,
        autoAnalysisQueueRef,
        autoAnalysisRootRef,
        blockPersistence,
        bumpParamBlockStructure,
        paramBlockEpoch,
        paramBlockEpochRef,
        paramBlockSourceClipsRef,
        paramBlockState,
        paramBlockStateRef,
        paramBlockView,
        paramBlockViewRef,
        paramBlocksLayerVisible,
        setParamBlockState,
    } = blockState;
    /*
     * 过渡提交拆在专用 hook 里：布局、曲线补丁、权威 watermark 与视觉预览
     * 归属必须一起处理，集中在一处避免再次漏传 authority。
     */
    const { persistBlockTransition, persistPitchTransitionCurve } =
        useParamBlockTransitionPersistence({
            rootTrackId,
            editParam,
            blockPersistence,
            paramBlockStateRef,
            paramBlockViewRef,
            paramBlockSourceClipsRef,
            paramViewRef,
            setParamBlockState,
            setParamView,
            onParamCommitSucceeded,
            bumpRefreshToken,
            invalidate,
            stampCurveCommit: ({ segments, authority }) => {
                const tx = paramBlockVisualTransactionRef.current;
                if (tx === null) return;
                tx.curveRevisionAtStart = authority?.expectedCurveRevision;
                // 回包里的新代次由 stampCurveCommitted 在提交成功后补上。
                tx.curveRevisionCommitted = undefined;
                tx.authorityRequestSeqAtCommit = getAuthorityWatermark().issuedRequestSeq;
                tx.committedSegments = segments;
            },
            stampCurveCommitted: (curveRevision) => {
                const tx = paramBlockVisualTransactionRef.current;
                if (tx === null) return;
                tx.curveRevisionCommitted = curveRevision;
            },
            onLocalStructureCommitted: (edits) => {
                paramBlockVisualTransactionRef.current = adoptParamBlockVisualStructureAfterEdits(
                    paramBlockVisualTransactionRef.current,
                    edits,
                );
            },
        });

    /**
     * The one exit door for every visual preview.
     *
     * Structural commands, history jumps, layout changes and handoff timeouts
     * all come through here. Clearing all refs together is deliberate: a
     * surviving interaction curve outranks `paramView` forever after this point.
     */
    const invalidateParamBlockVisualPreviews = useCallback(
        (reason: "structure" | "history" | "layout" | "timeout" | "error") => {
            const activity = paramBlockDragActivityRef.current;
            const hadVisual =
                paramBlockVisualTransactionRef.current !== null ||
                paramBlockResizeRef.current !== null ||
                paramBlockCreateCommitRef.current !== null ||
                paramBlockDragSnapshotRef.current !== null ||
                paramBlockDragCommitRef.current !== null ||
                paramBlockInteractionCurveRef.current !== null ||
                paramBlockActiveGestureTokenRef.current !== null;
            paramBlockVisualTransactionRef.current = null;
            paramBlockResizeRef.current = null;
            paramBlockCreateCommitRef.current = null;
            paramBlockDragSnapshotRef.current = null;
            paramBlockDragCommitRef.current = null;
            paramBlockInteractionCurveRef.current = null;
            paramBlockActiveGestureTokenRef.current = null;
            activity.pointerGestureToken = null;
            if (paramBlockCreateReleaseRafRef.current !== null) {
                cancelAnimationFrame(paramBlockCreateReleaseRafRef.current);
                paramBlockCreateReleaseRafRef.current = null;
            }
            if (paramBlockDragCommitReleaseRafRef.current !== null) {
                cancelAnimationFrame(paramBlockDragCommitReleaseRafRef.current);
                paramBlockDragCommitReleaseRafRef.current = null;
            }
            if (liveEditActiveRef) {
                liveEditActiveRef.current = activity.pendingCommits > 0;
            }
            clearLiveEditOverride();
            const pvNow = paramViewRef.current;
            if (pvNow !== null) resetLiveEditPreview(pvNow);
            clearParamBlockSnapHighlight();
            if (hadVisual) bumpParamBlockStructure();
            invalidate();
            void reason;
        },
        [
            bumpParamBlockStructure,
            clearLiveEditOverride,
            invalidate,
            liveEditActiveRef,
            paramBlockActiveGestureTokenRef,
            paramBlockCreateCommitRef,
            paramBlockCreateReleaseRafRef,
            paramBlockDragActivityRef,
            paramBlockDragCommitRef,
            paramBlockDragCommitReleaseRafRef,
            paramBlockDragSnapshotRef,
            paramBlockInteractionCurveRef,
            paramBlockResizeRef,
            paramBlockVisualTransactionRef,
            paramViewRef,
            resetLiveEditPreview,
        ],
    );

    /*
     * 外部 epoch 变化（Clip 编辑 / 撤销 / 根切换 / 参数窗口变化）必须在绘制前
     * 撤下所有视觉事务。清理放在 layout effect（早于 paint），所以不会先闪一帧。
     */
    useLayoutEffect(() => {
        const tx = paramBlockVisualTransactionRef.current;
        const txMismatch =
            tx !== null &&
            !isParamBlockVisualEpochCurrent({
                epoch: tx.epoch,
                current: paramBlockEpoch,
            });
        const dragSnapshot = paramBlockDragSnapshotRef.current;
        const dragMismatch =
            dragSnapshot !== null &&
            !isParamBlockVisualEpochCurrent({
                epoch: dragSnapshot.epoch,
                current: paramBlockEpoch,
            });
        const resizing = paramBlockResizeRef.current;
        const resizeMismatch =
            resizing?.epoch !== undefined &&
            !isParamBlockVisualEpochCurrent({
                epoch: resizing.epoch,
                current: paramBlockEpoch,
            });
        if (!txMismatch && !dragMismatch && !resizeMismatch) return;
        invalidateParamBlockVisualPreviews("layout");
    }, [
        invalidateParamBlockVisualPreviews,
        paramBlockDragSnapshotRef,
        paramBlockEpoch,
        paramBlockResizeRef,
        paramBlockVisualTransactionRef,
    ]);
    /*
     * 持久化合并不在组件状态里：从工程参数读取，写入时走带撤销点的命令。
     * 只在根轨道切换 / 历史推进时刷新；拖动块本身不触发网络请求。
     */
    useEffect(() => {
        if (!rootTrackId) return;
        /*
         * 自动音节分析只在「块层真的在画」时跑：块是参数线上按音节切出来的段，
         * 没有分析结果就没有块。图层可见 = 常显设置开着，或当前就是块选择模式。
         * 分析会跑模型推理，所以这是「常开图层」唯一的代价 —— 也是它默认关闭的理由。
         */
        const blocksEnabled = paramBlocksLayerVisible && blockPersistence.ready;
        /*
         * 这里不再维护 `cancelled`：分析请求一旦发出，后端会落盘结果。
         * 若在依赖变化 / 卸载时直接丢弃 Promise，下一次挂载读到的旧快照会
         * 永远把这条 Clip 判为“未分析”。结果始终参与刷新；只以本地编辑代次
         * 防止覆盖用户刚提交的块编辑。
         */
        /*
         * 只分析**当前根轨道组**内的音频 Clip。`s.clips` 是整个工程；
         * 用它兜底会让未开启 Compose 的其它轨道提前跑 GAME。根轨道也不
         * 携带 Compose 时直接不分析：块是音高编辑的一部分，不能为一个
         * 不参与合成的轨道凭空消耗模型推理。
         */
        const { clips: audioClips, keysByClipId: staleKeys } = paramBlockStaleAnalysisCandidates({
            clips: blocksEnabled && pitchEnabled ? paramBlockClips : [],
            rootTrackId,
            framePeriodMs: paramBlockView?.framePeriodMs ?? 5,
            attemptedKeys: autoAnalysisAttemptsRef.current,
        });
        for (const key of staleKeys.values()) autoAnalysisAttemptsRef.current.add(key);
        if (audioClips.length === 0) return;
        void autoAnalysisQueueRef.current
            .runBatch({
                clips: audioClips,
                shouldStart: () => autoAnalysisRootRef.current === rootTrackId,
                onSkipped: (clip) => {
                    const key = staleKeys.get(clip.id);
                    if (key !== undefined) autoAnalysisAttemptsRef.current.delete(key);
                },
                onStart: (clips) =>
                    publishBlockAnalysisProgress({
                        active: true,
                        clipId: "",
                        clipName: "",
                        progress: 0,
                        stage: "queued",
                        algorithm: "game",
                        message: null,
                        completedClips: 0,
                        totalClips: clips.length,
                    }),
                analyze: async (clips) => {
                    const results = await timelineApi.analyzeClipSyllablesBatch(
                        clips.map((clip) => clip.id),
                    );
                    const clipsById = new Map(clips.map((clip) => [clip.id, clip]));
                    for (const result of results) {
                        const clip = clipsById.get(result.clipId);
                        if (clip === undefined) continue;
                        dispatch(
                            applyClipSyllableAnalysis({
                                ...result,
                                sourcePath: clip.sourcePath,
                            }),
                        );
                        // 几何是派生的：分析回填只要重读一次编辑集，块就会自己长出来。
                        if (result.rootTrackId) blockPersistence.receive(result.rootTrackId);
                    }
                    return results;
                },
            })
            .then((results) => {
                if (autoAnalysisRootRef.current === rootTrackId) publishBlockAnalysisProgress(null);
                for (const result of results) {
                    // 【只有真失败才清“已尝试”标记】`analyzed:false` 且无 `error` 是
                    // 一次**成功**的空分析（这个窗口里没有浊音音符）——它的请求键
                    // 没变，立刻重试只会拿到同一个空结果，于是无限重放（现场：52
                    // 条里 39 条空转 9 分钟，状态栏一直停在「音符块分析」）。
                    // 带 error 的才是失败（取消 / 身份过期 / 模型不可用），值得重试。
                    if (shouldRetrySyllableAnalysis(result)) {
                        const key = staleKeys.get(result.clipId);
                        if (key !== undefined) autoAnalysisAttemptsRef.current.delete(key);
                    }
                }
            });
        // eslint-disable-next-line react-hooks/exhaustive-deps -- blockPersistence 是稳定 facade；依赖其具体方法。
    }, [
        bumpRefreshToken,
        dispatch,
        paramBlockClips,
        paramBlockSyllableSpans,
        paramBlocksLayerVisible,
        pitchEnabled,
        rootTrackId,
        s.paramsEpoch,
        blockPersistence.ready,
        blockPersistence.receive,
    ]);
    const requireBlockPersistenceReady = useCallback((): boolean => {
        if (blockPersistence.ready) return true;
        publishParamBlockFeedback({
            text: tf("status_param_block_not_ready"),
            tone: "warning",
            holdMs: 5000,
        });
        return false;
    }, [blockPersistence.ready, tf]);
    const persistParamBlockEdits = useCallback(
        (state: ParamBlockState) => {
            void blockPersistence.persist(state);
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps -- blockPersistence 是稳定 facade；只读其 persist 方法。
        [blockPersistence.persist],
    );
    /*
     * 【块层没在画时，块的面板管线**不跑**】
     *
     * 这是本文件里唯一一处"按可见性裁剪工作量"的地方，而它必须存在：块层的
     * 物化与取值是 O(块数) 的，一条 115 s / 4000 枚音符的 MIDI Take 就是 4000 个
     * 块 —— 而默认设置下块层**根本不可见**（`alwaysShowParamBlocks` 缺省 false，
     * 块选择子模式也没进）。也就是说用户在时间轴上按住 Alt 做 Slip 时，参数编辑器
     * 每帧都在为一张不存在的图算 4000 个块的值。
     *
     * 判据与绘制判据**同一个**（`isParamBlockLayerVisible`）：能看见块 ⇔ 需要块的
     * 值。合成（`composeParamBlockView`）不在这里裁剪 —— 它是块层的几何真值，
     * `curveOwned`、布局键与编辑命令都要读它；被裁剪的只是"把几何翻成画布值"
     * 这一步。
     */
    /** Panel blocks = derived view + current parameter curve. */
    const paramBlocksForPanel = useMemo(
        () =>
            paramBlocksLayerVisible
                ? materializeParamBlocks({ rootTrackId: rootTrackId ?? "", view: paramBlockView })
                : NO_PARAM_BLOCKS,
        [paramBlocksLayerVisible, rootTrackId, paramBlockView],
    );
    const paramBlocksForPanelRef =
        useRef<ReturnType<typeof materializeParamBlocks>>(paramBlocksForPanel);
    useLayoutEffect(() => {
        paramBlocksForPanelRef.current = paramBlocksForPanel;
    }, [paramBlocksForPanel]);
    const paramBlocksWithValues = useMemo(() => {
        if (!paramBlocksLayerVisible) return NO_PARAM_BLOCKS;
        const cacheKey = `${rootTrackId ?? ""}|${editParam}`;
        const previousValues =
            paramBlockValueCacheKeyRef.current === cacheKey
                ? paramBlockValueCacheRef.current
                : undefined;
        // Fallbacks are display-only; never borrow the viewport midpoint.
        return resolveParamBlockPanelValues({
            blocks: paramBlocksForPanel,
            param: editParam,
            paramView,
            fallbackValue: 0,
            previousValues,
            allowFallback: false,
            currentParamDefaultValue,
        });
    }, [
        currentParamDefaultValue,
        editParam,
        paramBlockValueCacheKeyRef,
        paramBlockValueCacheRef,
        paramBlocksForPanel,
        paramBlocksLayerVisible,
        paramView,
        rootTrackId,
    ]);
    useLayoutEffect(() => {
        /*
         * 块层没在画时**不动**这份缓存：它在 Slip 期间是块高的唯一连续性来源，
         * 而"看不见"不等于"值作废"。清空会让下次打开块层时整片块闪一帧。
         */
        if (!paramBlocksLayerVisible) return;
        const cacheKey = `${rootTrackId ?? ""}|${editParam}`;
        const currentIds = new Set(paramBlocksForPanel.map((block) => logicalBlockKey(block)));
        const next = new Map<string, ParamBlockCachedValue>();
        if (paramBlockValueCacheKeyRef.current === cacheKey) {
            for (const [id, cached] of paramBlockValueCacheRef.current) {
                if (currentIds.has(id) && Number.isFinite(cached.value)) {
                    next.set(id, cached);
                }
            }
        }
        for (const block of paramBlocksWithValues) {
            if (
                currentIds.has(block.id) &&
                block.averageValue !== null &&
                Number.isFinite(block.averageValue)
            ) {
                next.set(logicalBlockKey(block), {
                    value: block.averageValue,
                    startSec: block.startSec,
                    endSec: block.endSec,
                });
            }
        }
        paramBlockValueCacheKeyRef.current = cacheKey;
        paramBlockValueCacheRef.current = next;
    }, [
        editParam,
        paramBlockValueCacheKeyRef,
        paramBlockValueCacheRef,
        paramBlocksForPanel,
        paramBlocksLayerVisible,
        paramBlocksWithValues,
        rootTrackId,
    ]);
    const paramBlocksWithValuesRef = useRef(paramBlocksWithValues);
    useLayoutEffect(() => {
        paramBlocksWithValuesRef.current = paramBlocksWithValues;
    }, [paramBlocksWithValues]);
    /** 块选区 = 参数选区在块层的投影；多 run 逻辑块的全部片段都参与。 */
    const selectionFrameBlocks = useMemo(() => {
        /*
         * 视图的帧周期才是当前渲染 / 命中使用的周期；用 state 的周期会在
         * 视图切换后的一个提交间隙里把选区投影偏一帧。回退到 state 只覆盖
         * 首次尚未合成视图的启动帧。
         */
        const framePeriodMs = paramBlockView?.framePeriodMs ?? paramBlockState.framePeriodMs;
        return paramBlocksWithValues.map((block) => ({
            id: block.id,
            ...(block.userBlockId === undefined ? {} : { userBlockId: block.userBlockId }),
            startFrame: Math.round((block.startSec * 1000) / Math.max(0.1, framePeriodMs)),
            endFrameExclusive: Math.round((block.endSec * 1000) / Math.max(0.1, framePeriodMs)),
        }));
    }, [paramBlocksWithValues, paramBlockState.framePeriodMs, paramBlockView?.framePeriodMs]);
    const selectedParamBlockIds = useMemo(
        () =>
            paramBlockToolActive ? paramBlockIdsInSelection(selectionFrameBlocks, selectionUi) : [],
        [paramBlockToolActive, selectionFrameBlocks, selectionUi],
    );
    useEffect(() => {
        if (!paramBlockToolActive || selectionUi === null) return;
        if (paramBlockAnchorRef.current !== null) return;
        const ids = paramBlockIdsInSelection(selectionFrameBlocks, selectionUi);
        const first = selectionFrameBlocks.find((block) => ids.includes(logicalBlockId(block)));
        if (first !== undefined) {
            paramBlockAnchorRef.current = {
                blockId: logicalBlockId(first),
                frame: first.startFrame,
            };
        }
    }, [paramBlockAnchorRef, paramBlockToolActive, selectionFrameBlocks, selectionUi]);
    const activeSelectedParamBlockIds = selectedParamBlockIds;
    const bounds = getParamValueBoundsForScrollbar(editParam);
    const paramBlockSpecColors = useMemo<ParamBlockSpecColors>(
        () => ({
            borderRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(124,198,236,0.95)" : "rgba(31,103,160,0.95)",
                ),
            ),
            transitionRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(219,246,255,0.92)" : "rgba(0,94,156,0.90)",
                ),
            ),
            selectedRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(210,242,255,1)" : "rgba(0,72,128,1)",
                ),
            ),
            groupedRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(124,198,236,0.95)" : "rgba(31,103,160,0.95)",
                ),
            ),
            labelRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(244,251,255,0.92)" : "rgba(235,247,255,0.92)",
                ),
            ),
            selectedLabelRgba: parseRgbaColor(normalizeCssColor("rgba(255,255,255,1)")),
            fillRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(57,111,145,0.90)" : "rgba(107,158,192,0.84)",
                ),
            ),
            selectedFillRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(49,132,180,0.98)" : "rgba(54,132,184,0.96)",
                ),
            ),
            groupedFillRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(57,111,145,0.90)" : "rgba(107,158,192,0.84)",
                ),
            ),
            topHighlightRgba: parseRgbaColor(
                normalizeCssColor(
                    themeMode === "dark" ? "rgba(255,255,255,0.11)" : "rgba(255,255,255,0.20)",
                ),
            ),
            cornerRadiusPx: 2,
            topHighlightPx: 1,
        }),
        [themeMode],
    );
    const selectedParamBlockIdSet = useMemo(
        () => new Set(activeSelectedParamBlockIds),
        [activeSelectedParamBlockIds],
    );
    /**
     * 渲染用的块选中集合。
     *
     * 选区本身跨工具保留（换工具不清空选择，这是既有设计）；但「选中」在画面上是一组
     * **交互 affordance**（高亮填充、过渡手柄、可拖光标）。非块模式下块层只负责显示，
     * 因此这些 affordance 必须关掉 —— 否则用户看到的是「能拖的样子、拖不动的结果」。
     */
    const paramBlockRenderSelectedIds = useMemo(
        () => (paramBlockToolActive ? selectedParamBlockIdSet : EMPTY_BLOCK_ID_SET),
        [paramBlockToolActive, selectedParamBlockIdSet],
    );
    const paramBlockSpecForDragSnapshot = useCallback(
        (snapshot: ParamBlockDragSnapshot): PianoRollParamBlockSpec | null => {
            if (!paramBlocksLayerVisible) return null;
            if (snapshot.blocks.length === 0) return null;
            const draggedById = new Map<string, (typeof snapshot.blocks)[number]>();
            for (const draggedBlock of snapshot.blocks) {
                draggedById.set(draggedBlock.id, draggedBlock);
                if (draggedBlock.userBlockId !== undefined) {
                    draggedById.set(draggedBlock.userBlockId, draggedBlock);
                }
            }
            const blocks: ParamBlockRenderBlock[] = paramBlocksWithValues.map((block) => {
                const dragged = snapshot.ids.has(logicalBlockId(block))
                    ? (draggedById.get(block.id) ??
                      (block.userBlockId === undefined
                          ? undefined
                          : draggedById.get(block.userBlockId)))
                    : undefined;
                return {
                    id: block.id,
                    userBlockId: block.userBlockId,
                    startSec: dragged?.startSec ?? block.startSec,
                    endSec: dragged?.endSec ?? block.endSec,
                    averageValue: dragged?.anchorValue ?? block.averageValue,
                    logicalCenterValue: block.manualValue,
                    frameCenterValue:
                        dragged === undefined
                            ? undefined
                            : (snapshot.frameCenters.get(block.id) ?? null),
                    displayCenterSnapToSemitone:
                        dragged === undefined ? block.manualValue == null : false,
                    selected: dragged !== undefined,
                    grouped: block.kind === "grouped",
                    transitionSec: block.transitionSec,
                    sourceKey: block.sourceKey,
                    centerPolicy: dragged === undefined ? "live" : "locked",
                };
            });
            return buildParamBlockRenderSpec({
                blocks,
                param: editParam,
                valueMin: bounds.min,
                valueMax: bounds.max,
                valueToY: (value, heightPx) => valueToY(editParam, value, heightPx),
                colors: paramBlockSpecColors,
                curveOwned: paramBlockViewRef.current !== null,
            });
        },
        [
            bounds.max,
            bounds.min,
            editParam,
            paramBlockSpecColors,
            paramBlockViewRef,
            paramBlocksLayerVisible,
            paramBlocksWithValues,
            valueToY,
        ],
    );
    useLayoutEffect(() => {
        paramBlockSpecForDragSnapshotRef.current = paramBlockSpecForDragSnapshot;
    }, [paramBlockSpecForDragSnapshot, paramBlockSpecForDragSnapshotRef]);
    const publishParamBlockVisualTransaction = useCallback(
        (kind: ParamBlockVisualTransactionKind, spec: PianoRollParamBlockSpec) => {
            const previous = paramBlockVisualTransactionRef.current;
            const sameGesture =
                previous !== null &&
                previous.kind === kind &&
                sameParamBlockEpochLayout(previous.epoch, paramBlockEpochRef.current);
            paramBlockVisualTransactionRef.current = {
                id: sameGesture ? previous.id : ++paramBlockGestureSerialRef.current,
                epoch: paramBlockEpochRef.current,
                kind,
                spec,
                startedAt: sameGesture ? previous.startedAt : performance.now(),
            };
        },
        [paramBlockEpochRef, paramBlockGestureSerialRef, paramBlockVisualTransactionRef],
    );
    const beginBlockDrag = useCallback(
        (args: ParamBlockDragStart) => {
            const anchorBlock = paramBlocksWithValues.find(
                (block) =>
                    block.id === args.anchorBlockId || logicalBlockId(block) === args.anchorBlockId,
            );
            if (paramBlockResizeRef.current?.blockId === "__create__") {
                paramBlockResizeRef.current = null;
                paramBlockCreateCommitRef.current = null;
                if (paramBlockCreateReleaseRafRef.current !== null)
                    cancelAnimationFrame(paramBlockCreateReleaseRafRef.current);
                paramBlockCreateReleaseRafRef.current = null;
            }
            return beginParamBlockDrag(args, {
                paramView,
                rootTrackId,
                editParam,
                paramBlocksWithValues,
                paramBlockDragActivityRef,
                paramBlockGestureSerialRef,
                paramBlockActiveGestureTokenRef,
                paramBlockDragCommitRef,
                paramBlockDragCommitReleaseRafRef,
                paramBlockInteractionCurveRef,
                paramBlockDragSnapshotRef,
                paramBlockStateRef,
                paramBlockEpoch,
                getCurrentParamBlockEpoch: () => paramBlockEpochRef.current,
                curveOwned: paramBlockViewRef.current !== null,
                paramViewRef,
                liveEditActiveRef,
                applyDenseToLiveEdit,
                resetLiveEditPreview,
                invalidateParamBlockSpec,
                requestWaveformRepaint,
                bumpParamBlockStructure,
                setParamBlockState,
                /*
                 * 曲线补丁与块布局走**同一个事务**：后端每次 `set` 都打一个撤销点，
                 * 分成两次写就会让一次拖拽需要按两次撤销。plan 的 prepare 里既算
                 * 最终编辑集（含 Pitch 块的逻辑中心）也算曲线补丁。
                 *
                 * 【为什么交给 commitPlan 而不是 commit】prepare 会**读基准**
                 * （全分辨率曲线 + 权威代次），它必须和写入在同一个队列槽里；
                 * 冲突时写队列会再调一次 prepare 完成重基。
                 */
                commitBlockWrite: (plan) => blockPersistence.commitPlan(plan),
                getAuthorityWatermark,
                authorityCurveRevision: paramAuthoritySnapshot.curveRevision,
                onParamCommitSucceeded,
                bumpRefreshToken,
                paramValuePopupEnabled: s.showParamValuePopup,
                onParamValuePreviewChange: publishParamValuePreview,
                paintNow: () => hostRef.current?.paintNow(),
                /*
                 * 写入失败已经由持久化层按类别上报过（rejected / conflict /
                 * transport / silent）。这里再发一条只会把分类结果覆盖成一句通用
                 * 红条 —— 只留结构化诊断。
                 */
                onError: (error) => {
                    reportParamBlockWriteFailure({ error, gesture: "drag", rootTrackId });
                },
                snapToggleHeldAt: (event) => {
                    const binding = firstBinding(mergedKeybindings["modifier.clipNoSnap"]);
                    return (
                        binding !== undefined &&
                        !isNoneBinding(binding) &&
                        isModifierActive(binding, event)
                    );
                },
                resolveValueDelta: (startValue, rawDelta, snapToggleActive) => {
                    if (editParam === "pitch") {
                        return resolveParamBlockPitchSnapDelta({
                            startValue,
                            rawDelta,
                            pitchSnapEnabled: s.pitchSnapEnabled,
                            pitchSnapUnit:
                                s.pitchSnapUnit === "midi_note" ? "semitone" : s.pitchSnapUnit,
                            pitchSnapToleranceCents: s.pitchSnapToleranceCents,
                            projectScale: effectiveProjectScale,
                            scaleAtSec: (sec) => projectScaleAtSec(sec) ?? effectiveProjectScale,
                            anchorSec: anchorBlock?.startSec ?? 0,
                            toggleModifierActive: snapToggleActive,
                        });
                    }
                    return rawDelta;
                },
            });
        },
        [
            paramBlocksWithValues,
            paramBlockResizeRef,
            paramView,
            rootTrackId,
            editParam,
            paramBlockDragActivityRef,
            paramBlockGestureSerialRef,
            paramBlockActiveGestureTokenRef,
            paramBlockDragCommitRef,
            paramBlockDragCommitReleaseRafRef,
            paramBlockInteractionCurveRef,
            paramBlockDragSnapshotRef,
            paramBlockStateRef,
            paramBlockEpoch,
            paramBlockViewRef,
            paramViewRef,
            liveEditActiveRef,
            applyDenseToLiveEdit,
            resetLiveEditPreview,
            invalidateParamBlockSpec,
            requestWaveformRepaint,
            bumpParamBlockStructure,
            setParamBlockState,
            getAuthorityWatermark,
            paramAuthoritySnapshot.curveRevision,
            onParamCommitSucceeded,
            bumpRefreshToken,
            s.showParamValuePopup,
            s.pitchSnapEnabled,
            s.pitchSnapUnit,
            s.pitchSnapToleranceCents,
            publishParamValuePreview,
            paramBlockCreateCommitRef,
            paramBlockCreateReleaseRafRef,
            paramBlockEpochRef,
            blockPersistence,
            hostRef,
            mergedKeybindings,
            effectiveProjectScale,
            projectScaleAtSec,
        ],
    );

    return {
        beginBlockDrag,
        bounds,
        invalidateParamBlockVisualPreviews,
        paramBlockRenderSelectedIds,
        paramBlockSpecColors,
        paramBlockSpecForDragSnapshot,
        paramBlocksWithValues,
        paramBlocksWithValuesRef,
        persistBlockTransition,
        persistParamBlockEdits,
        persistPitchTransitionCurve,
        publishParamBlockVisualTransaction,
        requireBlockPersistenceReady,
        selectedParamBlockIdSet,
        selectedParamBlockIds,
        selectionFrameBlocks,
    };
}

export type ParamBlockEditingModelResult = ReturnType<typeof useParamBlockEditingModel>;
