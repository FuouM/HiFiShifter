/**
 * Press on the seam between two adjacent blocks: live transition-width preview
 * while dragging, persisted transition on release, Escape cancels.
 */

import { frontendLog } from "../../../../../services/frontendLog";
import { reportParamBlockWriteFailure } from "../paramBlockFailureReporting";
import { readPvRange } from "../../selectionEditData";
import { startPointerGesture } from "../../gestures/pointerGesture";
import { buildParamBlockTransitionPreview } from "../../paramBlocks";
import { seamReadoutText, type ParamBlockSeamHit } from "../../paramBlockSeam";
import { stampParamBlockCurveIntent } from "../../paramBlockPreviewRelease";
import { clearParamBlockSnapHighlight } from "../../paramBlockSnap";
import {
    isParamBlockSeamDragBeyondDeadzone,
    resolveParamBlockSeamGestureOutcome,
    resolveSeamHalfWidthFrames,
} from "../useParamBlockSeamDrag";
import type { ParamBlockPressContext } from "./types";
import type { ParamBlockPointerDownResult } from "../../gestures/pointerDeps";

export function handleParamBlockSeamPress(
    ctx: ParamBlockPressContext,
    locals: { readonly touchedSeam: ParamBlockSeamHit },
): ParamBlockPointerDownResult | undefined {
    const {
        paramBlocksWithValues,
        paramBlockClickCandidateRef,
        paramViewRef,
        paramBlockStateRef,
        hostRef,
        kernelDataRef,
        ensureLiveEditBase,
        resetLiveEditPreview,
        requestWaveformRepaint,
        applyDenseToLiveEdit,
        publishParamBlockVisualTransaction,
        publishParamValuePreview,
        tVars,
        invalidate,
        paramBlockVisualTransactionRef,
        invalidateParamBlockSpec,
        editParam,
        paramBlockDragSnapshotRef,
        persistPitchTransitionCurve,
        persistBlockTransition,
        rootTrackId,
        bumpRefreshToken,
    } = ctx.deps;
    const { hit, paramBlockSpec, sLive } = ctx;
    const { touchedSeam } = locals;

    const leftBlock = paramBlocksWithValues.find((block) => block.id === touchedSeam.seam.leftId);
    const rightBlock = paramBlocksWithValues.find((block) => block.id === touchedSeam.seam.rightId);
    if (leftBlock !== undefined && rightBlock !== undefined) {
        paramBlockClickCandidateRef.current = null;
        const framePeriodMs =
            paramViewRef.current?.framePeriodMs ?? paramBlockStateRef.current.framePeriodMs;
        const boundarySec = touchedSeam.seam.boundarySec;
        const boundaryFrame = Math.round((boundarySec * 1000) / framePeriodMs);
        const leftFrames = Math.max(
            1,
            Math.round(((leftBlock.endSec - leftBlock.startSec) * 1000) / framePeriodMs),
        );
        const rightFrames = Math.max(
            1,
            Math.round(((rightBlock.endSec - rightBlock.startSec) * 1000) / framePeriodMs),
        );
        const maxSeamFrames = Math.max(1, Math.floor(Math.min(leftFrames, rightFrames) / 2));
        const startFrames = Math.min(
            maxSeamFrames,
            Math.max(0, Math.round((touchedSeam.seam.halfWidthSec * 1000) / framePeriodMs)),
        );
        let targetFrames = startFrames;
        let started = false;
        let aborted = false;
        let lastClientX = hit.clientX;
        let lastClientY = hit.clientY;
        const startClientX = hit.clientX;
        const startClientY = hit.clientY;
        hit.captureTarget.setPointerCapture?.(hit.pointerId);

        /*
         * Freeze the two block centers and heights while the seam preview
         * changes the live curve. Without this the block follows its new
         * representative value and leaves the pointer behind.
         */
        const lockedLeftCenter = leftBlock.averageValue;
        const lockedRightCenter = rightBlock.averageValue;
        const lockedHeightPx =
            hostRef.current?.getParamBlockHitRects().find((rect) => rect.id === leftBlock.id)
                ?.heightPx ?? null;
        const seamBaseSpec = paramBlockSpec ?? kernelDataRef.current.paramBlocks ?? null;
        const transitionStartBase = (() => {
            const pv = paramViewRef.current;
            if (pv === null) return null;
            ensureLiveEditBase(pv);
            const leftMaxFrames = Math.max(
                1,
                Math.ceil(((leftBlock.endSec - leftBlock.startSec) * 1000) / framePeriodMs),
            );
            const rightMaxFrames = Math.max(
                1,
                Math.ceil(((rightBlock.endSec - rightBlock.startSec) * 1000) / framePeriodMs),
            );
            const readStart = Math.max(0, boundaryFrame - leftMaxFrames);
            const readEnd = Math.min(
                Math.round((rightBlock.endSec * 1000) / framePeriodMs) - 1,
                boundaryFrame + rightMaxFrames,
            );
            return {
                pv,
                base: readPvRange(pv, readStart, readEnd),
                readStart,
            };
        })();

        const applyTransitionPreview = (widthFrames: number) => {
            const frozen = transitionStartBase;
            const pv = paramViewRef.current;
            if (frozen === null || pv === null) return;
            // Each frame starts from the original preview base, otherwise a
            // shrinking width leaves the previous wider preview behind.
            resetLiveEditPreview(pv);
            if (widthFrames <= 0) {
                requestWaveformRepaint();
                return;
            }
            const segments = buildParamBlockTransitionPreview({
                boundaryFrame,
                widthFrames,
                targetValue: rightBlock.averageValue ?? leftBlock.averageValue ?? 60,
                leftStartFrame: Math.max(
                    0,
                    Math.floor((leftBlock.startSec * 1000) / framePeriodMs),
                ),
                rightEndFrame: Math.round((rightBlock.endSec * 1000) / framePeriodMs) - 1,
                leftValue: leftBlock.averageValue ?? 60,
                rightValue: rightBlock.averageValue ?? 60,
                paramView: {
                    startFrame: frozen.readStart,
                    stride: frozen.pv.stride,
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

        const applySeamSpec = (widthFrames: number) => {
            if (seamBaseSpec === null) return;
            const halfWidthSec = (widthFrames * framePeriodMs) / 1000;
            const nextSpec = {
                ...seamBaseSpec,
                blocks: seamBaseSpec.blocks.map((block) =>
                    block.id === touchedSeam.seam.leftId || block.id === touchedSeam.seam.rightId
                        ? {
                              ...block,
                              displayCenterValue:
                                  block.id === touchedSeam.seam.leftId
                                      ? lockedLeftCenter
                                      : lockedRightCenter,
                              displayHeightPx: lockedHeightPx,
                              centerPolicy: "locked" as const,
                          }
                        : block,
                ),
                seams: seamBaseSpec.seams.map((seam) =>
                    seam.key === touchedSeam.seam.key ? { ...seam, halfWidthSec } : seam,
                ),
                hoveredSeamKey: touchedSeam.seam.key,
            };
            kernelDataRef.current.paramBlocks = nextSpec;
            publishParamBlockVisualTransaction("transition", nextSpec);
        };

        const updateSeamAt = (clientX: number, clientY: number) => {
            const pointerSec = hit.secAtClientX(clientX);
            targetFrames = resolveSeamHalfWidthFrames({
                pointerSec,
                boundarySec,
                framePeriodMs,
                leftFrames,
                rightFrames,
            });
            applyTransitionPreview(targetFrames);
            applySeamSpec(targetFrames);
            if (sLive.showParamValuePopup) {
                publishParamValuePreview({
                    clientX,
                    clientY,
                    value: targetFrames * 2 * framePeriodMs,
                    displayText: seamReadoutText({
                        halfWidthSec: (targetFrames * framePeriodMs) / 1000,
                        tVars,
                    }),
                });
            }
            invalidate();
        };

        const restoreSeamPreview = () => {
            paramBlockVisualTransactionRef.current = null;
            const pvNow = paramViewRef.current;
            if (pvNow !== null) resetLiveEditPreview(pvNow);
            invalidateParamBlockSpec();
            invalidate();
        };

        let seamGesture: ReturnType<typeof startPointerGesture> | null = null;
        seamGesture = startPointerGesture({
            pointerId: hit.pointerId,
            captureTarget: hit.captureTarget,
            extra: [
                {
                    type: "keydown",
                    listener: (rawEvent: Event) => {
                        if ((rawEvent as KeyboardEvent).key !== "Escape") return;
                        rawEvent.preventDefault();
                        rawEvent.stopPropagation();
                        aborted = true;
                        seamGesture?.end("cancel");
                    },
                },
            ],
            onMove: (event) => {
                if ((event.buttons & 1) !== 1) {
                    seamGesture?.end("up", event);
                    return;
                }
                lastClientX = event.clientX;
                lastClientY = event.clientY;
                if (!started) {
                    if (
                        !isParamBlockSeamDragBeyondDeadzone(
                            { clientX: startClientX, clientY: startClientY },
                            { clientX: event.clientX, clientY: event.clientY },
                        )
                    )
                        return;
                    started = true;
                }
                hit.edgeScroll?.track(event.clientX, event.clientY, (clientX, clientY) => {
                    lastClientX = clientX;
                    lastClientY = clientY ?? lastClientY;
                    updateSeamAt(lastClientX, lastClientY);
                });
                updateSeamAt(lastClientX, lastClientY);
            },
            onEnd: (reason, event) => {
                hit.edgeScroll?.stop();
                if (sLive.showParamValuePopup) publishParamValuePreview(null);
                if (reason === "up" && event !== null) {
                    lastClientX = event.clientX;
                    lastClientY = event.clientY;
                    if (
                        !started &&
                        isParamBlockSeamDragBeyondDeadzone(
                            { clientX: startClientX, clientY: startClientY },
                            { clientX: event.clientX, clientY: event.clientY },
                        )
                    ) {
                        started = true;
                    }
                    if (started) updateSeamAt(lastClientX, lastClientY);
                }
                if (
                    resolveParamBlockSeamGestureOutcome({
                        reason,
                        aborted,
                        started,
                        startFrames,
                        targetFrames,
                    }) !== "commit"
                ) {
                    restoreSeamPreview();
                    clearParamBlockSnapHighlight();
                    invalidate();
                    return;
                }
                const finalSpec = kernelDataRef.current.paramBlocks ?? null;
                if (finalSpec !== null) {
                    publishParamBlockVisualTransaction("transition", finalSpec);
                    // Both pitch commits (width > 0 and the width-0 restore)
                    // write a curve; announce that so preview release waits
                    // for authority instead of releasing on unchanged geometry.
                    stampParamBlockCurveIntent(
                        paramBlockVisualTransactionRef.current,
                        editParam === "pitch",
                    );
                }
                paramBlockDragSnapshotRef.current = null;
                invalidateParamBlockSpec();
                const targetWidthSec = (targetFrames * framePeriodMs) / 1000;
                const transitionCommit =
                    editParam === "pitch"
                        ? targetFrames <= 0
                            ? persistPitchTransitionCurve(leftBlock, rightBlock, 0, {
                                  restoreOriginal: true,
                              })
                            : persistPitchTransitionCurve(leftBlock, rightBlock, targetWidthSec)
                        : persistBlockTransition(leftBlock, rightBlock, targetWidthSec);
                void transitionCommit.catch((error) => {
                    frontendLog("error", "[pianoRoll] seam commit failed", error);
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
                invalidate();
                clearParamBlockSnapHighlight();
            },
            registerEnd: hit.setActivePointerGestureEnd,
            clearEnd: hit.clearActivePointerGestureEnd,
        });
        return { handled: true, seekOnClick: false };
    }
    return undefined;
}
