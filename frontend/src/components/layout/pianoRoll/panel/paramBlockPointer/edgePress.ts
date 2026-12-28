/**
 * Press on a block edge: snapped live resize preview while dragging, persisted
 * resize on release.
 */

import type { ParamBlock, ParamBlockState } from "../../paramBlocks";
import { normalizeSelection } from "../../paramSelection";
import { logicalFrameRangesFromView } from "../../paramBlockSelection";
import { resolveBlockPressPlan } from "../../paramBlockSelectionGesture";
import { planParamBlockGesture, type ParamBlockGesturePlan } from "../../paramBlockGesture";
import { reportParamBlockDiagnostic } from "../../paramBlockDiagnostics";
import { toFrame } from "../../paramBlockProjection";
import { logicalBlockId } from "../../paramBlockTypes";
import { startPointerGesture } from "../../gestures/pointerGesture";
import { resolveParamBlockResizeTarget } from "../../paramBlocks";
import { buildParamBlockRenderSpec, type ParamBlockRenderBlock } from "../../paramBlockRenderSpec";
import { adoptParamBlockVisualStructureAfterEdits } from "../../paramBlockVisualTransaction";
import {
    clearParamBlockSnapHighlight,
    publishParamBlockSnapHighlight,
    resolveParamBlockTimeSnapResult,
} from "../../paramBlockSnap";
import { createRafCoalescedReplay } from "../gesturePreviewRaf";
import type {
    ParamBlockPressContext,
    ParamBlockFramedEdgeHit,
    ParamBlockNoSnapKeyHeld,
} from "./types";
import type { ParamBlockPointerDownResult } from "../../gestures/pointerDeps";

export function handleParamBlockEdgePress(
    ctx: ParamBlockPressContext,
    locals: {
        readonly fullBlock: ParamBlock;
        readonly edgeHit: ParamBlockFramedEdgeHit;
        readonly noSnapKeyHeld: ParamBlockNoSnapKeyHeld;
    },
): ParamBlockPointerDownResult {
    const {
        selectionFrameBlocks,
        selectionRef,
        paramBlockAnchorRef,
        paramBlockStateRef,
        setParamBlockSelection,
        paramBlockViewRef,
        paramBlocksWithValues,
        paramBlockValueCacheRef,
        paramBlockEpochRef,
        hostRef,
        paramBlockSourceClipsRef,
        s,
        pxPerSecRef,
        paramBlockClips,
        editParam,
        bounds,
        valueToY,
        paramBlockSpecColors,
        kernelDataRef,
        publishParamBlockVisualTransaction,
        invalidate,
        setParamBlockState,
        paramBlockVisualTransactionRef,
        persistParamBlockEdits,
        rootTrackId,
        paramBlockResizeRef,
        bumpParamBlockStructure,
    } = ctx.deps;
    const { hit, sLive } = ctx;
    const { fullBlock, edgeHit, noSnapKeyHeld } = locals;

    const resizeEdge = edgeHit.edge;
    const resizePress = resolveBlockPressPlan({
        blocks: selectionFrameBlocks,
        selection: selectionRef.current,
        anchor: paramBlockAnchorRef.current,
        targetBlockId: fullBlock.id,
        targetFrame: toFrame(hit.sec, paramBlockStateRef.current.framePeriodMs),
        mode: "replace",
    });
    if (resizePress.downSelection !== selectionRef.current) {
        setParamBlockSelection(resizePress.downSelection);
    }
    if (resizePress.downAnchor !== null) {
        paramBlockAnchorRef.current = resizePress.downAnchor;
    }
    const resizeSelectedIds = new Set(resizePress.dragIds);
    const framePeriodMs =
        paramBlockViewRef.current?.framePeriodMs ?? paramBlockStateRef.current.framePeriodMs;
    const baseBlockSpans = paramBlocksWithValues.map((block) => ({
        id: block.id,
        startSec: block.startSec,
        endSec: block.endSec,
        selected: resizeSelectedIds.has(logicalBlockId(block)),
    }));
    const valueForBlock = (blockId: string, startSec: number, endSec: number): number | null => {
        const exact = paramBlocksWithValues.find((block) => block.id === blockId);
        if (exact?.averageValue != null) return exact.averageValue;
        const cached = paramBlockValueCacheRef.current.get(blockId);
        if (
            cached !== undefined &&
            Math.abs(cached.startSec - startSec) <= 1e-6 &&
            Math.abs(cached.endSec - endSec) <= 1e-6 &&
            Number.isFinite(cached.value)
        ) {
            return cached.value;
        }
        const overlapping = paramBlocksWithValues.find(
            (block) => block.startSec < endSec && block.endSec > startSec,
        );
        return overlapping?.averageValue ?? null;
    };
    const previewSpecBlocks = (plan: ParamBlockGesturePlan): ParamBlockRenderBlock[] => {
        const fp = plan.viewAfter.framePeriodMs;
        return plan.viewAfter.blocks.map((block) => {
            const startSec = (block.startFrame * fp) / 1000;
            const endSec = (block.endFrameExclusive * fp) / 1000;
            const existing =
                paramBlocksWithValues.find((item) => item.id === block.id) ??
                paramBlocksWithValues.find((item) => item.userBlockId === block.userBlockId);
            return {
                id: block.id,
                userBlockId: block.userBlockId,
                startSec,
                endSec,
                averageValue: existing?.averageValue ?? valueForBlock(block.id, startSec, endSec),
                logicalCenterValue: existing?.manualValue,
                displayCenterValue:
                    block.id === gestureRef.blockId
                        ? (gestureRef.displayCenterValue ?? null)
                        : null,
                displayCenterSnapToSemitone:
                    block.id === gestureRef.blockId ? false : existing?.manualValue == null,
                displayHeightPx:
                    block.id === gestureRef.blockId ? (gestureRef.displayHeightPx ?? null) : null,
                selected:
                    block.id === gestureRef.blockId ||
                    (existing !== undefined &&
                        resizeSelectedIds.has(logicalBlockId(existing)) &&
                        block.id !== gestureRef.blockId),
                grouped: block.kind === "grouped",
                transitionSec: existing?.transitionSec,
                sourceKey: existing?.sourceKey,
                centerPolicy: block.id === gestureRef.blockId ? "locked" : "live",
            };
        });
    };
    const initialTargetFrame =
        resizeEdge === "left"
            ? toFrame(fullBlock.startSec, framePeriodMs)
            : toFrame(fullBlock.endSec, framePeriodMs);
    const gestureRef = {
        blockId: fullBlock.id,
        edge: resizeEdge,
        epoch: paramBlockEpochRef.current,
        pointerClientX: hit.clientX,
        pointerStartSec: hit.secAtClientX(hit.clientX),
        startSec: fullBlock.startSec,
        endSec: fullBlock.endSec,
        neighborStartSec: null,
        neighborEndSec: null,
        resizeCandidates: [],
        baseBlockSpans,
        framePeriodMsBasis: framePeriodMs,
        displayCenterValue: fullBlock.averageValue,
        displayHeightPx:
            hostRef.current?.getParamBlockHitRects().find((rect) => rect.id === fullBlock.id)
                ?.heightPx ?? null,
        targetSec: resizeEdge === "left" ? fullBlock.startSec : fullBlock.endSec,
        targetFrame: initialTargetFrame,
        resizePlan: null as ParamBlockGesturePlan | null,
    };
    const runResizePlan = (targetFrame: number) =>
        planParamBlockGesture({
            clips: paramBlockSourceClipsRef.current,
            edits: paramBlockStateRef.current.editSet,
            framePeriodMs,
            gesture: {
                kind: "resize",
                blockId: gestureRef.blockId,
                edge: gestureRef.edge,
                targetFrame,
            },
        });
    let activateResize = false;
    let lastResizeEvent: globalThis.PointerEvent | null = null;
    // 预览重算 rAF 合帧：planParamBlockGesture + 渲染规格是 O(数据量)，
    // 逐事件重算在长工程上明显卡顿；首个越死区的 move 仍立即执行以保证起步手感。
    let resizePendingImmediate = true;
    const resizeReplay = createRafCoalescedReplay(() => {
        const source = lastResizeEvent;
        // PointerEvent 结构上满足 applyResizeAt 的入参形状，直接传。
        if (source !== null) applyResizeAt(source);
    });
    const { schedule: scheduleResize, flush: flushResize } = resizeReplay;
    const applyResizeAt = (event: {
        clientX: number;
        ctrlKey: boolean;
        shiftKey: boolean;
        altKey: boolean;
        metaKey: boolean;
    }) => {
        /*
         * 用“当前指针内容坐标 - 按下时内容坐标”的位移，而不是
         * dx / pxPerSec：滚动或缩放后 pxPerSec 与 scrollLeft 都
         * 会变，纯像素差会让目标边缘漂移。
         */
        const pointerNowSec = hit.secAtClientX(event.clientX);
        const targetSec =
            (gestureRef.edge === "left" ? gestureRef.startSec : gestureRef.endSec) +
            (pointerNowSec - gestureRef.pointerStartSec);
        const snappedTarget = resolveParamBlockResizeTarget({
            edge: gestureRef.edge,
            startSec: gestureRef.startSec,
            endSec: gestureRef.endSec,
            rawTargetSec: targetSec,
            unclampedTargetSec: targetSec,
            snapToGrid: (sec) => {
                const result = resolveParamBlockTimeSnapResult({
                    rawSec: sec,
                    settings: sLive.timelineSnap,
                    grid: s.project.gridSize,
                    bpm: s.bpm,
                    beatsPerBar: Math.max(1, Math.round(sLive.beats || 4)),
                    tempoMap: sLive.tempoMap,
                    pxPerSec: hostRef.current?.getAxis()?.pxPerSec ?? pxPerSecRef.current,
                    clips: paramBlockClips,
                    tracks: sLive.tracks,
                    selectedClipIds: sLive.multiSelectedClipIds,
                    playheadSec: sLive.playheadSec,
                    originSec: gestureRef.startSec,
                    toggleModifierActive: noSnapKeyHeld(event),
                });
                publishParamBlockSnapHighlight(result);
                return result.sec;
            },
            minBlockSec: framePeriodMs / 1000,
        });
        const targetFrame = toFrame(snappedTarget, framePeriodMs);
        gestureRef.targetSec = snappedTarget;
        gestureRef.targetFrame = targetFrame;
        const result = runResizePlan(targetFrame);
        if (!result.ok) return;
        gestureRef.resizePlan = result.plan;
        const previewSpec = buildParamBlockRenderSpec({
            blocks: previewSpecBlocks(result.plan),
            param: editParam,
            valueMin: bounds.min,
            valueMax: bounds.max,
            valueToY: (value, heightPx) => valueToY(editParam, value, heightPx),
            colors: paramBlockSpecColors,
            curveOwned: paramBlockViewRef.current !== null,
        });
        kernelDataRef.current.paramBlocks = previewSpec;
        publishParamBlockVisualTransaction("resize", previewSpec);
        invalidate();
    };
    const resizeGesture = startPointerGesture({
        pointerId: hit.pointerId,
        captureTarget: hit.captureTarget,
        onMove: (event) => {
            if ((event.buttons & 1) !== 1) {
                resizeGesture.end();
                return;
            }
            const dx = event.clientX - gestureRef.pointerClientX;
            if (!activateResize) {
                if (Math.abs(dx) < 3 && event.pointerType === "mouse") {
                    return;
                }
                activateResize = true;
            }
            lastResizeEvent = event;
            hit.edgeScroll?.track(event.clientX, event.clientY, (clientX) => {
                const source = lastResizeEvent;
                if (source === null) return;
                // 边缘滚动的回放已经用当前事件画过一次；刷新它挂起的
                // 合帧状态，免得提交时再拿旧的 lastResizeEvent 重放。
                resizeReplay.cancel();
                applyResizeAt({
                    clientX,
                    ctrlKey: source.ctrlKey,
                    shiftKey: source.shiftKey,
                    altKey: source.altKey,
                    metaKey: source.metaKey,
                });
            });
            if (resizePendingImmediate) {
                resizePendingImmediate = false;
                applyResizeAt(event);
                return;
            }
            scheduleResize();
        },
        onEnd: (reason) => {
            // 提交读 gestureRef.resizePlan：挂起的预览帧先同步冲刷，
            // 漏冲刷会把最后一段位移丢掉。取消路径不提交，丢弃挂起帧。
            if (reason === "up" && activateResize) {
                flushResize();
            } else {
                resizeReplay.cancel();
            }
            const plan = gestureRef.resizePlan;
            if (reason === "up" && activateResize && plan !== null) {
                publishParamBlockVisualTransaction(
                    "resize",
                    buildParamBlockRenderSpec({
                        blocks: previewSpecBlocks(plan),
                        param: editParam,
                        valueMin: bounds.min,
                        valueMax: bounds.max,
                        valueToY: (value, heightPx) => valueToY(editParam, value, heightPx),
                        colors: paramBlockSpecColors,
                        curveOwned: paramBlockViewRef.current !== null,
                    }),
                );
                const state = paramBlockStateRef.current;
                const next: ParamBlockState = { ...state, editSet: plan.edits };
                setParamBlockState(next);
                paramBlockVisualTransactionRef.current = adoptParamBlockVisualStructureAfterEdits(
                    paramBlockVisualTransactionRef.current,
                    next.editSet,
                );
                persistParamBlockEdits(next);
                if (plan.removedIds.includes(gestureRef.blockId)) {
                    paramBlockAnchorRef.current = null;
                }
                const remainingIds = new Set(
                    plan.viewAfter.blocks.map((block) => logicalBlockId(block)),
                );
                if ([...resizeSelectedIds].some((id) => !remainingIds.has(id))) {
                    const ranges = plan.viewAfter.blocks
                        .filter((block) => resizeSelectedIds.has(logicalBlockId(block)))
                        .flatMap((block) =>
                            logicalFrameRangesFromView(plan.viewAfter.blocks, block.id),
                        );
                    setParamBlockSelection(normalizeSelection(ranges));
                }
                for (const warning of plan.warnings) {
                    reportParamBlockDiagnostic({
                        code: warning,
                        gesture: "resize",
                        rootTrackId,
                        blockId: gestureRef.blockId,
                        frame: gestureRef.targetFrame,
                        edge: gestureRef.edge,
                    });
                }
            }
            hit.edgeScroll?.stop();
            paramBlockResizeRef.current = null;
            bumpParamBlockStructure();
            invalidate();
            clearParamBlockSnapHighlight();
        },
        registerEnd: hit.setActivePointerGestureEnd,
        clearEnd: hit.clearActivePointerGestureEnd,
    });
    return { handled: true, seekOnClick: false };
}
