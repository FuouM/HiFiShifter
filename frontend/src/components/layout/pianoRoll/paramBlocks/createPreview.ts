/**
 * Block creation preview: covered blocks, preview layout, created value and clip.
 * Split out of `../paramBlocks.ts`; importers keep using that module.
 */

import { getDrawPreviewValue } from "../paramValuePreviewLogic";
import { type ScaleLike } from "../../../../utils/musicalScales";

/** 新块压到的旧块 id：创建预览与提交共用同一个“整块让位”判定。 */
function blocksCoveredByParamBlockCreate<
    T extends { readonly id: string; readonly startSec: number; readonly endSec: number },
>(args: {
    readonly blocks: readonly T[];
    readonly startSec: number;
    readonly endSec: number;
}): readonly string[] {
    const ids = new Set<string>();
    for (const block of args.blocks) {
        if (block.id === "__create__") continue;
        if (block.endSec <= args.startSec + 1e-9 || block.startSec >= args.endSec - 1e-9) {
            continue;
        }
        ids.add(block.id);
    }
    return [...ids];
}

/**
 * 新建块时旧块让位的**预览几何**：与提交语义一致，压住的旧块整块消失。
 *
 * 预览使用当前可见块（而不是持久化记录），让用户在松手前就看见最终布局；
 * 不能拆成左右残段，否则松手后残段会突然消失，造成“闪一下”的错觉。
 */
function previewParamBlockCreateLayout<
    T extends {
        readonly id: string;
        readonly startSec: number;
        readonly endSec: number;
        readonly averageValue?: number | null;
        readonly selected: boolean;
        readonly displayCenterValue?: number | null;
        /** pitch 块中心是否吸附半音行心；实时拖动时显式 false。 */
        readonly displayCenterSnapToSemitone?: boolean;
    },
>(args: {
    readonly blocks: readonly T[];
    readonly framePeriodMs?: number;
    readonly startSec: number;
    readonly endSec: number;
    readonly createId: string;
    readonly value: number | null;
}): Array<
    | T
    | {
          readonly id: string;
          readonly startSec: number;
          readonly endSec: number;
          readonly averageValue?: number | null;
          readonly selected: boolean;
          readonly displayCenterValue?: number | null;
      }
> {
    if (args.framePeriodMs) {
        const fp = args.framePeriodMs;
        const before = args.blocks.map((block) => ({
            id: block.id,
            startFrame: Math.round((block.startSec * 1000) / fp),
            endFrameExclusive: Math.round((block.endSec * 1000) / fp),
        }));
        const target = {
            id: args.createId,
            startFrame: Math.round((Math.min(args.startSec, args.endSec) * 1000) / fp),
            endFrameExclusive: Math.round((Math.max(args.startSec, args.endSec) * 1000) / fp),
        };
        const placed: Array<{ id: string; startFrame: number; endFrameExclusive: number }> = [];
        for (const block of before) {
            if (block.id === target.id) continue;
            if (
                block.endFrameExclusive <= target.startFrame ||
                block.startFrame >= target.endFrameExclusive
            ) {
                placed.push(block);
                continue;
            }
            if (block.startFrame < target.startFrame) {
                placed.push({ ...block, endFrameExclusive: target.startFrame });
            }
            if (block.endFrameExclusive > target.endFrameExclusive) {
                placed.push({
                    ...block,
                    id: block.startFrame < target.startFrame ? `${block.id}:right` : block.id,
                    startFrame: target.endFrameExclusive,
                });
            }
        }
        placed.push(target);
        return placed
            .sort((a, b) => a.startFrame - b.startFrame)
            .map((block) => {
                const original =
                    args.blocks.find((old) => old.id === block.id) ??
                    args.blocks.find(
                        (old) =>
                            old.startSec <= (block.startFrame * fp) / 1000 + 1e-9 &&
                            old.endSec >= (block.endFrameExclusive * fp) / 1000 - 1e-9,
                    );
                return {
                    ...original,
                    id: block.id,
                    startSec: (block.startFrame * fp) / 1000,
                    endSec: (block.endFrameExclusive * fp) / 1000,
                    selected: block.id === target.id,
                    averageValue: block.id === target.id ? args.value : original?.averageValue,
                    displayCenterValue:
                        block.id === target.id ? args.value : original?.displayCenterValue,
                };
            });
    }
    const next: Array<
        | T
        | {
              id: string;
              startSec: number;
              endSec: number;
              averageValue?: number | null;
              selected: boolean;
              displayCenterValue?: number | null;
          }
    > = [];
    const coveredIds = new Set(
        blocksCoveredByParamBlockCreate({
            blocks: args.blocks,
            startSec: args.startSec,
            endSec: args.endSec,
        }),
    );
    /*
     * 旧块被新块压住时整块消失，不拆成左右残段：预览阶段必须与松手后的
     * 提交语义一致（提交同样整块删除），否则松手瞬间会看见残段“跳回来”。
     */
    for (const block of args.blocks) {
        if (block.id === args.createId) continue;
        if (coveredIds.has(block.id)) continue;
        next.push(block);
    }
    next.push({
        id: args.createId,
        startSec: Math.min(args.startSec, args.endSec),
        endSec: Math.max(args.startSec, args.endSec),
        averageValue: args.value,
        selected: true,
    });
    return next;
}

/** 创建预览每帧都从按下时的块集重建，拖回后自动恢复曾覆盖的块。 */
export function projectParamBlockCreatePreviewFromBase<
    T extends {
        readonly id: string;
        readonly startSec: number;
        readonly endSec: number;
        readonly averageValue?: number | null;
        readonly selected: boolean;
        readonly displayCenterValue?: number | null;
        readonly displayCenterSnapToSemitone?: boolean;
    },
>(args: {
    readonly baseBlocks: readonly T[];
    readonly framePeriodMs?: number;
    readonly startSec: number;
    readonly endSec: number;
    readonly createId: string;
    readonly value: number | null;
}): ReturnType<typeof previewParamBlockCreateLayout<T>> {
    return previewParamBlockCreateLayout({ ...args, blocks: args.baseBlocks });
}

/**
 * 新建块的持久化值。保持与指针所在半音中心一致；宿主绘制时再加半键视觉偏移，
 * 这样“拖到哪个键”松手后仍然停在那个键上，而不是高/低半音。
 */
export function resolveCreatedParamBlockValue(args: {
    readonly pointerValue: number;
    readonly param: string;
    readonly pitchSnapEnabled: boolean;
    readonly pitchSnapUnit: "semitone" | "scale" | "midi_note";
    readonly pitchSnapToleranceCents?: number;
    readonly projectScale?: ScaleLike | null;
    readonly toggleModifierActive: boolean;
}): number {
    const value = Number.isFinite(args.pointerValue) ? args.pointerValue : 0;
    if (args.param !== "pitch") return value;
    const effective = args.toggleModifierActive ? !args.pitchSnapEnabled : args.pitchSnapEnabled;
    if (!effective) return value;
    return getDrawPreviewValue({
        editParam: "pitch",
        rawValue: value,
        effectiveSnap: true,
        pitchSnapUnit: args.pitchSnapUnit,
        projectScale: args.pitchSnapUnit === "scale" ? (args.projectScale ?? undefined) : undefined,
        pitchSnapToleranceCents: args.pitchSnapToleranceCents,
    });
}

/** 创建块可用参数：当前根轨道组内、与区间相交的 Clip（重叠时取中心最近者）。 */
export function clipAtParamBlockCreateSpan<
    T extends {
        readonly startSec: number;
        readonly lengthSec: number;
    },
>(args: {
    readonly clips: readonly T[];
    readonly startSec: number;
    readonly endSec: number;
}): T | null {
    const center = (args.startSec + args.endSec) / 2;
    const centerSec = Number.isFinite(center) ? center : args.startSec;
    let best: { clip: T; contains: number; distance: number } | null = null;
    for (const clip of args.clips) {
        const end = clip.startSec + clip.lengthSec;
        if (args.endSec < clip.startSec - 1e-9 || args.startSec > end + 1e-9) continue;
        const contains = centerSec >= clip.startSec && centerSec <= end ? 0 : 1;
        const distance = Math.abs(centerSec - (clip.startSec + clip.lengthSec / 2));
        if (
            best === null ||
            contains < best.contains ||
            (contains === best.contains && distance < best.distance)
        ) {
            best = { clip, contains, distance };
        }
    }
    return best?.clip ?? null;
}
