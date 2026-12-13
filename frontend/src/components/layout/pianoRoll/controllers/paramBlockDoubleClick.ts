/**
 * Double-click on the param-block layer. A transition handle resets that transition
 * (local block state and committed curve); a block body is a no-op that only clears the
 * pending click candidate. Plain function: the panel model passes refs and callbacks.
 */
import type { MouseEvent as ReactMouseEvent, RefObject } from "react";
import { viewportPxToSec } from "../../renderKernel/timelineAxis.js";
import {
    hitTestParamBlockTransitionHandles,
    hitTestParamBlocks,
    setParamBlockTransition,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX,
    sortParamBlocksByTime,
    type ParamBlock,
    type ParamBlockEditResult,
    type ParamBlockState,
} from "../paramBlocks";
import type { ParamBlockSourceClip } from "../paramBlockProjection";
import type { ParamBlockView } from "../paramBlockTypes";
import type { PianoRollKernelHost } from "../kernel/host/pianoRollKernelHost";

/** A recent pointer-down on a block (see `paramBlockClickCandidateRef`). */
export type ParamBlockClickCandidate = { readonly blockId: string; readonly at: number };

/** Inputs of {@link handleParamBlockDoubleClick}. */
export type ParamBlockDoubleClickDeps = {
    readonly paramBlockToolActive: boolean;
    readonly suppressBlockDoubleClickUntilRef: RefObject<number>;
    readonly hostRef: RefObject<Pick<
        PianoRollKernelHost,
        "getAxis" | "getParamBlockHitRects"
    > | null>;
    readonly paramBlocksWithValues: readonly ParamBlock[];
    readonly paramBlockClickCandidateRef: RefObject<ParamBlockClickCandidate | null>;
    readonly paramBlockViewRef: RefObject<ParamBlockView | null>;
    readonly applyParamBlockEditRef: RefObject<((result: ParamBlockEditResult) => void) | null>;
    readonly paramBlockStateRef: RefObject<ParamBlockState>;
    readonly paramBlockSourceClipsRef: RefObject<readonly ParamBlockSourceClip[]>;
    readonly editParam: string;
    readonly persistBlockTransition: (
        left: ParamBlock,
        right: ParamBlock,
        widthSec: number,
    ) => Promise<void>;
    readonly persistPitchTransitionCurve: (
        left: ParamBlock,
        right: ParamBlock,
        widthSec: number,
        options?: { readonly restoreOriginal?: boolean },
    ) => Promise<void>;
    readonly invalidateParamBlockSpec: () => void;
    readonly paramBlockHitSlopPx: number;
};

/** How long a pointer-down candidate stays valid for the following double-click. */
const CLICK_CANDIDATE_TTL_MS = 700;

/**
 * 双击块 = 把整块音高归一到最近半音。切分保留右键菜单 / S 键。
 *
 * 参数块选择模式下 pointerdown 会接管指针，但左键不能调用 preventDefault，
 * 否则兼容 mouse 事件被抑制、dblclick 永远不派发。
 */
export function handleParamBlockDoubleClick(
    deps: ParamBlockDoubleClickDeps,
    event: ReactMouseEvent<HTMLCanvasElement>,
): void {
    const {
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
    } = deps;
    if (!paramBlockToolActive) return;
    if (performance.now() < suppressBlockDoubleClickUntilRef.current) {
        event.preventDefault();
        return;
    }
    const rect = event.currentTarget.getBoundingClientRect();
    const axis = hostRef.current?.getAxis();
    if (axis === undefined) return;
    const localX = event.clientX - rect.left;
    const localY = event.clientY - rect.top;
    /*
     * 双击手柄 = 恢复原始状态：
     * 1. 删除这条相接关系的 transitionSec 覆盖，块回到默认硬切换；
     * 2. 从当前相接点向两侧写回**提交态原曲线**，撤掉手柄扭曲。
     *
     * 必须先判手柄、再判块，否则手柄位于块顶上方，会被块体双击
     * 分支漏掉（或误当成“音高归一化”）。
     */
    const transitionHandle = hitTestParamBlockTransitionHandles({
        blocks: sortParamBlocksByTime(hostRef.current?.getParamBlockHitRects() ?? []),
        clientX: localX,
        localY,
        secToX: (value) => value * axis.pxPerSec - axis.scrollLeftPx,
        outsetPx: PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX,
        outsetYPx: PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX,
    });
    if (transitionHandle !== null) {
        const leftBlock = paramBlocksWithValues.find((item) => item.id === transitionHandle.leftId);
        const rightBlock = paramBlocksWithValues.find(
            (item) => item.id === transitionHandle.rightId,
        );
        if (leftBlock !== undefined && rightBlock !== undefined) {
            event.preventDefault();
            paramBlockClickCandidateRef.current = null;
            // 块层没有根轨道时没有可持久化的编辑集：只改本地状态。
            if (paramBlockViewRef.current === null)
                applyParamBlockEditRef.current?.(
                    setParamBlockTransition({
                        state: paramBlockStateRef.current,
                        left: leftBlock,
                        right: rightBlock,
                        transitionSec: 0,
                        clips: paramBlockSourceClipsRef.current,
                    }),
                );
            /*
             * 过渡曲线不是音频数据，撤销它需要写回提交态原值；
             * 宽度 0 的提交函数会同时清空 live 覆盖并按帧恢复
             * 相接点两侧的曲线。
             */
            if (editParam === "pitch") {
                void persistPitchTransitionCurve(leftBlock, rightBlock, 0, {
                    restoreOriginal: true,
                });
            } else {
                void persistBlockTransition(leftBlock, rightBlock, 0);
            }
            invalidateParamBlockSpec();
            return;
        }
    }
    const sec = viewportPxToSec(axis, localX);
    /*
     * 双击事件在参数块选择模式里可能被 pointerdown 的“选中 + 捕获”抢先处理；
     * 这里同时接受“本次指针下的实时矩形命中”和“刚刚按下的块候选”，
     * 后者只按稳定 block id 找到当前派生块，绝不使用过期的几何。
     */
    const framedHits = sortParamBlocksByTime(hostRef.current?.getParamBlockHitRects() ?? []);
    const hit = hitTestParamBlocks({
        blocks: framedHits,
        sec,
        localY,
        slopPx: paramBlockHitSlopPx,
    });
    const candidate = paramBlockClickCandidateRef.current;
    const candidateBlock =
        candidate === null || performance.now() - candidate.at > CLICK_CANDIDATE_TTL_MS
            ? null
            : (paramBlocksWithValues.find((item) => item.id === candidate.blockId) ?? null);
    const candidateHit =
        candidateBlock !== null && sec >= candidateBlock.startSec && sec <= candidateBlock.endSec
            ? candidateBlock
            : null;
    if (hit === null && candidateHit === null) return;
    /*
     * 双击块 = **无操作**。旧实现双击就做音高归一化 —— 一条不可逆的曲线
     * 重写：块内每个音高事件被拉到块均值，没有确认、没有预览，只能撤销
     * 找回。归一化仍保留在右键菜单与快捷键里（显式意图）。
     */
    paramBlockClickCandidateRef.current = null;
}
