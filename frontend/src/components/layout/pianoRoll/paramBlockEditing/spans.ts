/**
 * Shared helpers for block edit primitives: ids, member spans, projection order, view lookups.
 * Split out of `../paramBlockEditing.ts`; importers keep using that module.
 */

import {
    type ParamBlockSourceClip,
    toFrame,
    projectTakeSpan,
    projectionForClip,
    normalizeLoopTakeSpans,
    sourceAtProjectedFrame,
} from "../paramBlockProjection";
import { composeParamBlockView } from "../paramBlockComposition";
import {
    type ParamBlockEditSet,
    type TakeSpan,
    type UserParamBlock,
    type ProjectedMember,
    type ProjectedParamBlock,
    type BlockGeometry,
    logicalBlockId,
    takeSpanKey,
} from "../paramBlockTypes";
import { ParamBlockPlanError, type FrameSpan } from "./planTypes";

export const EPS = 1e-9;
export const MAX_LOOP_CYCLES = 20_000;

function hash(text: string): string {
    let left = 0x811c9dc5;
    let right = 0x9e3779b9;
    for (let index = 0; index < text.length; index += 1) {
        left = Math.imul(left ^ text.charCodeAt(index), 0x01000193);
        right = Math.imul(right ^ text.charCodeAt(index), 0x85ebca6b);
    }
    return `${(left >>> 0).toString(16)}${(right >>> 0).toString(16)}`;
}

export function newParamBlockId(prefix = "ublock"): string {
    return `${prefix}:${hash(`${Date.now()}:${Math.random()}:${prefix}`)}`;
}

export function nextSeq(edits: ParamBlockEditSet): number {
    return edits.blocks.reduce((max, block) => Math.max(max, block.createdSeq), 0) + 1;
}

export function subtractInterval(
    start: number,
    end: number,
    cutStart: number,
    cutEnd: number,
): Array<[number, number]> {
    if (cutEnd <= start + EPS || cutStart >= end - EPS) return [[start, end]];
    const out: Array<[number, number]> = [];
    if (start < cutStart) out.push([start, cutStart]);
    if (end > cutEnd) out.push([cutEnd, end]);
    return out;
}

function sameMember(left: TakeSpan, right: TakeSpan): boolean {
    return (
        left.clipId === right.clipId &&
        left.takeId === right.takeId &&
        left.cycle === right.cycle &&
        Math.abs(left.sourceStartSec - right.sourceStartSec) <= 1e-7 &&
        Math.abs(left.sourceEndSec - right.sourceEndSec) <= 1e-7
    );
}

export function sameMemberSet(left: readonly TakeSpan[], right: readonly TakeSpan[]): boolean {
    return (
        left.length === right.length &&
        left.every((member) => right.some((other) => sameMember(member, other)))
    );
}

export function rootPieceId(
    block: UserParamBlock,
    index: number,
    start: number,
    end: number,
): string {
    if (index === 0) return block.id;
    return `${block.id}:piece:${start.toFixed(9)}:${end.toFixed(9)}`;
}

export function memberSpan(member: ProjectedMember, label?: TakeSpan["label"]): TakeSpan {
    return {
        clipId: member.clipId,
        takeId: member.takeId,
        cycle: member.cycle,
        sourceStartSec: member.sourceStartSec,
        sourceEndSec: member.sourceEndSec,
        ...(member.syllableId === undefined ? {} : { syllableId: member.syllableId }),
        label: label ?? member.label ?? "manual",
    };
}

export function projectedMembersToSpans(
    _clips: readonly ParamBlockSourceClip[],
    block: ProjectedParamBlock,
    _framePeriodMs: number,
): TakeSpan[] {
    if (block.members.length === 0) throw new Error("block has no source");
    const out: TakeSpan[] = [];
    for (const member of block.members) {
        const start = member.visibleSourceStartSec;
        const end = member.visibleSourceEndSec;
        if (!(end > start + EPS)) continue;
        const full =
            Math.abs(start - member.sourceStartSec) <= 1e-7 &&
            Math.abs(end - member.sourceEndSec) <= 1e-7;
        out.push({
            clipId: member.clipId,
            takeId: member.takeId,
            cycle: member.cycle,
            sourceStartSec: start,
            sourceEndSec: end,
            // 片段（被视口/占用裁过）不再拥有完整基块身份；保留 syllableId 会让
            // BaseCover.full 误伤同一基块的其他片段。
            ...(full && member.syllableId !== undefined ? { syllableId: member.syllableId } : {}),
            label: member.label ?? "manual",
        });
    }
    if (out.length === 0) throw new Error("block has no source");
    return out;
}

export function firstProjectedFrame(
    clips: readonly ParamBlockSourceClip[],
    block: ParamBlockSlim,
    framePeriodMs: number,
): number {
    if (block.geometry.kind === "root") return toFrame(block.geometry.span.startSec, framePeriodMs);
    if (block.geometry.kind === "group") {
        return Math.min(
            ...block.geometry.children.map((child) =>
                firstProjectedFrame(clips, child, framePeriodMs),
            ),
        );
    }
    let best = Number.MAX_SAFE_INTEGER;
    for (const span of block.geometry.members) {
        const projection = projectionOfSpan(clips, span);
        if (projection === null) continue;
        const interval = projectTakeSpan(projection, span, framePeriodMs).find(
            (item) => item.cycle === span.cycle,
        );
        if (interval !== undefined) best = Math.min(best, interval.startFrame);
    }
    return best;
}

type ParamBlockSlim = {
    readonly id: string;
    readonly geometry: BlockGeometry;
    readonly deleted?: boolean;
    readonly manual?: boolean;
    readonly value?: number | null;
    readonly transitionOutSec?: number;
    readonly createdSeq: number;
    readonly baseCover?: UserParamBlock["baseCover"];
};

export function replaceTopLevelBlocks(
    edits: ParamBlockEditSet,
    removeIds: ReadonlySet<string>,
    replacements: readonly UserParamBlock[],
): ParamBlockEditSet {
    const blocks = edits.blocks.filter((block) => !removeIds.has(block.id));
    blocks.push(...replacements);
    return {
        schemaVersion: 2,
        revision: edits.revision + 1,
        blocks,
    };
}

export function groupValue(children: readonly UserParamBlock[]): number | null {
    const first = children[0]?.value ?? null;
    return children.every((child) => (child.value ?? null) === first) ? first : null;
}

export function planView(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    framePeriodMs: number,
) {
    return composeParamBlockView("", clips, edits, framePeriodMs);
}

export function findViewBlock(
    view: ReturnType<typeof composeParamBlockView>,
    blockId: string,
): ProjectedParamBlock {
    const block = view.blocks.find((item) => item.id === blockId);
    if (block === undefined) throw new ParamBlockPlanError("block_not_found");
    return block;
}

export function spanOfBlock(block: ProjectedParamBlock): FrameSpan {
    return { startFrame: block.startFrame, endFrameExclusive: block.endFrameExclusive };
}

export function projectedSpanOfMember(member: ProjectedMember): TakeSpan {
    return memberSpan(member, member.label);
}

export function projectionOfSpan(
    clips: readonly ParamBlockSourceClip[],
    span: TakeSpan,
): ReturnType<typeof projectionForClip> | null {
    const clip = clips.find((item) => item.id === span.clipId);
    return clip === undefined ? null : projectionForClip(clip);
}

export function orderSpansByProjection(
    clips: readonly ParamBlockSourceClip[],
    spans: readonly TakeSpan[],
    framePeriodMs: number,
): TakeSpan[] {
    const rank = (span: TakeSpan): number => {
        const projection = projectionOfSpan(clips, span);
        if (projection === null) return Number.MAX_SAFE_INTEGER;
        const interval = projectTakeSpan(projection, span, framePeriodMs).find(
            (item) => item.cycle === span.cycle,
        );
        return interval?.startFrame ?? Number.MAX_SAFE_INTEGER;
    };
    return spans.slice().sort((a, b) => rank(a) - rank(b));
}

export function normalizeSpanForProjection(
    clips: readonly ParamBlockSourceClip[],
    span: TakeSpan,
): TakeSpan[] {
    const projection = projectionOfSpan(clips, span);
    return projection === null ? [span] : normalizeLoopTakeSpans(projection, span);
}

export function sourceAtMemberFrame(
    clips: readonly ParamBlockSourceClip[],
    member: ProjectedMember,
    frame: number,
    framePeriodMs: number,
): number {
    const projection = projectionOfSpan(clips, memberSpan(member));
    if (projection === null) throw new ParamBlockPlanError("internal", "member clip missing");
    const source = sourceAtProjectedFrame(projection, frame, member.cycle, framePeriodMs);
    if (source === null) throw new ParamBlockPlanError("internal", "source at frame");
    return source;
}

export function memberIsReversed(
    member: ProjectedMember,
    clips: readonly ParamBlockSourceClip[],
): boolean {
    if (member.frameSourceStartSec !== member.frameSourceEndSec) {
        return member.frameSourceStartSec > member.frameSourceEndSec;
    }
    const projection = projectionOfSpan(clips, memberSpan(member));
    return projection?.reversed === true;
}

export function minSourceWidth(
    clips: readonly ParamBlockSourceClip[],
    member: ProjectedMember,
    framePeriodMs: number,
): number {
    const projection = projectionOfSpan(clips, memberSpan(member));
    return (framePeriodMs / 1000) * Math.max(1e-9, projection?.rate ?? 1);
}

export function runMembersForUser(
    clips: readonly ParamBlockSourceClip[],
    user: UserParamBlock,
    framePeriodMs: number,
): ProjectedParamBlock[] {
    const view = composeParamBlockView(
        "",
        clips,
        { schemaVersion: 2, revision: 0, blocks: [user] },
        framePeriodMs,
    );
    return view.blocks.filter((block) => logicalBlockId(block) === user.id);
}

export function projectedMemberKey(member: TakeSpan): string {
    return takeSpanKey(member);
}

export function memberProjectionOfRun(
    run: ProjectedParamBlock,
    span: TakeSpan,
): ProjectedMember | undefined {
    return run.members.find(
        (member) =>
            member.clipId === span.clipId &&
            member.takeId === span.takeId &&
            member.cycle === span.cycle &&
            Math.abs(member.sourceStartSec - span.sourceStartSec) <= 1e-7 &&
            Math.abs(member.sourceEndSec - span.sourceEndSec) <= 1e-7,
    );
}

/**
 * 把逻辑块的全部可见 run 合成一个 ProjectedParamBlock。组算法、切分、
 * 伸缩都只应该看这个整体边界，而不是第一个 run。
 */
export function projectLogicalUserBlock(
    clips: readonly ParamBlockSourceClip[],
    user: UserParamBlock,
    framePeriodMs: number,
): ProjectedParamBlock | null {
    const view = composeParamBlockView(
        "",
        clips,
        { schemaVersion: 2, revision: 0, blocks: [user] },
        framePeriodMs,
    );
    const runs = view.blocks.filter((block) => logicalBlockId(block) === user.id);
    if (runs.length === 0) return null;
    return {
        id: user.id,
        userBlockId: user.id,
        startFrame: Math.min(...runs.map((run) => run.startFrame)),
        endFrameExclusive: Math.max(...runs.map((run) => run.endFrameExclusive)),
        ...(runs[0]?.transitionFrames === undefined
            ? {}
            : { transitionFrames: runs[0].transitionFrames }),
        kind: runs[0]?.kind ?? "user",
        members: runs.flatMap((run) => run.members),
        ...(user.value === undefined ? {} : { value: user.value }),
    };
}

export function sameSource(left: ProjectedMember, right: ProjectedMember): boolean {
    return (
        left.clipId === right.clipId && left.takeId === right.takeId && left.cycle === right.cycle
    );
}

export function baseCoverKey(cover: UserParamBlock["baseCover"]): string | null {
    if (cover === undefined) return null;
    return `${cover.full}:${cover.spans
        .map(
            (span) =>
                `${span.clipId}|${span.takeId}|${span.cycle}|${span.sourceStartSec.toFixed(6)}|${span.sourceEndSec.toFixed(6)}`,
        )
        .sort()
        .join(",")}`;
}
