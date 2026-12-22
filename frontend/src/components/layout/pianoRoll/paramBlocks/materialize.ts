/**
 * Projected view blocks -> panel `ParamBlock`s (read-only UI blocks).
 * Split out of `../paramBlocks.ts`; importers keep using that module.
 */

import { type ProjectedParamBlock, type ParamBlockView } from "../paramBlockTypes";
import { type ParamBlock } from "../paramBlocks";

export function finite(value: number, fallback: number): number {
    return Number.isFinite(value) ? value : fallback;
}

/** 派生视图块 → UI 块。UI 只读；任何编辑都必须回到 editSet。 */
function paramBlockFromProjected(
    rootTrackId: string,
    block: ProjectedParamBlock,
    framePeriodMs: number,
): ParamBlock {
    const toSecLocal = (frame: number) => (frame * Math.max(0.1, framePeriodMs)) / 1000;
    return {
        id: block.id,
        ...(block.userBlockId === undefined ? {} : { userBlockId: block.userBlockId }),
        rootTrackId,
        kind:
            block.kind === "base"
                ? "auto"
                : block.kind === "grouped"
                  ? "grouped"
                  : block.kind === "manual"
                    ? "manual"
                    : "user",
        members: block.members.map((member) => ({
            clipId: member.clipId,
            takeId: member.takeId,
            syllableId: member.syllableId,
            sourceStartSec: member.sourceStartSec,
            sourceEndSec: member.sourceEndSec,
            cycle: member.cycle,
            startSec: toSecLocal(member.startFrame),
            endSec: toSecLocal(member.endFrameExclusive),
        })),
        startSec: toSecLocal(block.startFrame),
        endSec: toSecLocal(block.endFrameExclusive),
        averageValue: null,
        manualValue: block.value ?? null,
        ...(block.sourceNote === undefined ? {} : { sourceNote: block.sourceNote }),
        cutStart: block.cutStart === true,
        cutEnd: block.cutEnd === true,
        ...(block.sourceKey === undefined ? {} : { sourceKey: block.sourceKey }),
        ...(block.sourceEventId === undefined ? {} : { sourceEventId: block.sourceEventId }),

        transitionSec:
            block.transitionFrames === undefined
                ? undefined
                : (block.transitionFrames * Math.max(0.1, framePeriodMs)) / 1000,
        projected: block,
    };
}

/**
 * 从**调用方现算的**派生视图生成面板块。
 *
 * 不接收 `ParamBlockState`：状态里没有几何，任何"从状态读块"的入口都会
 * 引诱调用方去缓存第二份视图。`view === null` 表示"还没有根轨道"，此时没有块。
 */
export function materializeParamBlocks(args: {
    readonly rootTrackId: string;
    readonly view: ParamBlockView | null;
}): ParamBlock[] {
    const view = args.view;
    if (view === null) return [];
    return view.blocks.map((block) =>
        paramBlockFromProjected(args.rootTrackId, block, view.framePeriodMs),
    );
}

/** Stable identity for value caches across geometry changes (trim/slip). */
export function logicalBlockKey(block: {
    readonly id: string;
    readonly userBlockId?: string;
    readonly members: readonly {
        readonly clipId?: string;
        readonly takeId?: string;
        readonly syllableId?: string;
        readonly cycle?: number;
    }[];
}): string {
    const first = block.members[0];
    if (first?.clipId !== undefined) {
        return [
            "take",
            first.clipId,
            first.takeId ?? "",
            first.syllableId ?? "",
            String(first.cycle ?? 0),
        ].join("|");
    }
    return ["user", block.userBlockId ?? block.id].join("|");
}
export function sortParamBlocksByTime<
    T extends { readonly startSec: number; readonly endSec: number },
>(blocks: readonly T[]): T[] {
    return blocks.slice().sort((a, b) => a.startSec - b.startSec || a.endSec - b.endSec);
}

/** 视图块与当前参数曲线采样后的 UI 块。 */
export function blocksFromViewForPanel(rootTrackId: string, view: ParamBlockView): ParamBlock[] {
    return view.blocks.map((block) =>
        paramBlockFromProjected(rootTrackId, block, view.framePeriodMs),
    );
}
