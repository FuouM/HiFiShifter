/**
 * Pointer hit tests for parameter blocks: bodies and edges.
 * Split out of `../paramBlocks.ts`; importers keep using that module.
 */

import { logicalBlockId } from "../paramBlockTypes";
import { finite } from "./materialize";
import { type ParamBlockHoverKind, type ParamBlock, type ParamBlockEdgeHit } from "../paramBlocks";

export function paramBlockCursorForHover(kind: ParamBlockHoverKind | null): string {
    if (kind === "left-edge" || kind === "right-edge") return "ew-resize";
    if (kind === "transition") return "ew-resize";
    if (kind === "body") return "grab";
    return "default";
}

/**
 * 组的可见 run 可能不连续。组的外边缘只在首/末 run；内部 run 的左右边界
 * 是子块边界，不是组边界，不能拿来触发“整个组”的伸缩。
 */
export function paramBlockEdgeCandidates(blocks: readonly ParamBlock[]): ParamBlock[] {
    const grouped = new Map<string, ParamBlock[]>();
    for (const block of blocks) {
        if (block.kind !== "grouped") continue;
        const id = logicalBlockId(block);
        const runs = grouped.get(id);
        if (runs === undefined) grouped.set(id, [block]);
        else runs.push(block);
    }
    return blocks.filter((block) => {
        if (block.kind !== "grouped") return true;
        const runs = grouped.get(logicalBlockId(block));
        if (runs === undefined || runs.length <= 1) return true;
        const startSec = Math.min(...runs.map((run) => run.startSec));
        const endSec = Math.max(...runs.map((run) => run.endSec));
        return (
            Math.abs(block.startSec - startSec) <= 1e-6 || Math.abs(block.endSec - endSec) <= 1e-6
        );
    });
}

/**
 * 块的左右边缘命中。
 *
 * 只按时间容差判断时，`pxPerSec` 很小会把“离边缘几像素”算成很大的秒数，
 * 窄块几乎整块都变成缩放热区。这里统一用**视口像素**：先把块左右端点投影成
 * x，再看指针 x 与哪一侧最近，并限制在热区半宽内。
 */
export function hitTestParamBlockEdges<
    T extends {
        readonly id: string;
        readonly startSec: number;
        readonly endSec: number;
        readonly topPx: number;
        readonly heightPx: number;
    },
>(args: {
    readonly blocks: readonly T[];
    readonly clientX: number;
    readonly localY: number;
    readonly secToX: (sec: number) => number;
    /** 单侧热区半宽（CSS px）。 */
    readonly hitPx?: number;
    /** 纵向允许超出块矩形的容差（CSS px）。 */
    readonly slopPx?: number;
    /** 只在指定块的端点内命中；hover 可传当前块，pointerdown 再按各自优先级筛选。 */
    readonly blockId?: string;
}): ParamBlockEdgeHit<T> | null {
    const hitPx = Math.max(1, finite(args.hitPx ?? 6, 6));
    const slop = Math.max(0, finite(args.slopPx ?? 4, 4));
    let best: { block: T; edge: "left" | "right"; distance: number } | null = null;
    for (let index = args.blocks.length - 1; index >= 0; index -= 1) {
        const block = args.blocks[index];
        if (block === undefined) continue;
        if (args.blockId !== undefined && block.id !== args.blockId) continue;
        if (args.localY < block.topPx - slop || args.localY > block.topPx + block.heightPx + slop) {
            continue;
        }
        const leftX = args.secToX(Math.min(block.startSec, block.endSec));
        const rightX = args.secToX(Math.max(block.startSec, block.endSec));
        /*
         * 窄块不能整块都变成边缘热区：热区按块宽收缩到 1/3，保证块体仍可拖动。
         * 宽块仍用固定 8px 热区。
         */
        const effectiveHitPx = Math.min(hitPx, Math.max(2, Math.abs(rightX - leftX) / 3));
        for (const edge of ["left", "right"] as const) {
            const edgeX = edge === "left" ? leftX : rightX;
            const distance = Math.abs(args.clientX - edgeX);
            if (distance > effectiveHitPx) continue;
            if (best === null || distance < best.distance - 1e-9) {
                best = { block, edge, distance };
            }
        }
    }
    return best === null ? null : { block: best.block, edge: best.edge };
}

/**
 * 块命中测试：必须同时落在时间区间与**可见矩形**内。
 *
 * 【为什么不能只按时间列判断】块有真实高度；只按 x 选中会让用户点到块外、
 * 甚至点到曲线空白处仍被当成选块，多选时尤其容易误操作。
 */
export function hitTestParamBlocks<
    T extends {
        readonly id: string;
        readonly startSec: number;
        readonly endSec: number;
        readonly topPx: number;
        readonly heightPx: number;
    },
>(args: {
    readonly blocks: readonly T[];
    readonly sec: number;
    readonly localY: number;
    /** 命中容差（CSS px）：细块比 1px 边框更容易点中。 */
    readonly slopPx?: number;
}): T | null {
    const sec = finite(args.sec, Number.NaN);
    const y = finite(args.localY, Number.NaN);
    if (!Number.isFinite(sec) || !Number.isFinite(y)) return null;
    const slop = Math.max(0, finite(args.slopPx ?? 2, 2));
    // 反向遍历：后绘制的块在上，命中优先给用户实际看到的那个。
    for (let index = args.blocks.length - 1; index >= 0; index -= 1) {
        const block = args.blocks[index];
        if (block === undefined) continue;
        const startSec = Math.min(block.startSec, block.endSec);
        const endSec = Math.max(block.startSec, block.endSec);
        const top = block.topPx;
        const bottom = block.topPx + block.heightPx;
        if (sec < startSec || sec > endSec) continue;
        if (y < top - slop || y > bottom + slop) continue;
        return block;
    }
    return null;
}

/** 同时间位置、不同纵向高度的重叠块：优先命中 y 距离最近的，而不是数组最后一个。 */
export function hitTestParamBlocksAtPoint<
    T extends {
        readonly id: string;
        readonly startSec: number;
        readonly endSec: number;
        readonly topPx: number;
        readonly heightPx: number;
    },
>(args: {
    readonly blocks: readonly T[];
    readonly sec: number;
    readonly localY: number;
    readonly slopPx?: number;
}): T | null {
    const sec = finite(args.sec, Number.NaN);
    const y = finite(args.localY, Number.NaN);
    if (!Number.isFinite(sec) || !Number.isFinite(y)) return null;
    const slop = Math.max(0, finite(args.slopPx ?? 4, 4));
    let best: { block: T; distance: number } | null = null;
    for (const block of args.blocks) {
        if (sec < block.startSec || sec > block.endSec) continue;
        const center = block.topPx + block.heightPx / 2;
        const distance = Math.abs(y - center);
        if (distance > block.heightPx / 2 + slop) continue;
        if (best === null || distance < best.distance) best = { block, distance };
    }
    return best?.block ?? null;
}

/**
 * 最近块命中：用于工具刚打开、宿主尚未出首帧时没有块几何的情况。
 *
 * 只按时间选取与指针最近、且横向距离在容差内的块；纵向不参与，因为此时
 * 还没有可信的像素位置。一旦宿主出帧，调用方应优先使用真实矩形命中。
 */
export function nearestParamBlockByTime<
    T extends {
        readonly id: string;
        readonly startSec: number;
        readonly endSec: number;
    },
>(blocks: readonly T[], sec: number, toleranceSec: number): T | null {
    const target = finite(sec, Number.NaN);
    if (!Number.isFinite(target) || blocks.length === 0) return null;
    const tolerance = Math.max(0, finite(toleranceSec, 0));
    let best: T | null = null;
    let bestDistance = Number.POSITIVE_INFINITY;
    for (const block of blocks) {
        const start = Math.min(block.startSec, block.endSec);
        const end = Math.max(block.startSec, block.endSec);
        const distance =
            target >= start && target <= end ? 0 : target < start ? start - target : target - end;
        if (distance > tolerance) continue;
        if (distance < bestDistance) {
            best = block;
            bestDistance = distance;
        }
    }
    return best;
}
