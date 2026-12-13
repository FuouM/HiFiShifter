/**
 * Press on a block transition handle: live transition-width preview while
 * dragging, persisted transition on release.
 */

import { resolveBlockPressPlan } from "../../paramBlockSelectionGesture";
import { frontendLog } from "../../../../../services/frontendLog";
import { reportParamBlockWriteFailure } from "../paramBlockFailureReporting";
import { toFrame } from "../../paramBlockProjection";
import { readPvRange } from "../../selectionEditData";
import { startPointerGesture } from "../../gestures/pointerGesture";
import { buildParamBlockTransitionPreview } from "../../paramBlocks";
import { stampParamBlockCurveIntent } from "../../paramBlockPreviewRelease";
import { clearParamBlockSnapHighlight } from "../../paramBlockSnap";
import type { ParamBlockPressContext, ParamBlockTouchedHandle } from "./types";
import type { ParamBlockPointerDownResult } from "../../gestures/pointerDeps";

export function handleParamBlockTransitionHandlePress(
    ctx: ParamBlockPressContext,
    locals: { readonly touchedHandle: ParamBlockTouchedHandle },
): ParamBlockPointerDownResult | undefined {
    const {
        paramBlocksWithValues,
        selectionFrameBlocks,
        selectionRef,
        paramBlockAnchorRef,
        paramBlockStateRef,
        setParamBlockSelection,
        paramViewRef,
        hostRef,
        ensureLiveEditBase,
        applyDenseToLiveEdit,
        requestWaveformRepaint,
        kernelDataRef,
        publishParamBlockVisualTransaction,
        invalidate,
        paramBlockVisualTransactionRef,
        editParam,
        paramBlockDragSnapshotRef,
        invalidateParamBlockSpec,
        persistPitchTransitionCurve,
        persistBlockTransition,
        rootTrackId,
        resetLiveEditPreview,
        bumpRefreshToken,
    } = ctx.deps;
    const { hit, paramBlockSpec } = ctx;
    const { touchedHandle } = locals;

    const leftBlock = paramBlocksWithValues.find((block) => block.id === touchedHandle.leftId);
    const rightBlock = paramBlocksWithValues.find((block) => block.id === touchedHandle.rightId);
    if (leftBlock !== undefined && rightBlock !== undefined) {
        const transitionPress = resolveBlockPressPlan({
            blocks: selectionFrameBlocks,
            selection: selectionRef.current,
            anchor: paramBlockAnchorRef.current,
            targetBlockId: leftBlock.id,
            targetFrame: toFrame(hit.sec, paramBlockStateRef.current.framePeriodMs),
            mode: "replace",
        });
        if (transitionPress.downSelection !== selectionRef.current) {
            setParamBlockSelection(transitionPress.downSelection);
        }
        if (transitionPress.downAnchor !== null) {
            paramBlockAnchorRef.current = transitionPress.downAnchor;
        }
        hit.captureTarget.setPointerCapture?.(hit.pointerId);
        const startX = hit.clientX;
        const pointerStartSec = hit.secAtClientX(hit.clientX);
        const startWidth = Math.max(0, touchedHandle.widthSec);
        let targetWidth = startWidth;
        let activated = false;
        let lastClientX = startX;
        let lastTransitionEvent: globalThis.PointerEvent | null = null;
        const transitionFramePeriodMs = paramViewRef.current?.framePeriodMs ?? 5;
        /*
         * 手柄拖动只改过渡曲线，不改两个块的高度。
         * 手势开始时冻结两块代表值与行高，防止 live 主簇变化
         * 让块跟随新重心上下漂移；松手后由正式派生值接替。
         */
        const lockedLeftCenter = leftBlock.averageValue;
        const lockedRightCenter = rightBlock.averageValue;
        const lockedHeightPx =
            hostRef.current?.getParamBlockHitRects().find((rect) => rect.id === leftBlock.id)
                ?.heightPx ?? null;
        const transitionBoundaryFrame = Math.round(
            (rightBlock.startSec * 1000) / transitionFramePeriodMs,
        );
        const transitionStartBase = (() => {
            const pv = paramViewRef.current;
            if (pv === null) return null;
            ensureLiveEditBase(pv);
            // 过渡以相接点为对称中心：冻结两侧最大宽度内的原曲线。
            const leftMaxFrames = Math.max(
                1,
                Math.ceil(
                    ((leftBlock.endSec - leftBlock.startSec) * 1000) / transitionFramePeriodMs,
                ),
            );
            const rightMaxFrames = Math.max(
                1,
                Math.ceil(
                    ((rightBlock.endSec - rightBlock.startSec) * 1000) / transitionFramePeriodMs,
                ),
            );
            const readStart = Math.max(0, transitionBoundaryFrame - leftMaxFrames);
            const readEnd = Math.min(
                Math.round((rightBlock.endSec * 1000) / transitionFramePeriodMs) - 1,
                transitionBoundaryFrame + rightMaxFrames,
            );
            return {
                pv,
                base: readPvRange(pv, readStart, readEnd),
                readStart,
            };
        })();
        const applyTransitionPreview = (widthSec: number) => {
            const frozen = transitionStartBase;
            const pv = paramViewRef.current;
            if (frozen === null || pv === null) return;
            const source = frozen.pv;
            const widthFrames = Math.max(
                1,
                Math.round((widthSec * 1000) / transitionFramePeriodMs),
            );
            const segments = buildParamBlockTransitionPreview({
                boundaryFrame: transitionBoundaryFrame,
                widthFrames,
                targetValue: rightBlock.averageValue ?? leftBlock.averageValue ?? 60,
                leftStartFrame: Math.max(
                    0,
                    Math.floor((leftBlock.startSec * 1000) / transitionFramePeriodMs),
                ),
                rightEndFrame: Math.round((rightBlock.endSec * 1000) / transitionFramePeriodMs) - 1,
                leftValue: leftBlock.averageValue ?? 60,
                rightValue: rightBlock.averageValue ?? 60,
                paramView: {
                    startFrame: frozen.readStart,
                    stride: source.stride,
                    edit: frozen.base,
                },
            });
            for (const segment of segments) {
                applyDenseToLiveEdit(
                    pv,
                    segment.startFrame,
                    segment.values,
                    pv.startFrame,
                    segment.startFrame + segment.values.length - 1,
                    "draw",
                );
            }
            requestWaveformRepaint();
        };
        const transitionGesture = startPointerGesture({
            pointerId: hit.pointerId,
            captureTarget: hit.captureTarget,
            onMove: (event) => {
                if ((event.buttons & 1) !== 1) {
                    transitionGesture.end();
                    return;
                }
                const dx = event.clientX - startX;
                lastClientX = event.clientX;
                if (!activated) {
                    if (Math.abs(dx) < 3) return;
                    activated = true;
                }
                lastTransitionEvent = event;
                const applyTransitionAt = (clientX: number) => {
                    const pointerNowSec = hit.secAtClientX(clientX);
                    targetWidth = Math.max(
                        0,
                        Math.min(
                            (rightBlock.endSec - rightBlock.startSec) / 2,
                            startWidth + (pointerStartSec - pointerNowSec),
                        ),
                    );
                    const widthSpec = paramBlockSpec ?? kernelDataRef.current.paramBlocks ?? null;
                    if (widthSpec !== null) {
                        kernelDataRef.current.paramBlocks = {
                            ...widthSpec,
                            blocks: widthSpec.blocks.map((block) =>
                                block.id === touchedHandle.leftId ||
                                block.id === touchedHandle.rightId
                                    ? {
                                          ...block,
                                          displayCenterValue:
                                              block.id === touchedHandle.leftId
                                                  ? lockedLeftCenter
                                                  : lockedRightCenter,
                                          displayHeightPx: lockedHeightPx,
                                          centerPolicy: "locked",
                                      }
                                    : block,
                            ),
                        };
                    }
                    applyTransitionPreview(targetWidth);
                    /*
                     * 每次先写冻结块高 / 中心，再把新手柄宽度叠到同一份
                     * 规格上；从 ref 重读会在 React 重绘的间隙拿到旧手柄，
                     * 拉动时就会在两个宽度之间闪。
                     */
                    const liveSpec = kernelDataRef.current.paramBlocks ?? widthSpec ?? null;
                    if (liveSpec !== null) {
                        const nextSpec = {
                            ...liveSpec,
                            blocks: liveSpec.blocks.map((block) =>
                                block.id === touchedHandle.leftId
                                    ? {
                                          ...block,
                                          transitionHandle: {
                                              ...touchedHandle,
                                              widthSec: targetWidth,
                                          },
                                      }
                                    : block,
                            ),
                        };
                        kernelDataRef.current.paramBlocks = nextSpec;
                        publishParamBlockVisualTransaction("transition", nextSpec);
                    }
                    invalidate();
                };
                hit.edgeScroll?.track(event.clientX, event.clientY, (clientX) => {
                    applyTransitionAt(clientX);
                });
                applyTransitionAt(event.clientX);
            },
            onEnd: (reason, event) => {
                hit.edgeScroll?.stop();
                if (reason === "up" && !activated) {
                    const dx = lastClientX - startX;
                    if (Math.abs(dx) >= 3) {
                        activated = true;
                        const releaseEvent = event ?? lastTransitionEvent;
                        const pointerNowSec =
                            releaseEvent === null
                                ? pointerStartSec
                                : hit.secAtClientX(releaseEvent.clientX);
                        targetWidth = Math.max(
                            0,
                            Math.min(
                                (rightBlock.endSec - rightBlock.startSec) / 2,
                                startWidth + (pointerStartSec - pointerNowSec),
                            ),
                        );
                    }
                }
                if (reason === "up" && activated) {
                    const finalSpec = kernelDataRef.current.paramBlocks ?? null;
                    if (finalSpec !== null) {
                        publishParamBlockVisualTransaction("transition", finalSpec);
                        // 过渡几何不变：不在此刻宣布"要写曲线"就会被立刻释放。
                        stampParamBlockCurveIntent(
                            paramBlockVisualTransactionRef.current,
                            editParam === "pitch" && targetWidth > 1e-6,
                        );
                    }
                    paramBlockDragSnapshotRef.current = null;
                    invalidateParamBlockSpec();
                    const transitionCommit =
                        editParam === "pitch"
                            ? targetWidth <= 1e-6
                                ? persistPitchTransitionCurve(leftBlock, rightBlock, 0, {
                                      restoreOriginal: true,
                                  })
                                : persistPitchTransitionCurve(leftBlock, rightBlock, targetWidth)
                            : persistBlockTransition(leftBlock, rightBlock, targetWidth);
                    void transitionCommit.catch((error) => {
                        frontendLog("error", "[pianoRoll] transition commit failed", error);
                        reportParamBlockWriteFailure({
                            error,
                            gesture: "transition",
                            rootTrackId,
                        });
                        const pvNow = paramViewRef.current;
                        if (pvNow !== null) resetLiveEditPreview(pvNow);
                        bumpRefreshToken();
                        invalidate();
                    });
                } else {
                    const pvNow = paramViewRef.current;
                    if (pvNow !== null) resetLiveEditPreview(pvNow);
                }
                invalidate();
                clearParamBlockSnapHighlight();
            },
            registerEnd: hit.setActivePointerGestureEnd,
            clearEnd: hit.clearActivePointerGestureEnd,
        });
        return { handled: true, seekOnClick: false };
    }
}
