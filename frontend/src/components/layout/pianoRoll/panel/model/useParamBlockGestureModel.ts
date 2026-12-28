/**
 * Param-block gesture section of the piano-roll model: pointer-down handler,
 * block edit ops, double-click/hover handlers, render spec and block drawing.
 */
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import { paramBlockLogicalFrameRanges, paramBlockRestoreRanges } from "../../paramBlockSelection";
import { useParamBlockDragHandoff } from "../../useParamBlockDragHandoff";
import { useLatestRefValue } from "../../useLatestRef";
import { useParamBlockEditOps } from "../useParamBlockEditOps";
import { useParamBlockPointerDown } from "../useParamBlockPointerDown";
import { frontendLog } from "../../../../../services/frontendLog";
import { reportParamBlockDiagnostic } from "../../paramBlockDiagnostics";
import { reportParamBlockWriteFailure } from "../paramBlockFailureReporting";
import type { ParamBlockWritePreparation } from "../../paramBlockWritePlan";
import { logicalBlockId } from "../../paramBlockTypes";
import { fetchFullResCurve } from "../../selectionEditData";
import { type ParamBlock } from "../../paramBlocks";
import { resolveParamBlockFrameView } from "../../paramBlockFrame";
import {
    isParamBlockPreviewGeometrySettled,
    PARAM_BLOCK_PREVIEW_RELEASE_TIMEOUT_MS,
    resolveParamBlockRelease,
    shouldReleaseParamBlockPreview,
} from "../../paramBlockPreviewRelease";
import { preparePitchNormalizeSegments } from "../../controllers/paramBlockPitchNormalize";
import type { PianoRollParamBlockSpec } from "../../kernel/host/pianoRollKernelData";
import { handleParamBlockHover } from "../paramBlockHover";
import { handleParamBlockDoubleClick } from "../../controllers/paramBlockDoubleClick";
import { useParamBlockEditOpChannel } from "../useParamBlockEditOpChannel";
import { useParamBlockRenderSpec } from "../useParamBlockRenderSpec";
import {
    runParamBlockMenuOp,
    type ParamBlockMenuOp,
    type ParamBlockOpHandlers,
} from "../paramBlockEditOps";
import type { ParamBlockSeamA11yItem } from "../../a11y/ParamBlockSeamA11y";
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";
import type { PianoRollViewportStateResult } from "./usePianoRollViewportState";
import type { PianoRollCurveStateResult } from "./usePianoRollCurveState";
import type { PianoRollInteractionStateResult } from "./usePianoRollInteractionState";
import type { ParamBlockStateModelResult } from "./useParamBlockStateModel";
import type { ParamBlockEditingModelResult } from "./useParamBlockEditingModel";

export function useParamBlockGestureModel(
    core: PianoRollCoreStateResult,
    viewport: PianoRollViewportStateResult,
    curves: PianoRollCurveStateResult,
    interaction: PianoRollInteractionStateResult,
    blockState: ParamBlockStateModelResult,
    blockEditing: ParamBlockEditingModelResult,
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
        store,
        tf,
        tVars,
    } = core;
    const {
        kernelDataRef,
        paramBlockInteractionCurveRef,
        pxPerSecRef,
        rootTrackId,
        valueToY,
        yToValue,
    } = viewport;
    const {
        applyDenseToLiveEdit,
        bumpRefreshToken,
        clearLiveEditOverride,
        ensureLiveEditBase,
        getAuthorityWatermark,
        liveEditActiveRef,
        liveEditOverrideRef,
        onParamCommitSucceeded,
        paramAuthoritySnapshot,
        paramBlockClips,
        paramView,
        paramViewRef,
        requestWaveformRepaint,
        resetLiveEditPreview,
        selectionRef,
        selectionUi,
        setCanvasCursor,
    } = curves;
    const {
        applyParamBlockEditRef,
        beginParamBlockMorphRef,
        createParamBlocksFromSelectionRef,
        deleteSelectedParamBlocksRef,
        groupSelectedParamBlocksRef,
        hoveredParamBlockIdRef,
        hoveredSeamKeyRef,
        interactions,
        invalidateParamBlockSpec,
        latestParamBlockSpecRef,
        normalizeSelectedParamBlockPitchRef,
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
        paramBlockValueCacheRef,
        paramBlockVisualTransactionRef,
        publishParamValuePreview,
        restoreGameParamBlocksRef,
        restoreParamBlocksRef,
        splitParamBlockAtPlayheadRef,
        splitParamBlockAtSecRef,
        suppressBlockDoubleClickUntilRef,
        ungroupSelectedParamBlocksRef,
    } = interaction;
    const {
        blockPersistence,
        bumpParamBlockStructure,
        clearParamBlockSelection,
        clearStaleBlockCentersAfterParamEdit,
        composeParamBlockViewNow,
        paramBlockEpoch,
        paramBlockEpochRef,
        paramBlockSourceClipsRef,
        paramBlockStateRef,
        paramBlockStructureTick,
        paramBlockView,
        paramBlockViewRef,
        paramBlocksLayerVisible,
        rootTrackIdRef,
        selectAllParamRange,
        selectedParamBlockIdsNow,
        setParamBlockContextMenu,
        setParamBlockSelection,
        setParamBlockState,
    } = blockState;
    const {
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
    } = blockEditing;

    const onParamBlockPointerDown = useParamBlockPointerDown({
        applyDenseToLiveEdit,
        applyParamBlockEditRef,
        beginBlockDrag,
        beginParamBlockMorphRef,
        blockPersistence,
        bounds,
        bumpParamBlockStructure,
        bumpRefreshToken,
        clearStaleBlockCentersAfterParamEdit,
        dispatch,
        editParam,
        effectiveProjectScale,
        ensureLiveEditBase,
        getAuthorityWatermark,
        hostRef,
        invalidate,
        invalidateParamBlockSpec,
        kernelDataRef,
        liveEditActiveRef,
        mergedKeybindings,
        onParamCommitSucceeded,
        paramAuthoritySnapshot,
        paramBlockActiveGestureTokenRef,
        paramBlockAnchorRef,
        paramBlockClickCandidateRef,
        paramBlockClips,
        paramBlockCreateCommitRef,
        paramBlockCreateReleaseRafRef,
        paramBlockDragActivityRef,
        paramBlockDragCommitRef,
        paramBlockDragSnapshotRef,
        paramBlockEpochRef,
        paramBlockGestureSerialRef,
        paramBlockHitSlopPx,
        paramBlockInteractionCurveRef,
        paramBlockResizeRef,
        paramBlockSourceClipsRef,
        paramBlockSpec: () => paramBlockSpec,
        paramBlockSpecColors,
        paramBlockStateRef,
        paramBlockToolActive,
        paramBlockValueCacheRef,
        paramBlockViewRef,
        paramBlockVisualTransactionRef,
        paramBlocksWithValues,
        paramViewRef,
        persistBlockTransition,
        persistParamBlockEdits,
        persistPitchTransitionCurve,
        projectScaleAtSec,
        publishParamBlockVisualTransaction,
        publishParamValuePreview,
        pxPerSecRef,
        requestWaveformRepaint,
        resetLiveEditPreview,
        rootTrackId,
        s,
        selectedParamBlockIdSet,
        selectedParamBlockIds,
        selectionFrameBlocks,
        selectionRef,
        setParamBlockContextMenu,
        setParamBlockSelection,
        setParamBlockState,
        splitParamBlockAtSecRef,
        store,
        suppressBlockDoubleClickUntilRef,
        tf,
        tVars,
        valueToY,
        yToValue,
    });
    const gameRestoreRanges = paramBlockRestoreRanges(
        paramBlockView?.blocks ?? [],
        selectedParamBlockIds,
        selectionUi,
    );
    const canRestoreGameParamBlocks = gameRestoreRanges.length > 0;
    /*
     * 参数块编辑命令族（编组/拆组/创建/删除/恢复/分割/GAME 还原）：
     * 状态与动作见 useParamBlockEditOps；ref 接线留在模型供手势层稳定取用。
     */
    const {
        groupSelectedParamBlocks,
        ungroupSelectedParamBlocks,
        createParamBlocksFromSelection,
        deleteSelectedParamBlocks,
        restoreParamBlocks,
        applyParamBlockEdit,
        splitParamBlockAtSec,
        splitParamBlockAtPlayhead,
        canSplitParamBlockAtPlayhead,
        restoreGameParamBlocks,
    } = useParamBlockEditOps({
        rootTrackId,
        rootTrackIdRef,
        editParam,
        session: s,
        paramBlockClips,
        paramBlockStateRef,
        setParamBlockState,
        paramBlockSourceClipsRef,
        paramBlocksWithValuesRef,
        paramBlockAnchorRef,
        selectionRef,
        hostRef,
        pxPerSecRef,
        selectedParamBlockIdsNow,
        setParamBlockSelection,
        clearParamBlockSelection,
        composeParamBlockViewNow,
        persistParamBlockEdits,
        requireBlockPersistenceReady,
        invalidateParamBlockVisualPreviews,
        bumpParamBlockStructure,
        setParamBlockContextMenu,
        blockPersistence,
        dispatch,
    });
    useLatestRefValue(groupSelectedParamBlocksRef, groupSelectedParamBlocks);
    useLatestRefValue(ungroupSelectedParamBlocksRef, ungroupSelectedParamBlocks);
    useLatestRefValue(createParamBlocksFromSelectionRef, createParamBlocksFromSelection);
    useLatestRefValue(deleteSelectedParamBlocksRef, deleteSelectedParamBlocks);
    useLatestRefValue(restoreParamBlocksRef, restoreParamBlocks);
    useLatestRefValue(applyParamBlockEditRef, applyParamBlockEdit);
    useLatestRefValue(splitParamBlockAtSecRef, splitParamBlockAtSec);
    useLatestRefValue(splitParamBlockAtPlayheadRef, splitParamBlockAtPlayhead);
    useLatestRefValue(restoreGameParamBlocksRef, restoreGameParamBlocks);

    /**
     * 把一段音高整体平移到最近钢琴键（半音），保留颤音 / 滑音轮廓。
     * 写回全分辨率帧，撤销点由 `uploadFullResCurveSegments` 的首块提交建立。
     */
    const normalizeParamBlockPitch = useCallback(
        async (block: ParamBlock): Promise<void> => {
            if (!rootTrackId || editParam !== "pitch" || !requireBlockPersistenceReady()) return;
            try {
                /**
                 * 队列槽内的准备：逐窗口读全分辨率曲线 → 归一到最近半音。
                 *
                 * 【为什么必须进队列】这条写入走 `set_param_frames`（无 CAS），但它
                 * 同样推进 `param_curve_revision`。绕过队列就会暗算任何同时在飞的
                 * CAS 提交 —— 旧实现正是这样把「归一化音高」变成概率性失败的。
                 */
                const prepareNormalize = async (): Promise<ParamBlockWritePreparation> => {
                    const segments = await preparePitchNormalizeSegments({
                        ranges: paramBlockLogicalFrameRanges(selectionFrameBlocks, block.id),
                        modeCenter: block.averageValue,
                        fetchCurve: (startFrame, endFrame) =>
                            fetchFullResCurve({
                                trackId: rootTrackId,
                                param: "pitch",
                                startFrame,
                                endFrame,
                                paramView,
                            }),
                    });
                    return {
                        state: paramBlockStateRef.current,
                        checkpoint: true,
                        curveOnly: { param: "pitch", segments },
                    };
                };
                await blockPersistence.commitPlan({
                    kind: "normalize",
                    rootTrackId,
                    prepare: prepareNormalize,
                });
                bumpRefreshToken();
                clearStaleBlockCentersAfterParamEdit("normalizePitch");
            } catch (error) {
                frontendLog("error", "[pianoRoll] normalize block pitch failed", error);
                reportParamBlockWriteFailure({ error, gesture: "normalize", rootTrackId });
            }
        },
        [
            blockPersistence,
            bumpRefreshToken,
            editParam,
            paramBlockStateRef,
            paramView,
            clearStaleBlockCentersAfterParamEdit,
            requireBlockPersistenceReady,
            rootTrackId,
            selectionFrameBlocks,
        ],
    );
    useLatestRefValue(normalizeSelectedParamBlockPitchRef, () => {
        if (selectedParamBlockIds.length !== 1) return;
        const block = paramBlocksWithValues.find(
            (item) => logicalBlockId(item) === selectedParamBlockIds[0],
        );
        if (block !== undefined) void normalizeParamBlockPitch(block);
    });
    // Hit testing and the transition reset live in `controllers/paramBlockDoubleClick.ts`.
    const onCanvasDoubleClick = useCallback(
        (event: React.MouseEvent<HTMLCanvasElement>) =>
            handleParamBlockDoubleClick(
                {
                    paramBlockToolActive,
                    suppressBlockDoubleClickUntilRef,
                    hostRef,
                    paramBlocksWithValues,
                    paramBlockClickCandidateRef,
                    paramBlockViewRef,
                    applyParamBlockEditRef,
                    paramBlockStateRef,
                    paramBlockSourceClipsRef,
                    editParam,
                    persistBlockTransition,
                    persistPitchTransitionCurve,
                    invalidateParamBlockSpec,
                    paramBlockHitSlopPx,
                },
                event,
            ),
        [
            applyParamBlockEditRef,
            editParam,
            hostRef,
            invalidateParamBlockSpec,
            paramBlockClickCandidateRef,
            paramBlockHitSlopPx,
            paramBlockSourceClipsRef,
            paramBlockStateRef,
            paramBlockToolActive,
            paramBlockViewRef,
            paramBlocksWithValues,
            persistBlockTransition,
            persistPitchTransitionCurve,
            suppressBlockDoubleClickUntilRef,
        ],
    );
    const onCanvasPointerMoveForBlocks = useCallback(
        (event: React.PointerEvent<HTMLCanvasElement>) =>
            handleParamBlockHover(
                {
                    paramBlockToolActive,
                    paramBlockHitSlopPx,
                    paramBlocksWithValues,
                    hostRef,
                    hoveredParamBlockIdRef,
                    hoveredSeamKeyRef,
                    isCreateGesture: () => paramBlockResizeRef.current?.blockId === "__create__",
                    getDefaultCanvasCursor: interactions.getDefaultCanvasCursor,
                    setCanvasCursor,
                    invalidate,
                },
                event,
            ),
        [
            hostRef,
            hoveredParamBlockIdRef,
            hoveredSeamKeyRef,
            interactions.getDefaultCanvasCursor,
            invalidate,
            paramBlockHitSlopPx,
            paramBlockResizeRef,
            paramBlockToolActive,
            paramBlocksWithValues,
            setCanvasCursor,
        ],
    );
    useLatestRefValue(paramBlockPointerRef, onParamBlockPointerDown);
    /**
     * 块命令的唯一执行入口。键盘通道与右键菜单共用（见 paramBlockEditOps）。
     *
     * 【为什么 handlers 用 ref 包一层】这些回调里有一半是在
     * `onParamBlockPointerDown` 之后才定义的（`groupSelectedParamBlocks` /
     * `splitParamBlockAtPlayhead` …）。用 ref 转发可以避免「为了声明顺序把 1900 行
     * 回调往上搬」。
     */
    const paramBlockOpHandlersRef = useRef<ParamBlockOpHandlers | null>(null);
    paramBlockOpHandlersRef.current = {
        split: ({ snapToggleHeld }) => splitParamBlockAtPlayheadRef.current?.(snapToggleHeld),
        createFromSelection: () => createParamBlocksFromSelectionRef.current?.(),
        group: () => groupSelectedParamBlocksRef.current?.(),
        ungroup: () => ungroupSelectedParamBlocksRef.current?.(),
        delete: () => deleteSelectedParamBlocksRef.current?.(),
        selectAll: () => selectAllParamRange(),
        deselect: () => clearParamBlockSelection(),
        restoreGame: () => restoreGameParamBlocksRef.current?.(),
        restoreDeleted: () => restoreParamBlocksRef.current?.(),
        normalizePitch: () => normalizeSelectedParamBlockPitchRef.current?.(),
    };
    const runParamBlockOp = useCallback(
        (op: ParamBlockMenuOp, context: { readonly snapToggleHeld: boolean }) => {
            const handlers = paramBlockOpHandlersRef.current;
            if (handlers !== null) runParamBlockMenuOp(op, handlers, context);
        },
        [],
    );
    useParamBlockEditOpChannel({ keybindings: mergedKeybindings, runOp: runParamBlockOp });
    /**
     * 块层数据是命令式写入宿主的；用受控 effect 在选中集合变化时立即冲刷，
     * 避免 React 选择态已经更新、宿主仍持有上一个 spec 的情况。
     */
    useEffect(() => {
        hostRef.current?.invalidate();
    }, [hostRef, selectedParamBlockIds]);
    const paramBlockSpec = useParamBlockRenderSpec({
        layerVisible: paramBlocksLayerVisible,
        structureTick: paramBlockStructureTick,
        epoch: paramBlockEpoch,
        visualTransactionRef: paramBlockVisualTransactionRef,
        resizeRef: paramBlockResizeRef,
        dragSnapshotRef: paramBlockDragSnapshotRef,
        activeGestureTokenRef: paramBlockActiveGestureTokenRef,
        dragCommitRef: paramBlockDragCommitRef,
        valueCacheRef: paramBlockValueCacheRef,
        latestSpecRef: latestParamBlockSpecRef,
        canonicalBlocks: paramBlocksWithValues,
        paramView,
        selectedIds: paramBlockRenderSelectedIds,
        editParam,
        colors: paramBlockSpecColors,
        bounds,
        valueToY,
        framePeriodMs: paramBlockStateRef.current.framePeriodMs,
        curveOwned: paramBlockViewRef.current !== null,
        buildDragSnapshotSpec: paramBlockSpecForDragSnapshot,
    });
    const paramBlockSeamA11yItems = useMemo<ParamBlockSeamA11yItem[]>(() => {
        if (paramBlockSpec === null) return [];
        const fp = Math.max(
            1,
            paramView?.framePeriodMs ?? paramBlockStateRef.current.framePeriodMs,
        );
        const blockById = new Map(paramBlockSpec.blocks.map((block) => [block.id, block]));
        const framesOf = (block: (typeof paramBlockSpec.blocks)[number] | undefined): number =>
            block === undefined
                ? 1
                : Math.max(1, Math.round(((block.endSec - block.startSec) * 1000) / fp));
        return paramBlockSpec.seams.map((seam) => {
            const left = blockById.get(seam.leftId);
            const right = blockById.get(seam.rightId);
            return {
                key: seam.key,
                leftId: seam.leftId,
                rightId: seam.rightId,
                leftLabel: left?.label ?? seam.leftId,
                rightLabel: right?.label ?? seam.rightId,
                halfWidthSec: seam.halfWidthSec,
                leftFrames: framesOf(left),
                rightFrames: framesOf(right),
                framePeriodMs: fp,
            };
        });
    }, [paramBlockSpec, paramBlockStateRef, paramView?.framePeriodMs]);

    const setParamBlockSeamHalfWidth = useCallback(
        (item: ParamBlockSeamA11yItem, frames: number) => {
            const left = paramBlocksWithValues.find((block) => block.id === item.leftId);
            const right = paramBlocksWithValues.find((block) => block.id === item.rightId);
            if (left === undefined || right === undefined) return;
            const fp = Math.max(1, item.framePeriodMs);
            const maxFrames = Math.max(
                1,
                Math.floor(Math.min(item.leftFrames, item.rightFrames) / 2),
            );
            const nextFrames = Math.max(0, Math.min(maxFrames, Math.round(frames)));
            const currentFrames = Math.max(0, Math.round((item.halfWidthSec * 1000) / fp));
            if (nextFrames === currentFrames) return;
            const widthSec = (nextFrames * fp) / 1000;
            if (editParam === "pitch") {
                void persistPitchTransitionCurve(
                    left,
                    right,
                    widthSec,
                    nextFrames === 0 ? { restoreOriginal: true } : undefined,
                );
            } else {
                void persistBlockTransition(left, right, widthSec);
            }
        },
        [editParam, paramBlocksWithValues, persistBlockTransition, persistPitchTransitionCurve],
    );

    /*
     * 视觉事务收尾：**唯一**判据是「这次提交产生的权威已经可见」。
     *
     * 【为什么不能用「本地派生几何已经等于预览几何」】`setParamBlockState` 是同步
     * 提交，那个条件在 pointerup 之后**一次渲染**就成立。于是预览被撤下、曲线回到
     * 旧值、块按旧曲线重新采样 —— 用户看到「先回弹旧参数、再生效新参数」。过渡
     * 手柄更糟：它的几何根本不变化，同一次渲染就满足旧判据。
     *
     * 判据搬到 `shouldReleaseParamBlockPreview` 之后，带曲线补丁的提交必须等
     * 「曲线 revision 前进 ∧ 权威水位确认 ∧ 当前窗口包含提交片段」三者同时成立。
     *
     * 【超时】超时前必须先把权威读回来（`flushReadback` + `clearLiveEditOverride`），
     * 否则撤下预览的第一帧仍然是旧曲线 —— 那正是要消灭的现象。超时同时记一条
     * 诊断，便于定位「为什么这条路径没等到权威」。
     */
    useEffect(() => {
        const tx = paramBlockVisualTransactionRef.current;
        if (tx === null) return;
        const decision = shouldReleaseParamBlockPreview({
            transaction: tx,
            now: performance.now(),
            geometrySettled: isParamBlockPreviewGeometrySettled({
                transaction: tx,
                blocks: paramBlocksWithValues,
            }),
            gestureActive: paramBlockDragActivityRef.current.pointerGestureToken !== null,
            pendingCommits: paramBlockDragActivityRef.current.pendingCommits,
            authority: paramAuthoritySnapshot,
            watermark: getAuthorityWatermark(),
            paramView,
        });
        if (decision === "wait") {
            const remaining = Math.max(
                0,
                PARAM_BLOCK_PREVIEW_RELEASE_TIMEOUT_MS - (performance.now() - tx.startedAt),
            );
            const timer = window.setTimeout(() => {
                if (paramBlockVisualTransactionRef.current !== tx) return;
                invalidateParamBlockVisualPreviews("timeout");
            }, remaining);
            return () => window.clearTimeout(timer);
        }
        if (decision === "timeout") {
            reportParamBlockDiagnostic({
                code: "preview_release_timeout",
                gesture: tx.kind === "create" ? "create" : tx.kind === "drag" ? "drag" : "resize",
                rootTrackId,
                blockId: null,
                frame: null,
                detail: `kind=${tx.kind}`,
            });
            // 对账：把权威编辑集写回状态（进而触发曲线窗口重取），再撤预览。
            blockPersistence.flushReadback();
            clearLiveEditOverride();
        }
        paramBlockVisualTransactionRef.current = null;
        paramBlockInteractionCurveRef.current = null;
        const pvNow = paramViewRef.current;
        if (pvNow !== null) resetLiveEditPreview(pvNow);
        bumpParamBlockStructure();
        invalidate();
    }, [
        blockPersistence,
        bumpParamBlockStructure,
        clearLiveEditOverride,
        getAuthorityWatermark,
        invalidate,
        invalidateParamBlockVisualPreviews,
        paramAuthoritySnapshot,
        paramBlockDragActivityRef,
        paramBlockInteractionCurveRef,
        paramBlockStructureTick,
        paramBlockVisualTransactionRef,
        paramBlocksWithValues,
        paramView,
        paramViewRef,
        resetLiveEditPreview,
        rootTrackId,
    ]);
    /*
     * 新建块预览 -> 正式块的交接。
     *
     * 【判据与超时都归 resolveParamBlockRelease】上一版这里内联了同一组三元组，
     * 但**忘了超时**：权威永远不包含提交片段时（例如提交后立刻被另一笔编辑覆盖），
     * 预览会永久停留 —— 屏幕上留一个只能切参数才消失的幽灵块。
     */
    useEffect(() => {
        const handoff = paramBlockCreateCommitRef.current;
        if (handoff === null || !handoff.committed) return;
        if (paramBlockResizeRef.current?.blockId !== "__create__") return;
        const decision = resolveParamBlockRelease({
            wait: {
                curveRevisionAtStart: handoff.curveRevisionAtStart,
                curveRevisionCommitted: handoff.curveRevisionCommitted,
                authorityRequestSeqAtCommit: handoff.authorityRequestSeqAtCommit,
                committedSegments: handoff.requiresCurveAuthority
                    ? (handoff.committedSegments ?? null)
                    : undefined,
            },
            authority: paramAuthoritySnapshot,
            watermark: getAuthorityWatermark(),
            paramView,
            geometrySettled: paramBlocksWithValues.some((block) => block.id === handoff.blockId),
            gestureActive: paramBlockDragActivityRef.current.pointerGestureToken !== null,
            pendingCommits: paramBlockDragActivityRef.current.pendingCommits,
            startedAt: handoff.startedAt,
            now: performance.now(),
        });
        if (decision === "wait") {
            /* 超时前必须让 effect 再跑一次，否则没人来判这一次超时。 */
            const remaining = Math.max(
                0,
                PARAM_BLOCK_PREVIEW_RELEASE_TIMEOUT_MS - (performance.now() - handoff.startedAt),
            );
            const timer = window.setTimeout(() => bumpParamBlockStructure(), remaining);
            return () => window.clearTimeout(timer);
        }
        if (decision === "timeout") {
            reportParamBlockDiagnostic({
                code: "preview_release_timeout",
                gesture: "create",
                rootTrackId,
                blockId: handoff.blockId,
                frame: null,
                detail: "kind=create-handoff",
            });
            /* 对账：把权威编辑集写回状态（进而触发曲线窗口重取），再撤预览。 */
            blockPersistence.flushReadback();
            clearLiveEditOverride();
        }
        if (paramBlockCreateReleaseRafRef.current !== null) return;
        paramBlockCreateReleaseRafRef.current = requestAnimationFrame(() => {
            paramBlockCreateReleaseRafRef.current = null;
            if (
                paramBlockCreateCommitRef.current !== handoff ||
                paramBlockDragActivityRef.current.pointerGestureToken !== null ||
                paramBlockDragActivityRef.current.pendingCommits > 0
            )
                return;
            paramBlockCreateCommitRef.current = null;
            paramBlockVisualTransactionRef.current = null;
            if (paramBlockResizeRef.current?.blockId === "__create__") {
                paramBlockResizeRef.current = null;
            }
            paramBlockInteractionCurveRef.current = null;
            if (paramView) resetLiveEditPreview(paramView);
            bumpParamBlockStructure();
            invalidateParamBlockSpec();
        });
        return () => {
            if (paramBlockCreateReleaseRafRef.current !== null) {
                cancelAnimationFrame(paramBlockCreateReleaseRafRef.current);
                paramBlockCreateReleaseRafRef.current = null;
            }
        };
    }, [
        blockPersistence,
        bumpParamBlockStructure,
        clearLiveEditOverride,
        getAuthorityWatermark,
        invalidateParamBlockSpec,
        paramAuthoritySnapshot,
        paramView,
        resetLiveEditPreview,
        rootTrackId,
        paramBlockSpec,
        paramBlocksWithValues,
        paramBlockCreateCommitRef,
        paramBlockResizeRef,
        paramBlockDragActivityRef,
        paramBlockCreateReleaseRafRef,
        paramBlockVisualTransactionRef,
        paramBlockInteractionCurveRef,
    ]);
    useParamBlockDragHandoff({
        commitRef: paramBlockDragCommitRef,
        snapshotRef: paramBlockDragSnapshotRef,
        interactionCurveRef: paramBlockInteractionCurveRef,
        activeGestureTokenRef: paramBlockActiveGestureTokenRef,
        releaseRafRef: paramBlockDragCommitReleaseRafRef,
        paramView,
        authority: paramAuthoritySnapshot,
        getAuthorityWatermark,
        structureVersion: paramBlockStructureTick,
        clearLiveEditOverride,
        onReleased: bumpParamBlockStructure,
    });
    const drawParamBlocks = useCallback(
        (spec: PianoRollParamBlockSpec | null) => {
            const hoveredBlockId = hoveredParamBlockIdRef.current;
            const hoveredSeamKey = hoveredSeamKeyRef.current;
            kernelDataRef.current.paramBlocks =
                spec === null
                    ? spec
                    : {
                          ...spec,
                          curveOwned: paramBlockViewRef.current !== null,
                          hoveredSeamKey,
                          blocks:
                              hoveredBlockId === null
                                  ? spec.blocks
                                  : spec.blocks.map((block) => ({
                                        ...block,
                                        hovered: block.id === hoveredBlockId,
                                    })),
                      };
            /*
             * The blue block is a handle for this exact curve view. The shared
             * resolver also feeds buildCurveLayers, so no persisted center or
             * gesture snapshot can move the block independently from the line.
             */
            const frameView = resolveParamBlockFrameView({
                interaction: paramBlockInteractionCurveRef.current,
                live: liveEditOverrideRef.current,
                paramView: paramViewRef.current,
                param: editParam,
            });
            kernelDataRef.current.paramBlockSamples =
                frameView === null
                    ? null
                    : {
                          values: frameView.edit,
                          startFrame: frameView.startFrame,
                          stride: frameView.stride,
                          framePeriodMs: frameView.framePeriodMs,
                          isPitch: editParam === "pitch",
                          param: editParam,
                      };
            invalidate();
        },
        [
            editParam,
            hoveredParamBlockIdRef,
            hoveredSeamKeyRef,
            invalidate,
            kernelDataRef,
            liveEditOverrideRef,
            paramBlockInteractionCurveRef,
            paramBlockViewRef,
            paramViewRef,
        ],
    );
    useLayoutEffect(() => {
        /*
         * 曲线 / 块拖动写在 live override 的原地数组里，不换 React state。
         * 每次数据窗口、参数或可见性变化重建一次采样引用；拖动时宿主读到的
         * 仍是同一数组的最新内容。
         *
         * 【为什么只有一个 effect】spec 与 paramView 的重绘共用这一个入口：
         * 此前还有一个仅依赖 spec 的同体 effect，依赖是这里的子集 —— spec
         * 变化的提交里两个都跑，块规格写入、帧窗解析与 invalidate 各做两遍。
         * ref（liveEditOverrideRef / paramBlockDragSnapshotRef）按构造稳定，
         * 列在这里只为满足依赖完备性，不会额外触发。
         */
        drawParamBlocks(paramBlockSpec);
    }, [
        drawParamBlocks,
        paramBlockSpec,
        paramView,
        liveEditOverrideRef,
        paramBlockDragSnapshotRef,
    ]);
    useLayoutEffect(() => {
        // 块层与曲线同属“内容坐标 → 视口投影”的图层；初次挂载时 host 可能
        // 晚于本 effect 创建，补一帧请求避免块停在首帧之前。
        invalidate();
    }, [invalidate, paramBlockSpec]);
    useLayoutEffect(() => {
        hostRef.current?.invalidate();
    }, [hostRef, paramBlockToolActive, paramBlocksLayerVisible]);
    useEffect(() => {
        if (paramBlockToolActive && paramBlocksLayerVisible) return;
        hoveredParamBlockIdRef.current = null;
        hoveredSeamKeyRef.current = null;
        hostRef.current?.setHoveredSeamKey?.(null);
    }, [
        hostRef,
        hoveredParamBlockIdRef,
        hoveredSeamKeyRef,
        paramBlockToolActive,
        paramBlocksLayerVisible,
    ]);
    useLayoutEffect(() => {
        // 类型/参数切换时，参数窗口要等下一次取数才回来。块高依赖这窗口；
        // 先清掉，避免上一参数的块轮廓停在新标尺上。
        if (paramView !== null) return;
        drawParamBlocks(null);
    }, [drawParamBlocks, paramView]);

    return {
        canRestoreGameParamBlocks,
        canSplitParamBlockAtPlayhead,
        onCanvasDoubleClick,
        onCanvasPointerMoveForBlocks,
        paramBlockSeamA11yItems,
        runParamBlockOp,
        setParamBlockSeamHalfWidth,
    };
}

export type ParamBlockGestureModelResult = ReturnType<typeof useParamBlockGestureModel>;
