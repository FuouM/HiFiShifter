/**
 * Placing user blocks over older ones, materializing editable fragments, grouping.
 * Split out of `../paramBlockEditing.ts`; importers keep using that module.
 */

import { type ParamBlockSourceClip, toSec, sourceAtProjectedFrame } from "../paramBlockProjection";
import { composeParamBlockView } from "../paramBlockComposition";
import { narrowBaseCoverToMembers } from "../paramBlockBaseCover";
import {
    type ParamBlockEditSet,
    type UserParamBlock,
    type TakeSpan,
    type ProjectedParamBlock,
    logicalBlockId,
} from "../paramBlockTypes";
import {
    subtractInterval,
    EPS,
    rootPieceId,
    projectionOfSpan,
    memberSpan,
    projectedMembersToSpans,
    sameMemberSet,
    newParamBlockId,
    nextSeq,
    firstProjectedFrame,
    groupValue,
    replaceTopLevelBlocks,
} from "./spans";

/** 用 target 覆盖旧用户块；被部分覆盖的块保留未覆盖成员。 */
export function placeUserBlock(
    edits: ParamBlockEditSet,
    target: UserParamBlock,
    context?: { readonly clips: readonly ParamBlockSourceClip[]; readonly framePeriodMs: number },
): ParamBlockEditSet {
    const blocks: UserParamBlock[] = [];
    for (const block of edits.blocks) {
        if (block.id === target.id) continue;
        if (block.deleted || target.deleted) {
            blocks.push(block);
            continue;
        }
        blocks.push(...trimUserBlockAgainst(block, target, context));
    }
    blocks.push(target);
    return {
        schemaVersion: 2,
        revision: edits.revision + 1,
        blocks,
    };
}

/** 把一个块按 target 裁剪；组会递归到叶子，空组退化，单 child 组退化。 */
function trimUserBlockAgainst(
    existing: UserParamBlock,
    target: UserParamBlock,
    context?: { readonly clips: readonly ParamBlockSourceClip[]; readonly framePeriodMs: number },
): UserParamBlock[] {
    if (target.geometry.kind === "group") {
        let current: UserParamBlock[] = [existing];
        for (const child of target.geometry.children) {
            current = current.flatMap((block) => trimUserBlockAgainst(block, child, context));
            if (current.length === 0) break;
        }
        return current;
    }
    if (existing.geometry.kind === "group") {
        const children = existing.geometry.children.flatMap((child) =>
            trimUserBlockAgainst(child, target, context),
        );
        if (children.length === 0) return [];
        if (children.length === 1) return children;
        return [
            {
                ...existing,
                geometry: { kind: "group", children },
            },
        ];
    }
    if (existing.geometry.kind === "take" && target.geometry.kind === "take") {
        const kept: TakeSpan[] = [];
        for (const member of existing.geometry.members) {
            let pieces: Array<[number, number]> = [[member.sourceStartSec, member.sourceEndSec]];
            for (const cut of target.geometry.members) {
                if (
                    cut.clipId !== member.clipId ||
                    cut.takeId !== member.takeId ||
                    cut.cycle !== member.cycle
                ) {
                    continue;
                }
                const next: Array<[number, number]> = [];
                for (const [start, end] of pieces) {
                    next.push(
                        ...subtractInterval(start, end, cut.sourceStartSec, cut.sourceEndSec),
                    );
                }
                pieces = next;
            }
            for (const [start, end] of pieces) {
                if (end > start + EPS)
                    kept.push({ ...member, sourceStartSec: start, sourceEndSec: end });
            }
        }
        if (kept.length === 0) return [];
        return [{ ...existing, geometry: { kind: "take", members: kept } }];
    }
    if (existing.geometry.kind === "root" && target.geometry.kind === "root") {
        return subtractInterval(
            existing.geometry.span.startSec,
            existing.geometry.span.endSec,
            target.geometry.span.startSec,
            target.geometry.span.endSec,
        )
            .filter(([start, end]) => end > start + EPS)
            .map(([start, end], index) => ({
                ...existing,
                id: rootPieceId(existing, index, start, end),
                geometry: { kind: "root", span: { startSec: start, endSec: end } },
            }));
    }
    /*
     * take ↔ root 的交叉覆盖：只有调用方给出同源 clips 时才能把投影帧
     * 反算回源域；否则保留原块，避免在没有足够上下文时破坏几何。
     */
    if (
        context !== undefined &&
        (existing.geometry.kind === "take" || existing.geometry.kind === "root") &&
        (target.geometry.kind === "take" || target.geometry.kind === "root")
    ) {
        return trimCrossGeometry(existing, target, context.clips, context.framePeriodMs);
    }
    return [existing];
}

function trimCrossGeometry(
    existing: UserParamBlock,
    target: UserParamBlock,
    clips: readonly ParamBlockSourceClip[],
    framePeriodMs: number,
): UserParamBlock[] {
    const existingView = composeParamBlockView(
        "",
        clips,
        { schemaVersion: 2, revision: 0, blocks: [existing] },
        framePeriodMs,
    );
    const targetView = composeParamBlockView(
        "",
        clips,
        { schemaVersion: 2, revision: 0, blocks: [target] },
        framePeriodMs,
    );
    const cuts = targetView.blocks
        .filter((block) => block.kind !== "base")
        .map((block) => [block.startFrame, block.endFrameExclusive] as const);
    if (cuts.length === 0) return [existing];
    const pieces = existingView.blocks
        .filter((block) => block.kind !== "base")
        .flatMap((block) => {
            let spans: Array<[number, number]> = [[block.startFrame, block.endFrameExclusive]];
            for (const [cutStart, cutEnd] of cuts) {
                spans = spans.flatMap(([start, end]) => {
                    if (cutEnd <= start || cutStart >= end)
                        return [[start, end] as [number, number]];
                    const out: Array<[number, number]> = [];
                    if (start < cutStart) out.push([start, cutStart]);
                    if (end > cutEnd) out.push([cutEnd, end]);
                    return out;
                });
            }
            return spans;
        });
    if (pieces.length === 0) return [];
    if (existing.geometry.kind === "root") {
        return pieces.map(([start, end], index) => ({
            ...existing,
            id: rootPieceId(
                existing,
                index,
                toSec(start, framePeriodMs),
                toSec(end, framePeriodMs),
            ),
            geometry: {
                kind: "root",
                span: { startSec: toSec(start, framePeriodMs), endSec: toSec(end, framePeriodMs) },
            },
        }));
    }
    const sourcePieces: TakeSpan[] = [];
    for (const [start, end] of pieces) {
        const member = existingView.blocks
            .flatMap((block) => block.members)
            .find((item) => item.startFrame < end && item.endFrameExclusive > start);
        if (member === undefined) continue;
        const projection = projectionOfSpan(clips, memberSpan(member));
        if (projection === null) continue;
        const a = sourceAtProjectedFrame(projection, start, member.cycle, framePeriodMs);
        const b = sourceAtProjectedFrame(projection, end, member.cycle, framePeriodMs);
        if (a === null || b === null) continue;
        sourcePieces.push({
            ...memberSpan(member, member.label),
            sourceStartSec: Math.min(a, b),
            sourceEndSec: Math.max(a, b),
        });
    }
    return sourcePieces.length === 0
        ? []
        : [{ ...existing, geometry: { kind: "take", members: sourcePieces } }];
}

/**
 * 多 run 用户块的片段物化：只保留被点中的 run，父块剩余成员成为兄弟块。
 * 这是 Loop / 非连续源域块可编辑的前提。
 */
function materializeProjectedFragment(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    framePeriodMs: number,
): { edits: ParamBlockEditSet; user: UserParamBlock } {
    const parentId = block.userBlockId ?? block.id;
    const parent = edits.blocks.find((item) => item.id === parentId);
    if (parent === undefined) throw new Error("block not found");
    if (parent.geometry.kind === "group") return { edits, user: parent };
    const fragment = projectedMembersToSpans(clips, block, framePeriodMs);
    if (parent.geometry.kind === "take" && sameMemberSet(parent.geometry.members, fragment)) {
        return { edits, user: parent };
    }

    let next: ParamBlockEditSet = {
        ...edits,
        revision: edits.revision + 1,
        blocks: edits.blocks.filter((item) => item.id !== parent.id),
    };
    if (parent.geometry.kind === "take") {
        const remaining: TakeSpan[] = [];
        for (const member of parent.geometry.members) {
            let pieces: Array<[number, number]> = [[member.sourceStartSec, member.sourceEndSec]];
            for (const cut of fragment) {
                if (
                    cut.clipId !== member.clipId ||
                    cut.takeId !== member.takeId ||
                    cut.cycle !== member.cycle
                ) {
                    continue;
                }
                const split: Array<[number, number]> = [];
                for (const [start, end] of pieces) {
                    split.push(
                        ...subtractInterval(start, end, cut.sourceStartSec, cut.sourceEndSec),
                    );
                }
                pieces = split;
            }
            for (const [start, end] of pieces) {
                if (end > start + EPS) {
                    remaining.push({ ...member, sourceStartSec: start, sourceEndSec: end });
                }
            }
        }
        if (remaining.length > 0) {
            next = placeUserBlock(next, {
                ...parent,
                geometry: { kind: "take", members: remaining },
            });
        }
    }

    const childId =
        block.id === parent.id || next.blocks.some((item) => item.id === block.id)
            ? newParamBlockId("fragment")
            : block.id;
    /*
     * 父块的 baseCover 不能整份复制给单 run 片段：多 run / Loop 块只编辑一个
     * run 时，其余 run 仍需露出基块。按 fragment 成员裁剪源域，只有片段真正
     * 覆盖整个基块 span 时才保留 full:true。
     */
    const childBaseCover = narrowBaseCoverToMembers(parent.baseCover, fragment);
    const child: UserParamBlock = {
        id: childId,
        geometry: { kind: "take", members: fragment },
        deleted: false,
        manual: parent.manual === true,
        value: parent.value ?? null,
        ...(parent.transitionOutSec === undefined
            ? {}
            : { transitionOutSec: parent.transitionOutSec }),
        createdSeq: nextSeq(next),
        ...(childBaseCover === undefined ? {} : { baseCover: childBaseCover }),
    };
    return { edits: placeUserBlock(next, child), user: child };
}

/** 确保一个投影块可以按普通用户块编辑；base 与多 run 片段在这里物化。 */
export function ensureEditableUserBlock(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    framePeriodMs: number,
): { edits: ParamBlockEditSet; user: UserParamBlock } {
    const direct = edits.blocks.find((item) => item.id === block.id);
    if (direct !== undefined) return { edits, user: direct };
    if (block.userBlockId !== undefined && block.userBlockId !== block.id) {
        return materializeProjectedFragment(clips, edits, block, framePeriodMs);
    }
    /*
     * 基块候选自带 baseCover：它的 span 就是“我替代了哪一段基块”。直接用它，
     * 而不是再从可见帧反推 —— 反推会在 Loop 回绕/片段裁剪时丢掉完整身份。
     */
    const members =
        block.kind === "base" && block.baseCover !== undefined
            ? block.baseCover.spans.map((span) => ({ ...span }))
            : projectedMembersToSpans(clips, block, framePeriodMs);
    const target: UserParamBlock = {
        id: block.userBlockId ?? block.id,
        geometry: { kind: "take", members },
        deleted: false,
        manual: block.kind === "manual",
        value: block.value ?? null,
        ...(block.transitionFrames === undefined
            ? {}
            : { transitionOutSec: toSec(block.transitionFrames, framePeriodMs) }),
        createdSeq: nextSeq(edits),
        ...(block.baseCover === undefined ? {} : { baseCover: block.baseCover }),
    };
    return {
        edits: placeUserBlock(edits, target, { clips, framePeriodMs }),
        user: target,
    };
}

/** 同一次组/删除操作里，多 run 片段必须收敛到同一个逻辑父块。 */
export function ensureLogicalUserBlock(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    framePeriodMs: number,
): { edits: ParamBlockEditSet; user: UserParamBlock } {
    const parentId = block.userBlockId ?? block.id;
    const direct = edits.blocks.find((item) => item.id === parentId);
    if (direct !== undefined) return { edits, user: direct };
    return ensureEditableUserBlock(clips, edits, block, framePeriodMs);
}

/** 组是逻辑容器，不是连续区间；但两个可见 run 真重叠时无法定义唯一并集。 */
function projectedBlocksOverlap(blocks: readonly ProjectedParamBlock[]): boolean {
    const ordered = blocks
        .slice()
        .sort((a, b) => a.startFrame - b.startFrame || a.endFrameExclusive - b.endFrameExclusive);
    for (let index = 1; index < ordered.length; index += 1) {
        if (ordered[index]!.startFrame < ordered[index - 1]!.endFrameExclusive) return true;
    }
    return false;
}

/** 可逆编组：children 是唯一几何真值；组本身不保存合并成员。 */
export function groupProjectedBlocks(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    selected: readonly ProjectedParamBlock[],
    framePeriodMs: number,
): ParamBlockEditSet {
    if (selected.length < 2) throw new Error("group needs two blocks");
    if (projectedBlocksOverlap(selected)) throw new Error("group blocks overlap");
    const byLogical = new Map<string, ProjectedParamBlock>();
    for (const block of selected) {
        const id = logicalBlockId(block);
        const existing = byLogical.get(id);
        if (existing === undefined) {
            byLogical.set(id, { ...block, id, userBlockId: id });
        } else {
            byLogical.set(id, {
                ...existing,
                startFrame: Math.min(existing.startFrame, block.startFrame),
                endFrameExclusive: Math.max(existing.endFrameExclusive, block.endFrameExclusive),
                members: [...existing.members, ...block.members],
            });
        }
    }
    const ordered = [...byLogical.values()].sort(
        (a, b) => a.startFrame - b.startFrame || a.endFrameExclusive - b.endFrameExclusive,
    );
    if (ordered.length < 2) throw new Error("group needs two blocks");

    let working = edits;
    const removeIds = new Set<string>();
    const children: UserParamBlock[] = [];
    for (const block of ordered) {
        const ensured = ensureLogicalUserBlock(clips, working, block, framePeriodMs);
        working = ensured.edits;
        removeIds.add(ensured.user.id);
        const flattened =
            ensured.user.geometry.kind === "group"
                ? ensured.user.geometry.children.slice()
                : [ensured.user];
        for (const child of flattened) {
            if (!children.some((existing) => existing.id === child.id)) children.push(child);
        }
    }
    if (children.length < 2) throw new Error("blocks are already grouped");
    children.sort(
        (a, b) =>
            firstProjectedFrame(clips, a, framePeriodMs) -
            firstProjectedFrame(clips, b, framePeriodMs),
    );
    const hasRoot = children.some((block) => block.geometry.kind === "root");
    const hasTake = children.some((block) => block.geometry.kind === "take");
    if (hasRoot && hasTake) throw new Error("cannot group root and take blocks together");
    if (children.some((block) => block.geometry.kind === "group")) throw new Error("nested group");

    const target: UserParamBlock = {
        id: newParamBlockId("group"),
        geometry: { kind: "group", children },
        deleted: false,
        manual: children.some((block) => block.manual === true),
        value: groupValue(children),
        ...(children[children.length - 1]?.transitionOutSec === undefined
            ? {}
            : { transitionOutSec: children[children.length - 1].transitionOutSec }),
        createdSeq: nextSeq(working),
    };
    return replaceTopLevelBlocks(working, removeIds, [target]);
}
export function ungroupUserBlock(edits: ParamBlockEditSet, blockId: string): ParamBlockEditSet {
    const block = edits.blocks.find((item) => item.id === blockId);
    if (block === undefined) throw new Error("block not found");
    if (block.geometry.kind !== "group" || block.geometry.children.length < 2) {
        throw new Error("block is not grouped");
    }
    return replaceTopLevelBlocks(edits, new Set([block.id]), block.geometry.children);
}

export function replaceBlock(
    edits: ParamBlockEditSet,
    parentId: string,
    replacements: readonly UserParamBlock[],
): ParamBlockEditSet {
    let next: ParamBlockEditSet = {
        ...edits,
        revision: edits.revision + 1,
        blocks: edits.blocks.filter((block) => block.id !== parentId),
    };
    for (const block of replacements) next = placeUserBlock(next, block);
    return next;
}
