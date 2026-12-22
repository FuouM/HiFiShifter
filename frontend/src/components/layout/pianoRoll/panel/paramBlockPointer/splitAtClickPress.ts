/**
 * Split-at-click press (modifier held over a block): split on click, fall back
 * to a normal block drag once the pointer leaves the dead zone.
 */

import type { ParamBlock } from "../../paramBlocks";
import { normalizeSelection } from "../../paramSelection";
import { paramBlockIdsInSelection, paramBlockLogicalFrameRanges } from "../../paramBlockSelection";
import { toFrame } from "../../paramBlockProjection";
import { logicalBlockId } from "../../paramBlockTypes";
import { resolveParamBlockModifierSnapshot } from "../../paramBlockModifierPolicy";
import type { ParamBlockPressContext, ParamBlockFramedHits } from "./types";
import type { ParamBlockPointerDownResult } from "../../gestures/pointerDeps";

export function handleParamBlockSplitAtClickPress(
    ctx: ParamBlockPressContext,
    locals: { readonly framedHits: ParamBlockFramedHits; readonly splitBlock: ParamBlock },
): ParamBlockPointerDownResult {
    const {
        paramBlockStateRef,
        selectionRef,
        paramBlockAnchorRef,
        selectedParamBlockIdSet,
        setParamBlockSelection,
        selectionFrameBlocks,
        paramBlockClickCandidateRef,
        setParamBlockContextMenu,
        beginBlockDrag,
        mergedKeybindings,
        splitParamBlockAtSecRef,
        suppressBlockDoubleClickUntilRef,
    } = ctx.deps;
    const { hit } = ctx;
    const { framedHits, splitBlock } = locals;

    const logicalId = logicalBlockId(splitBlock);
    const splitFrame = toFrame(hit.sec, paramBlockStateRef.current.framePeriodMs);
    const splitOriginalSelection = selectionRef.current;
    const splitOriginalAnchor = paramBlockAnchorRef.current;
    if (!selectedParamBlockIdSet.has(logicalId)) {
        setParamBlockSelection(
            normalizeSelection(paramBlockLogicalFrameRanges(selectionFrameBlocks, splitBlock.id)),
        );
    }
    paramBlockAnchorRef.current = { blockId: logicalId, frame: splitFrame };
    paramBlockClickCandidateRef.current = null;
    setParamBlockContextMenu(null);
    const dragSelection = paramBlockIdsInSelection(selectionFrameBlocks, selectionRef.current);
    const splitDragStarted = beginBlockDrag({
        anchorBlockId: splitBlock.id,
        clientX: hit.clientX,
        clientY: hit.clientY,
        contextMenu: false,
        pointerId: hit.pointerId,
        captureTarget: hit.captureTarget,
        setActivePointerGestureEnd: hit.setActivePointerGestureEnd,
        clearActivePointerGestureEnd: hit.clearActivePointerGestureEnd,
        pointerValue: hit.pointerValue,
        edgeScroll: hit.edgeScroll,
        selection: dragSelection,
        anchorValue: framedHits.find((block) => block.id === splitBlock.id)?.averageValue ?? null,
        centerValues: new Map(
            framedHits.flatMap((block) =>
                block.averageValue == null ? [] : [[block.id, block.averageValue] as const],
            ),
        ),
        shiftKey: hit.shiftKey,
        altKey: hit.altKey,
        ctrlKey: hit.ctrlKey,
        metaKey: hit.metaKey,
        onClickWithoutDrag: (event) => {
            const modifierEvent = {
                ctrlKey: event?.ctrlKey ?? hit.ctrlKey === true,
                shiftKey: event?.shiftKey ?? hit.shiftKey === true,
                altKey: event?.altKey ?? hit.altKey === true,
                metaKey: event?.metaKey ?? hit.metaKey === true,
            };
            const snapshot = resolveParamBlockModifierSnapshot({
                event: modifierEvent,
                keybindings: mergedKeybindings,
            });
            // 分割是“点击意图”：松开分割键后 pointerup 不再分割。
            if (!snapshot.splitAtClick) return;
            const ok = splitParamBlockAtSecRef.current?.({
                rawSec: hit.sec,
                targetBlockId: splitBlock.id,
                snapToggleHeld: snapshot.snapToggle,
                movePlayhead: false,
                selectResult: true,
                snapMode: "grid",
            });
            if (ok) {
                suppressBlockDoubleClickUntilRef.current = performance.now() + 500;
            } else {
                setParamBlockSelection(splitOriginalSelection);
                paramBlockAnchorRef.current = splitOriginalAnchor;
            }
        },
    });
    if (!splitDragStarted) return { handled: true, seekOnClick: false };
    return { handled: true, seekOnClick: false };
}
