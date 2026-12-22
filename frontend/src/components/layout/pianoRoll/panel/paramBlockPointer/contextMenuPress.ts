/**
 * Right-button press on the parameter-block layer: select the block under the
 * pointer, then hand off to the amplitude morph gesture (or open the context menu).
 */

import type { ParamSelection } from "../../paramSelection";
import { seekPlayhead } from "../../../../../features/session/thunks/transportThunks";
import { setPlayheadSec } from "../../../../../features/session/slices/transportSlice";
import { normalizeSelection } from "../../paramSelection";
import { expandParamBlockSelection, paramBlockLogicalFrameRanges } from "../../paramBlockSelection";
import { resolveBlockAnchor } from "../../paramBlockSelectionGesture";
import { selectionForRangeDrag } from "../../paramSelectionDrag";
import { toFrame } from "../../paramBlockProjection";
import { logicalBlockId } from "../../paramBlockTypes";
import { startPointerGesture } from "../../gestures/pointerGesture";
import { armRightDragContextMenuGuard } from "../../../../../utils/rightDragContextMenuGuard";
import {
    clearParamBlockValues,
    hitTestParamBlockEdges,
    hitTestParamBlockTransitionHandles,
    hitTestParamBlocksAtPoint,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX,
    sortParamBlocksByTime,
} from "../../paramBlocks";
import type { ParamBlockPressContext } from "./types";
import type { ParamBlockPointerDownResult } from "../../gestures/pointerDeps";

export function handleParamBlockContextMenuPress(
    ctx: ParamBlockPressContext,
): ParamBlockPointerDownResult {
    const {
        paramBlockViewRef,
        paramBlockClickCandidateRef,
        setParamBlockContextMenu,
        hostRef,
        paramBlockHitSlopPx,
        paramBlocksWithValues,
        selectedParamBlockIdSet,
        setParamBlockSelection,
        selectionFrameBlocks,
        paramBlockAnchorRef,
        selectionRef,
        beginParamBlockMorphRef,
        paramBlockStateRef,
        setParamBlockState,
        blockPersistence,
        editParam,
        dispatch,
        publishParamValuePreview,
    } = ctx.deps;
    const { hit, sLive } = ctx;

    const layout = paramBlockViewRef.current;
    if (!layout) return { handled: true, seekOnClick: false };
    paramBlockClickCandidateRef.current = null;
    setParamBlockContextMenu(null);
    const fp = layout.framePeriodMs;
    const framedHits = sortParamBlocksByTime(hostRef.current?.getParamBlockHitRects() ?? []);
    const rightHitRect = hitTestParamBlocksAtPoint({
        blocks: framedHits,
        sec: hit.sec,
        localY: hit.localY,
        slopPx:
            hit.pointerType === "mouse" ? Math.min(1, paramBlockHitSlopPx) : paramBlockHitSlopPx,
    });
    const axisForRight = hostRef.current?.getAxis();
    const rightEdgeHit =
        axisForRight === undefined
            ? null
            : hitTestParamBlockEdges({
                  blocks: framedHits,
                  clientX: hit.clientX - hit.captureTarget.getBoundingClientRect().left,
                  localY: hit.localY,
                  secToX: (sec) => sec * axisForRight.pxPerSec - axisForRight.scrollLeftPx,
                  hitPx: 8,
              });
    const rightTransition =
        axisForRight === undefined
            ? null
            : hitTestParamBlockTransitionHandles({
                  blocks: framedHits,
                  clientX: hit.clientX - hit.captureTarget.getBoundingClientRect().left,
                  localY: hit.localY,
                  secToX: (sec) => sec * axisForRight.pxPerSec - axisForRight.scrollLeftPx,
                  outsetPx: PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX,
                  outsetYPx: PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX,
              });
    const rightBlockId =
        rightHitRect?.id ?? rightEdgeHit?.block.id ?? rightTransition?.leftId ?? null;
    const rightBlock =
        rightBlockId === null
            ? null
            : (paramBlocksWithValues.find((block) => block.id === rightBlockId) ?? null);
    if (rightBlock !== null) {
        const logicalId = logicalBlockId(rightBlock);
        const frame = toFrame(hit.sec, fp);
        if (!selectedParamBlockIdSet.has(logicalId)) {
            setParamBlockSelection(
                normalizeSelection(
                    paramBlockLogicalFrameRanges(selectionFrameBlocks, rightBlock.id),
                ),
            );
        }
        paramBlockAnchorRef.current = { blockId: logicalId, frame };
        const rawSelection = selectionRef.current;
        const expanded =
            rawSelection === null ? [] : expandParamBlockSelection(layout.blocks, rawSelection);
        const morphSelection = expanded.length > 0 ? normalizeSelection(expanded) : rawSelection;
        if (morphSelection !== rawSelection) setParamBlockSelection(morphSelection);
        beginParamBlockMorphRef.current({
            selection: morphSelection ?? [],
            nativeEvent: hit.nativeEvent,
            clientX: hit.clientX,
            clientY: hit.clientY,
            pointerId: hit.pointerId,
            captureTarget: hit.captureTarget,
            onContextMenu: (x, y) => setParamBlockContextMenu({ x, y }),
            commitAmplitude: async (segments, authority) => {
                /*
                 * One backend transaction for both the transformed
                 * curve and the cleared pitch centers. Splitting this
                 * into upload + checkpoint=false used to create a
                 * second write that could land after undo.
                 */
                const state = clearParamBlockValues(paramBlockStateRef.current, [
                    ...selectedParamBlockIdSet,
                ]);
                if (state !== paramBlockStateRef.current) {
                    setParamBlockState(state);
                }
                await blockPersistence.commit(
                    state,
                    true,
                    segments.map((segment) => ({ ...segment, param: editParam })),
                    authority,
                    "amplitude",
                );
            },
        });
        return { handled: true, seekOnClick: false };
    }
    const originalSelection = selectionRef.current;
    const anchorFrame = toFrame(hit.sec, fp);
    let dragging = false;
    let lastX = hit.clientX;
    const setRegion = (region: ParamSelection | null) => {
        const expanded = region === null ? null : expandParamBlockSelection(layout.blocks, region);
        const next = expanded !== null && expanded.length > 0 ? expanded : region;
        setParamBlockSelection(next);
    };
    const seekFollowingPointer = (clientX: number) => {
        if (!sLive.paramEditorSeekPlayheadEnabled) return;
        const sec = hit.secAtClientX(clientX);
        dispatch(setPlayheadSec(sec));
        void dispatch(seekPlayhead(sec));
    };
    const update = (clientX: number, seek: boolean) => {
        lastX = clientX;
        if (!dragging && Math.abs(clientX - hit.clientX) < 3) return;
        dragging = true;
        const pointerFrame = toFrame(hit.secAtClientX(clientX), fp);
        setRegion(
            selectionForRangeDrag({
                base: originalSelection,
                anchorFrame,
                pointerFrame,
                mode: "add",
            }),
        );
        if (seek) seekFollowingPointer(clientX);
    };
    startPointerGesture({
        pointerId: hit.pointerId,
        captureTarget: hit.captureTarget,
        onMove: (event) => {
            if ((event.buttons & 2) !== 2) return;
            hit.edgeScroll?.track(event.clientX, event.clientY, () => {
                update(lastX, true);
            });
            update(event.clientX, true);
        },
        onEnd: (reason, event) => {
            hit.edgeScroll?.stop();
            armRightDragContextMenuGuard();
            if (reason !== "up") {
                setParamBlockSelection(originalSelection);
                return;
            }
            if (event && dragging) update(event.clientX, true);
            if (dragging) {
                paramBlockAnchorRef.current = resolveBlockAnchor({
                    blocks: layout.blocks,
                    anchor: paramBlockAnchorRef.current,
                    selection: selectionRef.current,
                    playheadFrame: anchorFrame,
                });
                if (event) seekFollowingPointer(event.clientX);
                return;
            }
            setParamBlockContextMenu({
                x: event?.clientX ?? hit.clientX,
                y: event?.clientY ?? hit.clientY,
            });
            publishParamValuePreview(null);
        },
        registerEnd: hit.setActivePointerGestureEnd,
        clearEnd: hit.clearActivePointerGestureEnd,
    });
    return { handled: true, seekOnClick: false };
}
