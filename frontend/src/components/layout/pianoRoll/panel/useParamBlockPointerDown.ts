/**
 * `onParamBlockPointerDown` 的机械搬家产物。
 *
 * 【为什么 `paramBlockSpec` 用 thunk】它在模型里声明在指针回调之后
 * （`useParamBlockRenderSpec` 的返回值）。若按值放进 deps 对象，模型在调用本
 * hook 时会触发 TDZ；`() => paramBlockSpec` 只在手势真正发生时才读那个绑定，
 * 与原来 `useCallback` 闭包捕获同一渲染的绑定完全等价。
 */
import { useCallback } from "react";

import {
    firstBinding,
    isModifierActive,
    isNoneBinding,
} from "../../../../features/keybindings/keybindingsSlice";

import { resolveBlockPressPlan, type BlockClickMode } from "../paramBlockSelectionGesture";

import { toFrame } from "../paramBlockProjection";

import { startPointerGesture } from "../gestures/pointerGesture";

import {
    paramBlockEdgeCandidates,
    hitTestParamBlockEdges,
    hitTestParamBlockTransitionHandles,
    hitTestParamBlocksAtPoint,
    nearestParamBlockByTime,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX,
    sortParamBlocksByTime,
} from "../paramBlocks";

import type {
    ParamBlockPointerDownDeps,
    ParamBlockPointerHit,
    ParamBlockPressContext,
} from "./paramBlockPointer/types";
import { handleParamBlockContextMenuPress } from "./paramBlockPointer/contextMenuPress";
import { handleParamBlockSplitAtClickPress } from "./paramBlockPointer/splitAtClickPress";
import { handleParamBlockTransitionHandlePress } from "./paramBlockPointer/transitionHandlePress";
import { handleParamBlockBlankPress } from "./paramBlockPointer/blankPress";
import { handleParamBlockEdgePress } from "./paramBlockPointer/edgePress";
import { selectPianoRollSession } from "./panelSessionSubscription";

export type { ParamBlockPointerDownDeps } from "./paramBlockPointer/types";

export function useParamBlockPointerDown(deps: ParamBlockPointerDownDeps) {
    const {
        beginBlockDrag,
        blockPersistence,
        bumpParamBlockStructure,
        clearStaleBlockCentersAfterParamEdit,
        editParam,
        effectiveProjectScale,
        hostRef,
        invalidate,
        mergedKeybindings,
        paramBlockAnchorRef,
        paramBlockClickCandidateRef,
        paramBlockClips,
        paramBlockHitSlopPx,
        paramBlockSpec: getParamBlockSpec,
        paramBlockStateRef,
        paramBlockToolActive,
        paramBlockViewRef,
        paramBlockVisualTransactionRef,
        paramBlocksWithValues,
        paramViewRef,
        projectScaleAtSec,
        pxPerSecRef,
        rootTrackId,
        s,
        selectedParamBlockIdSet,
        selectedParamBlockIds,
        selectionFrameBlocks,
        selectionRef,
        setParamBlockContextMenu,
        setParamBlockSelection,
        store,
        tf,
    } = deps;
    const onParamBlockPointerDown = useCallback(
        (
            hit: ParamBlockPointerHit,
        ): import("../gestures/pointerDeps").ParamBlockPointerDownResult => {
            const paramBlockSpec = getParamBlockSpec();
            if (!paramBlockToolActive) return { handled: false };
            // 新手势优先：上一笔等待回读的视觉事务不能盖住本次按下。
            paramBlockVisualTransactionRef.current = null;
            /*
             * 块层未就绪 = 此刻做不了任何块操作。返回 `handled: false`，让指针
             * 落进参数块选择模式的空白分支（按设置移动播放头）—— 用户看到的是"点了一下、
             * 播放头动了"，而不是一条要读三秒的提示。
             */
            if (!blockPersistence.ready || !paramViewRef.current) return { handled: false };
            // 【手势时刻的活值】依赖数组刻意只挑低频标量（见下方 eslint-disable）；
            // tempoMap / tracks / 多选 / 播放头 / 整包 timelineSnap 这些"按下那一刻"
            // 必须最新的输入从 store 现读，不用渲染闭包里的旧值。
            const sLive = selectPianoRollSession(store.getState());
            const blockModifierActive = (
                action:
                    | "modifier.paramBlockSplitAtClick"
                    | "modifier.paramBlockCreate"
                    | "modifier.paramBlockCreateFlat",
            ): boolean => {
                const binding = firstBinding(mergedKeybindings[action]);
                return (
                    binding !== undefined &&
                    !isNoneBinding(binding) &&
                    isModifierActive(binding, {
                        ctrlKey: hit.ctrlKey === true,
                        shiftKey: hit.shiftKey === true,
                        altKey: hit.altKey === true,
                        metaKey: hit.metaKey === true,
                    })
                );
            };
            const splitAtClick = blockModifierActive("modifier.paramBlockSplitAtClick");
            const createBlock = blockModifierActive("modifier.paramBlockCreate");
            const createFlat = blockModifierActive("modifier.paramBlockCreateFlat");
            const pressCtx: ParamBlockPressContext = { deps, hit, paramBlockSpec, sLive };
            if (hit.contextMenu) return handleParamBlockContextMenuPress(pressCtx);
            const framedHits = sortParamBlocksByTime(
                hostRef.current?.getParamBlockHitRects() ?? [],
            );
            const edgeCandidateIds = new Set(
                paramBlockEdgeCandidates(paramBlocksWithValues).map((block) => block.id),
            );
            const noSnapKeyHeld = (event: {
                ctrlKey: boolean;
                shiftKey: boolean;
                altKey: boolean;
                metaKey?: boolean;
            }): boolean => {
                const noSnapKb = firstBinding(mergedKeybindings["modifier.clipNoSnap"]);
                return (
                    noSnapKb !== undefined &&
                    !isNoneBinding(noSnapKb) &&
                    isModifierActive(noSnapKb, event)
                );
            };
            const hitRect = hitTestParamBlocksAtPoint({
                blocks: framedHits,
                sec: hit.sec,
                localY: hit.localY,
                // 触控笔 / 触摸的指针更容易漂 2~3px；鼠标保持精确命中，避免点空白误选。
                slopPx:
                    hit.pointerType === "mouse"
                        ? Math.min(1, paramBlockHitSlopPx)
                        : paramBlockHitSlopPx,
            });
            /*
             * 手柄优先于块体：它画在右边界外侧，已经离开块矩形。若先做块体
             * 命中，手柄区域会被当成空白，后面的手柄手势永远进不去。
             * 手柄可见时即可拖，不要求块已经选中。
             */
            const axisForHandle = hostRef.current?.getAxis();
            const touchedHandle =
                axisForHandle === undefined
                    ? null
                    : hitTestParamBlockTransitionHandles({
                          blocks: framedHits,
                          clientX: hit.clientX - hit.captureTarget.getBoundingClientRect().left,
                          localY: hit.localY,
                          secToX: (sec) =>
                              sec * axisForHandle.pxPerSec - axisForHandle.scrollLeftPx,
                          outsetPx: PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX,
                          outsetYPx: PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX,
                      });
            const handleEdgeHit =
                axisForHandle === undefined
                    ? null
                    : hitTestParamBlockEdges({
                          blocks: framedHits.filter((rect) => edgeCandidateIds.has(rect.id)),
                          clientX: hit.clientX - hit.captureTarget.getBoundingClientRect().left,
                          localY: hit.localY,
                          secToX: (sec) =>
                              sec * axisForHandle.pxPerSec - axisForHandle.scrollLeftPx,
                          hitPx: 8,
                      });
            /*
             * 手柄圆点与左侧块的右边界共线，横向命中区必然覆盖那条伸缩热区。
             * 因此不能因为“命中了左块右边界”就放弃手柄；只有指针落在**另一块**
             * （通常是右邻居）的左边界附近，才应优先让边缘伸缩接管。
             */
            const handleStealsEdge =
                handleEdgeHit !== null &&
                touchedHandle !== null &&
                handleEdgeHit.block.id !== touchedHandle.leftId;
            /*
             * 手柄在右边界正上方；当它离右块的左边界很近时，用户真正想抓的
             * 可能是左边界。边缘（左/右边界）在这些位置优先：手柄只在
             * 不落在任何边缘热区内时才接管。
             */
            /*
             * Alt + 左键点击块内 = 在点击位置分割。它必须优先于边缘伸缩、
             * 过渡手柄与普通块拖动；拖动越过 3px 死区后由 beginBlockDrag
             * 自动取消“点击”回调，回到普通块拖动。
             */
            const splitBlock =
                hitRect !== null
                    ? (paramBlocksWithValues.find((block) => block.id === hitRect.id) ?? null)
                    : handleEdgeHit !== null
                      ? (paramBlocksWithValues.find(
                            (block) => block.id === handleEdgeHit.block.id,
                        ) ?? null)
                      : null;
            if (splitAtClick && !createFlat && splitBlock !== null)
                return handleParamBlockSplitAtClickPress(pressCtx, { framedHits, splitBlock });

            if (touchedHandle !== null && !handleStealsEdge && !hit.contextMenu) {
                const handled = handleParamBlockTransitionHandlePress(pressCtx, { touchedHandle });
                if (handled !== undefined) return handled;
            }
            /*
             * 宿主首帧尚未产出块几何时（工具刚切换 / 数据刚到），不能用空矩形
             * 集合当成“点在空白”。改为按时间就近命中，保证第一次点击就能选中，
             * 而不是要点两次。
             */
            const fallbackBlock =
                hitRect === null && framedHits.length === 0
                    ? nearestParamBlockByTime(
                          paramBlocksWithValues.map((block) => ({
                              id: block.id,
                              startSec: block.startSec,
                              endSec: block.endSec,
                          })),
                          hit.sec,
                          paramBlockHitSlopPx / Math.max(1, pxPerSecRef.current),
                      )
                    : null;
            const hitId = hitRect?.id ?? fallbackBlock?.id ?? null;
            if (hitId === null)
                return handleParamBlockBlankPress(pressCtx, { createBlock, createFlat });
            const fullBlock = paramBlocksWithValues.find((block) => block.id === hitId);
            if (fullBlock === undefined) return { handled: false };
            /* 命中优先级：手柄已在上方入口处理；这里只剩边缘缩放 > 块体。 */
            const axis = hostRef.current?.getAxis();
            const edgeHit =
                axis === undefined
                    ? null
                    : hitTestParamBlockEdges({
                          blocks: framedHits.filter(
                              (rect) => rect.id === fullBlock.id && edgeCandidateIds.has(rect.id),
                          ),
                          clientX: hit.clientX - hit.captureTarget.getBoundingClientRect().left,
                          localY: hit.localY,
                          secToX: (sec) => sec * axis.pxPerSec - axis.scrollLeftPx,
                          hitPx: 8,
                      });
            if (edgeHit !== null)
                return handleParamBlockEdgePress(pressCtx, { fullBlock, edgeHit, noSnapKeyHeld });
            /*
             * 按下计划：无修饰键按下已选块时保留整个选区，只有 pointerup
             * 且没有拖动时才把选区收敛成目标块。这样多选拖动不会在
             * pointerdown 阶段被 resolveBlockClickSelection 压成单选。
             */
            const framePeriodMsForClick =
                paramBlockViewRef.current?.framePeriodMs ??
                paramBlockStateRef.current.framePeriodMs;
            const targetFrame = toFrame(hit.sec, framePeriodMsForClick);
            const mode: BlockClickMode = hit.rangeSelect
                ? "range"
                : hit.multiSelect
                  ? "toggle"
                  : "replace";
            const press = resolveBlockPressPlan({
                blocks: selectionFrameBlocks,
                selection: selectionRef.current,
                anchor: paramBlockAnchorRef.current,
                targetBlockId: fullBlock.id,
                targetFrame,
                mode,
            });
            if (press.downSelection !== selectionRef.current) {
                setParamBlockSelection(press.downSelection);
            }
            if (press.downAnchor !== null) paramBlockAnchorRef.current = press.downAnchor;
            setParamBlockContextMenu(null);
            bumpParamBlockStructure();
            if (!hit.contextMenu) {
                paramBlockClickCandidateRef.current = {
                    blockId: fullBlock.id,
                    at: performance.now(),
                };
            }
            if (!press.startsDrag) {
                /*
                 * Ctrl 移除在按下时已经生效，不需要再启动拖动；Shift 在空选区上
                 * 点击则只等待 pointerup 应用范围选择。这里用一个轻量点击手势
                 * 保证“延迟到松手”的语义，同时不产生任何持久化写入。
                 */
                if (press.clickSelection === null) return { handled: true, seekOnClick: false };
                let clickGesture: ReturnType<typeof startPointerGesture> | null = null;
                let handedOff = false;
                const startX = hit.clientX;
                const startY = hit.clientY;
                clickGesture = startPointerGesture({
                    pointerId: hit.pointerId,
                    captureTarget: hit.captureTarget,
                    onMove: (event) => {
                        if (handedOff) return;
                        if (Math.hypot(event.clientX - startX, event.clientY - startY) < 3) return;
                        handedOff = true;
                        clickGesture?.end("cancel");
                        void beginBlockDrag({
                            anchorBlockId: fullBlock.id,
                            clientX: event.clientX,
                            clientY: event.clientY,
                            contextMenu: hit.contextMenu,
                            pointerId: hit.pointerId,
                            captureTarget: hit.captureTarget,
                            setActivePointerGestureEnd: hit.setActivePointerGestureEnd,
                            clearActivePointerGestureEnd: hit.clearActivePointerGestureEnd,
                            pointerValue: hit.pointerValue,
                            edgeScroll: hit.edgeScroll,
                            selection: press.dragIds.length > 0 ? press.dragIds : [fullBlock.id],
                            anchorValue:
                                framedHits.find((block) => block.id === hitId)?.averageValue ??
                                null,
                            centerValues: new Map(
                                framedHits.flatMap((block) =>
                                    block.averageValue == null
                                        ? []
                                        : [[block.id, block.averageValue] as const],
                                ),
                            ),
                            shiftKey: hit.shiftKey,
                            altKey: hit.altKey,
                            ctrlKey: hit.ctrlKey,
                            metaKey: hit.metaKey,
                        });
                    },
                    onEnd: (reason) => {
                        if (handedOff) return;
                        if (reason === "up") setParamBlockSelection(press.clickSelection);
                    },
                    registerEnd: hit.setActivePointerGestureEnd,
                    clearEnd: hit.clearActivePointerGestureEnd,
                });
                return { handled: true, seekOnClick: false };
            }
            const dragStarted = beginBlockDrag({
                anchorBlockId: fullBlock.id,
                clientX: hit.clientX,
                clientY: hit.clientY,
                contextMenu: hit.contextMenu,
                pointerId: hit.pointerId,
                captureTarget: hit.captureTarget,
                setActivePointerGestureEnd: hit.setActivePointerGestureEnd,
                clearActivePointerGestureEnd: hit.clearActivePointerGestureEnd,
                pointerValue: hit.pointerValue,
                edgeScroll: hit.edgeScroll,
                selection: press.dragIds.length > 0 ? press.dragIds : [fullBlock.id],
                anchorValue: framedHits.find((block) => block.id === hitId)?.averageValue ?? null,
                centerValues: new Map(
                    framedHits.flatMap((block) =>
                        block.averageValue == null ? [] : [[block.id, block.averageValue] as const],
                    ),
                ),
                shiftKey: hit.shiftKey,
                altKey: hit.altKey,
                ctrlKey: hit.ctrlKey,
                metaKey: hit.metaKey,
                onClickWithoutDrag:
                    press.clickSelection === null
                        ? undefined
                        : () => setParamBlockSelection(press.clickSelection),
            });
            if (!dragStarted && press.clickSelection !== null) {
                setParamBlockSelection(press.clickSelection);
            }
            return { handled: true, seekOnClick: true };
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps -- paramBlockSpec 作为事件期几何读取；加入依赖会让手势在预览帧重建。
        [
            editParam,
            beginBlockDrag,
            clearStaleBlockCentersAfterParamEdit,
            mergedKeybindings,
            selectedParamBlockIdSet,
            bumpParamBlockStructure,
            invalidate,
            paramBlockClips,
            paramBlockToolActive,
            blockPersistence.ready,
            paramBlocksWithValues,
            rootTrackId,
            pxPerSecRef,
            selectedParamBlockIds,
            selectionFrameBlocks,
            setParamBlockSelection,
            store,
            s.bpm,
            s.paramBlockFollowPitch,
            s.project.gridSize,
            s.project.timeSignatureDenominator,
            s.timelineSnap.enabled,
            blockPersistence,
            effectiveProjectScale,
            projectScaleAtSec,
            s.pitchSnapEnabled,
            s.pitchSnapToleranceCents,
            s.pitchSnapUnit,
            tf,
        ],
    );
    return onParamBlockPointerDown;
}
