/**
 * Gesture target resolution for block resize / create / split (snap and limits).
 * Split out of `../paramBlocks.ts`; importers keep using that module.
 */

import { canSplitParamBlockAtFrame } from "../paramBlockGesture";
import { toFrame, type ParamBlockSourceClip } from "../paramBlockProjection";
import { type ParamBlockEditSet } from "../paramBlockTypes";
import { finite } from "./materialize";
import {
    type ParamBlock,
    type ParamBlockResizePlan,
    type ParamBlockResizeNeighborPlan,
} from "../paramBlocks";

/** 块边缘延展的实时网格吸附 + 最小宽度 / 邻居边界约束。 */
export function resolveParamBlockResizeTarget(args: {
    readonly edge: "left" | "right";
    readonly startSec: number;
    readonly endSec: number;
    readonly rawTargetSec: number;
    readonly snapToGrid: (sec: number) => number;
    /** 原始指针边界：即使吸附后落在限制之外，也允许联动压缩邻居。 */
    readonly unclampedTargetSec?: number;
    readonly minBlockSec: number;
    readonly neighborStartSec?: number | null;
    readonly neighborEndSec?: number | null;
}): number {
    const minSec = Math.max(1e-6, finite(args.minBlockSec, MIN_AUTO_BLOCK_SEC));
    /*
     * `unclampedTargetSec` 是未受邻居限制的指针端点。吸附永远基于它，而不是
     * 上一帧已钳制的 target；否则越靠近邻居，吸附结果越会被拉回旧边界。
     */
    const raw =
        args.unclampedTargetSec !== undefined && Number.isFinite(args.unclampedTargetSec)
            ? args.unclampedTargetSec
            : args.rawTargetSec;
    const snapped = finite(args.snapToGrid(raw), raw);
    const plan = resolveParamBlockResizePlan({
        edge: args.edge,
        blockStartSec: args.startSec,
        blockEndSec: args.endSec,
        targetSec: snapped,
        neighbor:
            args.neighborStartSec != null && args.neighborEndSec != null
                ? {
                      startSec: args.neighborStartSec,
                      endSec: args.neighborEndSec,
                  }
                : null,
        minBlockSec: minSec,
    });
    return args.edge === "left" ? plan.block.startSec : plan.block.endSec;
}

/**
 * 只有 active gesture / 等待提交交接的事务才能持有拖动快照。
 * 旧实现还在 paramViewKey === snapshotKey 时返回 true；撤销或 Clip 编辑后
 * 这个 key 可能保持不变，旧快照就会在无事务状态下继续覆盖 canonical。
 */
export function shouldUseParamBlockDragSnapshotForRender(args: {
    readonly snapshotKey: string;
    readonly paramViewKey: string | null;
    /** A live gesture owns its frozen window even if a background fetch rekeys paramView. */
    readonly gestureActive: boolean;
    readonly commitHeld: boolean;
}): boolean {
    void args.snapshotKey;
    void args.paramViewKey;
    return args.gestureActive || args.commitHeld;
}

/**
 * 普通块平移必须继续读取实时曲线中心；只有 Alt 音高缩放才允许锁住中心，
 * 因为缩放会改变块内起伏而不改变块应有的代表音高。
 */
function resolveParamBlockResizePlan(args: {
    readonly blockId?: string;
    readonly edge: "left" | "right";
    readonly blockStartSec: number;
    readonly blockEndSec: number;
    readonly targetSec: number;
    /** 同方向全部候选块；会按目标区间筛出真正受影响的块。 */
    readonly neighbors?: readonly (
        | ParamBlock
        | {
              readonly id?: string;
              readonly startSec: number;
              readonly endSec: number;
          }
    )[];
    /** 兼容单邻居调用。 */
    readonly neighbor?:
        | {
              readonly id?: string;
              readonly startSec: number;
              readonly endSec: number;
          }
        | ParamBlock
        | null;
    readonly minBlockSec: number;
}): ParamBlockResizePlan {
    const minSec = Math.max(1e-6, finite(args.minBlockSec, MIN_AUTO_BLOCK_SEC));
    const blockStart = Math.min(args.blockStartSec, args.blockEndSec);
    const blockEnd = Math.max(args.blockStartSec, args.blockEndSec);
    const target = finite(args.targetSec, args.edge === "left" ? blockStart : blockEnd);
    const candidates = [
        ...(args.neighbors ?? []),
        ...(args.neighbor === null || args.neighbor === undefined ? [] : [args.neighbor]),
    ]
        .filter(
            (candidate, index, all) =>
                all.findIndex(
                    (other) =>
                        "id" in other &&
                        "id" in candidate &&
                        other.id !== undefined &&
                        other.id === candidate.id,
                ) === index,
        )
        .filter((candidate) =>
            args.edge === "right"
                ? candidate.startSec >= blockEnd - 1e-6
                : candidate.endSec <= blockStart + 1e-6,
        )
        .sort((a, b) => (args.edge === "right" ? a.startSec - b.startSec : b.endSec - a.endSec));
    if (args.edge === "right") {
        const lower = blockStart + minSec;
        // 右侧没有硬上限：拖过整块时可继续向前吞并后续块。
        const blockNextEnd = Math.max(lower, target);
        const removeBlock = blockNextEnd <= lower + 1e-9;
        const neighbors: ParamBlockResizeNeighborPlan[] = [];
        if (!removeBlock) {
            for (const candidate of candidates) {
                if (blockNextEnd <= candidate.startSec + 1e-9) continue;
                const removed =
                    blockNextEnd >= candidate.endSec - 1e-9 ||
                    candidate.endSec - blockNextEnd < minSec - 1e-9;
                neighbors.push({
                    id:
                        "id" in candidate && candidate.id !== undefined
                            ? candidate.id
                            : `neighbor:${candidate.startSec}`,
                    startSec: removed ? candidate.startSec : blockNextEnd,
                    endSec: candidate.endSec,
                    remove: removed,
                });
            }
        }
        return {
            block: { startSec: blockStart, endSec: blockNextEnd },
            neighbors,
            removeBlock,
        };
    }
    const upper = blockEnd - minSec;
    const blockNextStart = Math.min(upper, target);
    const removeBlock = blockNextStart >= upper - 1e-9;
    const neighbors: ParamBlockResizeNeighborPlan[] = [];
    if (!removeBlock) {
        for (const candidate of candidates) {
            if (blockNextStart >= candidate.endSec - 1e-9) continue;
            const removed =
                blockNextStart <= candidate.startSec + 1e-9 ||
                blockNextStart - candidate.startSec < minSec - 1e-9;
            neighbors.push({
                id:
                    "id" in candidate && candidate.id !== undefined
                        ? candidate.id
                        : `neighbor:${candidate.startSec}`,
                startSec: candidate.startSec,
                endSec: removed ? candidate.endSec : blockNextStart,
                remove: removed,
            });
        }
    }
    return {
        block: { startSec: blockNextStart, endSec: blockEnd },
        neighbors,
        removeBlock,
    };
}

/** 创建块：按指针横向位移得到吸附后的区间，粘贴到网格线而不是松手才对齐。 */
export function resolveParamBlockCreateSpan(args: {
    readonly framePeriodMs?: number;
    readonly anchorSec: number;
    readonly pointerSec: number;
    readonly snapToGrid: (sec: number) => number;
    readonly snapEnabled: boolean;
    readonly minBlockSec: number;
}): { readonly startSec: number; readonly endSec: number } {
    if (args.framePeriodMs) {
        const fp = args.framePeriodMs / 1000;
        const snap = (sec: number) =>
            Math.max(0, Math.round((args.snapEnabled ? args.snapToGrid(sec) : sec) / fp));
        const anchor = snap(args.anchorSec);
        let target = snap(args.pointerSec);
        if (target === anchor) target = anchor + 1;
        return { startSec: Math.min(anchor, target) * fp, endSec: Math.max(anchor, target) * fp };
    }
    const minSec = Math.max(1e-6, finite(args.minBlockSec, MIN_AUTO_BLOCK_SEC));
    const snap = (sec: number): number =>
        args.snapEnabled ? finite(args.snapToGrid(sec), sec) : sec;
    const anchor = snap(args.anchorSec);
    let target = snap(args.pointerSec);
    if (Math.abs(target - anchor) < minSec) {
        target = anchor + (target < anchor ? -minSec : minSec);
    }
    const startSec = Math.min(anchor, target);
    const endSec = Math.max(anchor, target);
    return { startSec, endSec };
}

/**
 * 播放头处的块 —— 切分的**唯一操作数**。
 *
 * 块在时间上互不重叠，所以播放头最多落在一个块里：操作数天然唯一，不需要
 * 也不应该读"当前选中了哪个块"。解析不到就是"现在没有可切的块"，调用方
 * 必须静默返回（与音频块的分割 / 编组一致）。
 *
 * 只接受**严格内部**：正好落在边界上切出来会是 0 长块。
 */
export function resolveParamBlockSplitTarget(
    blocks: readonly ParamBlock[],
    splitSec: number,
    framePeriodMs: number,
): ParamBlock | null {
    if (!Number.isFinite(splitSec)) return null;
    const frame = toFrame(splitSec, framePeriodMs);
    return (
        blocks.find(
            (block) =>
                block.projected !== undefined &&
                frame > block.projected.startFrame &&
                frame < block.projected.endFrameExclusive,
        ) ?? null
    );
}

/**
 * 播放头处**可切**的块：位置解析 + 编组块排除。
 *
 * 菜单禁用态与快捷键动作必须共用这一份判据 —— 各写一遍的话，编组块会出现在
 * "菜单可点、点了没反应"的错位状态。编组块的几何是若干源域区间的联合，
 * 切开没有唯一解（当前内核已支持组递归切分）。
 */
export function resolveSplittableParamBlockAt(
    blocks: readonly ParamBlock[],
    splitSec: number,
    framePeriodMs: number,
    context?: {
        readonly clips: readonly ParamBlockSourceClip[];
        readonly edits: ParamBlockEditSet;
    },
): ParamBlock | null {
    const target = resolveParamBlockSplitTarget(blocks, splitSec, framePeriodMs);
    if (target === null) return null;
    if (context === undefined) return target;
    const frame = toFrame(splitSec, framePeriodMs);
    if (target.projected === undefined) return null;
    return canSplitParamBlockAtFrame({
        clips: context.clips,
        edits: context.edits,
        framePeriodMs,
        block: target.projected,
        frame,
    })
        ? target
        : null;
}

/**
 * 切点是否严格落在该块内部（与 `splitProjectedBlock` 的边沿判定同一口径）。
 *
 * 用途是**约束磁吸**：切分点允许吸附，但磁吸结果一旦离开目标块就作废 ——
 * 相邻块的边界是候选之一，吸上去会正好切在边界上。
 */
export function isStrictlyInsideParamBlock(
    block: ParamBlock,
    splitSec: number,
    framePeriodMs: number,
): boolean {
    const projected = block.projected;
    if (projected === undefined || !Number.isFinite(splitSec)) return false;
    const frame = toFrame(splitSec, framePeriodMs);
    return frame > projected.startFrame && frame < projected.endFrameExclusive;
}

/** 切开位置：只在像素阈值内吸附；开关与 XOR 由调用方的 snapSec 统一决定。 */
export function resolveParamBlockSplitSec(args: {
    readonly sec: number;
    readonly snapSec: (sec: number) => number;
    readonly enabled: boolean;
    readonly pxPerSec: number;
    readonly thresholdPx: number;
    readonly snapToggleHeld?: boolean;
}): number {
    if (!args.enabled || !Number.isFinite(args.sec)) return args.sec;
    const snapped = args.snapSec(args.sec);
    const distancePx = Math.abs(snapped - args.sec) * Math.max(1, args.pxPerSec);
    return distancePx <= Math.max(0, args.thresholdPx) ? snapped : args.sec;
}

/** 自动块的最小宽度（秒）。 */
const MIN_AUTO_BLOCK_SEC = 0.02;
