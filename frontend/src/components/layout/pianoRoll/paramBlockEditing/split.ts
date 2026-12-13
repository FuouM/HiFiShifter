/**
 * Split plans for root blocks, multi-run logical blocks and groups.
 * Split out of `../paramBlockEditing.ts`; importers keep using that module.
 */

import {
    type ParamBlockSourceClip,
    toSec,
    projectionForClip,
    projectTakeSpan,
    sourceAtProjectedFrame,
} from "../paramBlockProjection";
import {
    type ParamBlockEditSet,
    type UserParamBlock,
    type BaseCover,
    type TakeSpan,
    type ProjectedParamBlock,
    logicalBlockId,
} from "../paramBlockTypes";
import {
    EPS,
    nextSeq,
    planView,
    spanOfBlock,
    firstProjectedFrame,
    newParamBlockId,
    groupValue,
    projectLogicalUserBlock,
    sourceAtMemberFrame,
    memberIsReversed,
    projectedSpanOfMember,
    replaceTopLevelBlocks,
} from "./spans";
import { type SplitProjectedBlockPlan, ParamBlockPlanError } from "./planTypes";
import { replaceBlock, ensureEditableUserBlock } from "./placement";

function splitRootPlan(
    working: ParamBlockEditSet,
    user: UserParamBlock,
    frame: number,
    framePeriodMs: number,
    clips: readonly ParamBlockSourceClip[],
): SplitProjectedBlockPlan {
    const span = user.geometry.kind === "root" ? user.geometry.span : null;
    if (span === null) throw new ParamBlockPlanError("internal");
    const splitSec = toSec(frame, framePeriodMs);
    if (splitSec <= span.startSec + EPS || splitSec >= span.endSec - EPS) {
        throw new ParamBlockPlanError("split_at_block_edge");
    }
    const left: UserParamBlock = {
        id: `split:${user.id}:${frame}:left`,
        geometry: { kind: "root", span: { startSec: span.startSec, endSec: splitSec } },
        deleted: false,
        manual: user.manual,
        value: user.value,
        transitionOutSec: 0,
        createdSeq: nextSeq(working),
    };
    const right: UserParamBlock = {
        id: `split:${user.id}:${frame}:right`,
        geometry: { kind: "root", span: { startSec: splitSec, endSec: span.endSec } },
        deleted: false,
        manual: user.manual,
        value: user.value,
        ...(user.transitionOutSec === undefined ? {} : { transitionOutSec: user.transitionOutSec }),
        createdSeq: nextSeq(working) + 1,
    };
    const edits = replaceBlock(working, user.id, [left, right]);
    const viewAfter = planView(clips, edits, framePeriodMs);
    const leftBlock = viewAfter.blocks.find((block) => block.id === left.id);
    const rightBlock = viewAfter.blocks.find((block) => block.id === right.id);
    if (leftBlock === undefined || rightBlock === undefined) {
        throw new ParamBlockPlanError("internal", "split result missing");
    }
    return {
        edits,
        viewAfter,
        leftBlockId: left.id,
        rightBlockId: right.id,
        leftSpan: spanOfBlock(leftBlock),
        rightSpan: spanOfBlock(rightBlock),
    };
}

/**
 * 分割计划：以**工程投影顺序**的成员列表为准。
 *
 * - 切点在成员内部：只切该成员；两侧至少各 1 帧，否则报 too-close；
 * - 切点在成员边界/成员间缝隙：按投影顺序把成员分成左右两组，不产生 1 帧碎片；
 * - 切点在块边界：报 at-block-edge。
 */
export function groupSideBlock(
    original: UserParamBlock,
    children: UserParamBlock[],
    framePeriodMs: number,
    clips: readonly ParamBlockSourceClip[],
    createdSeq: number,
    stableId?: string,
): UserParamBlock {
    children.sort(
        (a, b) =>
            firstProjectedFrame(clips, a, framePeriodMs) -
            firstProjectedFrame(clips, b, framePeriodMs),
    );
    if (children.length === 1) {
        const child = children[0];
        return {
            ...child,
            ...(original.value === null || original.value === undefined
                ? {}
                : { value: original.value }),
        };
    }
    return {
        id: stableId ?? newParamBlockId("group"),
        geometry: { kind: "group", children },
        deleted: false,
        manual: children.some((child) => child.manual === true),
        value: original.value ?? groupValue(children),
        ...(original.transitionOutSec === undefined
            ? {}
            : { transitionOutSec: original.transitionOutSec }),
        createdSeq,
    };
}

/**
 * 把 baseCover 按分割帧拆成左右两份。
 *
 * baseCover 是源域所有权，不是可见几何；分割块时必须把“我替代了哪段基块”
 * 也一分为二。跨切点的 span 两侧都降为 full:false：full:true 的语义是
 * “整个基块都被替代”，一旦分成两半就不再成立。
 */
export function splitBaseCoverAtFrame(
    clips: readonly ParamBlockSourceClip[],
    cover: BaseCover | undefined,
    frame: number,
    framePeriodMs: number,
): { readonly left?: BaseCover; readonly right?: BaseCover } {
    if (cover === undefined) return {};
    const leftSpans: TakeSpan[] = [];
    const rightSpans: TakeSpan[] = [];
    let leftFull = cover.full;
    let rightFull = cover.full;
    for (const span of cover.spans) {
        const clip = clips.find((item) => item.id === span.clipId);
        if (clip === undefined) {
            leftSpans.push({ ...span });
            rightSpans.push({ ...span });
            leftFull = false;
            rightFull = false;
            continue;
        }
        const projection = projectionForClip(clip);
        /*
         * 一个 span 只属于它自己的循环周期。projectTakeSpan 会返回该成员在
         * 所有周期上的投影；不过滤会把 cycle 0 的切点当成 cycle 1 的切点，
         * 把左 / 右 cover 的源域裁错。
         */
        const intervals = projectTakeSpan(projection, span, framePeriodMs).filter(
            (interval) => interval.cycle === span.cycle,
        );
        if (intervals.length === 0) {
            // 该周期没有可见投影（旧数据 / 已越界）：不把 span 同时塞到两侧，
            // 也不宣称 full；否则会凭空抑制两侧基块。
            leftFull = false;
            rightFull = false;
            continue;
        }
        let crossing: { startFrame: number; endFrameExclusive: number; cycle: number } | null =
            null;
        let side: "left" | "right" | "both" | null = null;
        for (const interval of intervals) {
            if (interval.startFrame < frame && frame < interval.endFrameExclusive) {
                crossing = interval;
                break;
            }
            if (interval.endFrameExclusive <= frame) side = side === "right" ? "both" : "left";
            else if (interval.startFrame >= frame) side = side === "left" ? "both" : "right";
        }
        if (crossing !== null) {
            const a = sourceAtProjectedFrame(
                projection,
                crossing.startFrame,
                crossing.cycle,
                framePeriodMs,
            );
            const b = sourceAtProjectedFrame(
                projection,
                crossing.endFrameExclusive,
                crossing.cycle,
                framePeriodMs,
            );
            const cut = sourceAtProjectedFrame(projection, frame, crossing.cycle, framePeriodMs);
            if (a !== null && b !== null && cut !== null) {
                const lo = Math.min(a, b);
                const hi = Math.max(a, b);
                const cutClamped = Math.max(lo, Math.min(hi, cut));
                /*
                 * Forward playback: visible time increases with source, so the
                 * left half is [lo, cut]. Reversed playback is the opposite:
                 * the left half is [cut, hi]. This must match the member split
                 * in splitLogicalUserBlock.
                 */
                const forward = a <= b;
                leftSpans.push(
                    forward
                        ? { ...span, sourceStartSec: lo, sourceEndSec: cutClamped }
                        : { ...span, sourceStartSec: cutClamped, sourceEndSec: hi },
                );
                rightSpans.push(
                    forward
                        ? { ...span, sourceStartSec: cutClamped, sourceEndSec: hi }
                        : { ...span, sourceStartSec: lo, sourceEndSec: cutClamped },
                );
                leftFull = false;
                rightFull = false;
                continue;
            }
        }
        if (side === "left") leftSpans.push({ ...span });
        else if (side === "right") rightSpans.push({ ...span });
        else {
            leftSpans.push({ ...span });
            rightSpans.push({ ...span });
            leftFull = false;
            rightFull = false;
        }
    }
    return {
        ...(leftSpans.length === 0 ? {} : { left: { spans: leftSpans, full: leftFull } }),
        ...(rightSpans.length === 0 ? {} : { right: { spans: rightSpans, full: rightFull } }),
    };
}

function splitLogicalUserBlock(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    frame: number,
    framePeriodMs: number,
): SplitProjectedBlockPlan {
    const parentId = block.userBlockId ?? block.id;
    const parent = edits.blocks.find((item) => item.id === parentId);
    if (parent === undefined || parent.geometry.kind === "group") {
        throw new ParamBlockPlanError("block_not_found");
    }
    if (frame <= block.startFrame || frame >= block.endFrameExclusive) {
        throw new ParamBlockPlanError("split_outside_block");
    }
    if (parent.geometry.kind === "root") {
        return splitRootPlan(edits, parent, frame, framePeriodMs, clips);
    }
    const logical = projectLogicalUserBlock(clips, parent, framePeriodMs);
    const members = logical?.members ?? block.members;
    if (members.length === 0) throw new ParamBlockPlanError("internal", "no members");
    const insideIndex = members.findIndex(
        (member) => member.startFrame < frame && frame < member.endFrameExclusive,
    );
    let leftMembers: TakeSpan[];
    let rightMembers: TakeSpan[];
    if (insideIndex >= 0) {
        const hit = members[insideIndex];
        const leftFrames = frame - hit.startFrame;
        const rightFrames = hit.endFrameExclusive - frame;
        if (leftFrames < 1 || rightFrames < 1 || hit.endFrameExclusive - hit.startFrame <= 1) {
            throw new ParamBlockPlanError(
                "split_too_close_to_edge",
                leftFrames + "/" + rightFrames,
            );
        }
        const source = sourceAtMemberFrame(clips, hit, frame, framePeriodMs);
        const reversed = memberIsReversed(hit, clips);
        const leftPart: TakeSpan = {
            ...projectedSpanOfMember(hit),
            sourceStartSec: reversed ? source : hit.sourceStartSec,
            sourceEndSec: reversed ? hit.sourceEndSec : source,
        };
        const rightPart: TakeSpan = {
            ...projectedSpanOfMember(hit),
            sourceStartSec: reversed ? hit.sourceStartSec : source,
            sourceEndSec: reversed ? source : hit.sourceEndSec,
        };
        leftMembers = [...members.slice(0, insideIndex).map(projectedSpanOfMember), leftPart];
        rightMembers = [rightPart, ...members.slice(insideIndex + 1).map(projectedSpanOfMember)];
    } else {
        leftMembers = members
            .filter((member) => member.endFrameExclusive <= frame)
            .map(projectedSpanOfMember);
        rightMembers = members
            .filter((member) => member.startFrame >= frame)
            .map(projectedSpanOfMember);
        if (leftMembers.length === 0 || rightMembers.length === 0) {
            throw new ParamBlockPlanError("split_at_block_edge");
        }
    }
    const splitCover = splitBaseCoverAtFrame(clips, parent.baseCover, frame, framePeriodMs);
    const left: UserParamBlock = {
        id: "split:" + parent.id + ":" + frame + ":left",
        geometry: { kind: "take", members: leftMembers },
        deleted: false,
        manual: parent.manual,
        value: parent.value,
        transitionOutSec: 0,
        createdSeq: nextSeq(edits),
        ...(splitCover.left === undefined ? {} : { baseCover: splitCover.left }),
    };
    const right: UserParamBlock = {
        id: "split:" + parent.id + ":" + frame + ":right",
        geometry: { kind: "take", members: rightMembers },
        deleted: false,
        manual: parent.manual,
        value: parent.value,
        ...(parent.transitionOutSec === undefined
            ? {}
            : { transitionOutSec: parent.transitionOutSec }),
        createdSeq: nextSeq(edits) + 1,
        ...(splitCover.right === undefined ? {} : { baseCover: splitCover.right }),
    };
    const next = replaceBlock(edits, parent.id, [left, right]);
    const viewAfter = planView(clips, next, framePeriodMs);
    const leftRuns = viewAfter.blocks.filter((item) => logicalBlockId(item) === left.id);
    const rightRuns = viewAfter.blocks.filter((item) => logicalBlockId(item) === right.id);
    if (leftRuns.length === 0 || rightRuns.length === 0) {
        throw new ParamBlockPlanError("internal", "split result missing");
    }
    return {
        edits: next,
        viewAfter,
        leftBlockId: left.id,
        rightBlockId: right.id,
        leftSpan: {
            startFrame: Math.min(...leftRuns.map((item) => item.startFrame)),
            endFrameExclusive: Math.max(...leftRuns.map((item) => item.endFrameExclusive)),
        },
        rightSpan: {
            startFrame: Math.min(...rightRuns.map((item) => item.startFrame)),
            endFrameExclusive: Math.max(...rightRuns.map((item) => item.endFrameExclusive)),
        },
    };
}

function splitGroupPlan(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    frame: number,
    framePeriodMs: number,
): SplitProjectedBlockPlan {
    const groupId = block.userBlockId ?? block.id;
    const group = edits.blocks.find((candidate) => candidate.id === groupId);
    if (group === undefined || group.geometry.kind !== "group") {
        throw new ParamBlockPlanError("block_not_found");
    }
    if (frame <= block.startFrame || frame >= block.endFrameExclusive) {
        throw new ParamBlockPlanError("split_outside_block");
    }
    const ordered = group.geometry.children
        .slice()
        .sort(
            (a, b) =>
                firstProjectedFrame(clips, a, framePeriodMs) -
                firstProjectedFrame(clips, b, framePeriodMs),
        );
    const left: UserParamBlock[] = [];
    const right: UserParamBlock[] = [];
    for (const child of ordered) {
        const projected = projectLogicalUserBlock(clips, child, framePeriodMs);
        if (projected === null) continue;
        if (projected.endFrameExclusive <= frame) {
            left.push(child);
        } else if (projected.startFrame >= frame) {
            right.push(child);
        } else {
            const childPlan = planSplitProjectedBlock(
                clips,
                { schemaVersion: 2, revision: 0, blocks: [child] },
                projected,
                frame,
                framePeriodMs,
            );
            const leftChild = childPlan.edits.blocks.find(
                (candidate) => candidate.id === childPlan.leftBlockId,
            );
            const rightChild = childPlan.edits.blocks.find(
                (candidate) => candidate.id === childPlan.rightBlockId,
            );
            if (leftChild === undefined || rightChild === undefined) {
                throw new ParamBlockPlanError("internal", "group child split missing");
            }
            left.push(leftChild);
            right.push(rightChild);
        }
    }
    if (left.length === 0 || right.length === 0) {
        throw new ParamBlockPlanError("split_at_block_edge");
    }
    const leftBlock = groupSideBlock(group, left, framePeriodMs, clips, nextSeq(edits));
    const rightBlock = groupSideBlock(group, right, framePeriodMs, clips, nextSeq(edits) + 1);
    const next = replaceTopLevelBlocks(edits, new Set([group.id]), [leftBlock, rightBlock]);
    const viewAfter = planView(clips, next, framePeriodMs);
    const leftView = viewAfter.blocks.find(
        (candidate) => candidate.id === leftBlock.id || candidate.userBlockId === leftBlock.id,
    );
    const rightView = viewAfter.blocks.find(
        (candidate) => candidate.id === rightBlock.id || candidate.userBlockId === rightBlock.id,
    );
    if (leftView === undefined || rightView === undefined) {
        throw new ParamBlockPlanError("internal", "group split result missing");
    }
    return {
        edits: next,
        viewAfter,
        leftBlockId: leftBlock.id,
        rightBlockId: rightBlock.id,
        leftSpan: spanOfBlock(leftView),
        rightSpan: spanOfBlock(rightView),
    };
}

export function planSplitProjectedBlock(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    frame: number,
    framePeriodMs: number,
): SplitProjectedBlockPlan {
    if (block.kind === "grouped") {
        return splitGroupPlan(clips, edits, block, frame, framePeriodMs);
    }
    if (block.userBlockId !== undefined && block.userBlockId !== block.id) {
        return splitLogicalUserBlock(clips, edits, block, frame, framePeriodMs);
    }
    if (frame <= block.startFrame || frame >= block.endFrameExclusive) {
        throw new ParamBlockPlanError("split_outside_block");
    }
    const ensured = ensureEditableUserBlock(clips, edits, block, framePeriodMs);
    const working = ensured.edits;
    const user = ensured.user;
    if (user.geometry.kind === "group") {
        return splitGroupPlan(clips, working, block, frame, framePeriodMs);
    }
    if (user.geometry.kind === "root") {
        return splitRootPlan(working, user, frame, framePeriodMs, clips);
    }
    const members = block.members;
    if (members.length === 0) throw new ParamBlockPlanError("internal", "no members");
    const insideIndex = members.findIndex(
        (member) => member.startFrame < frame && frame < member.endFrameExclusive,
    );
    let leftMembers: TakeSpan[];
    let rightMembers: TakeSpan[];
    if (insideIndex >= 0) {
        const hit = members[insideIndex];
        const leftFrames = frame - hit.startFrame;
        const rightFrames = hit.endFrameExclusive - frame;
        if (leftFrames < 1 || rightFrames < 1 || hit.endFrameExclusive - hit.startFrame <= 1) {
            throw new ParamBlockPlanError(
                "split_too_close_to_edge",
                `${leftFrames}/${rightFrames}`,
            );
        }
        const source = sourceAtMemberFrame(clips, hit, frame, framePeriodMs);
        const reversed = memberIsReversed(hit, clips);
        const leftPart: TakeSpan = {
            ...projectedSpanOfMember(hit),
            sourceStartSec: reversed ? source : hit.sourceStartSec,
            sourceEndSec: reversed ? hit.sourceEndSec : source,
        };
        const rightPart: TakeSpan = {
            ...projectedSpanOfMember(hit),
            sourceStartSec: reversed ? hit.sourceStartSec : source,
            sourceEndSec: reversed ? source : hit.sourceEndSec,
        };
        leftMembers = [...members.slice(0, insideIndex).map(projectedSpanOfMember), leftPart];
        rightMembers = [rightPart, ...members.slice(insideIndex + 1).map(projectedSpanOfMember)];
    } else {
        leftMembers = members
            .filter((member) => member.endFrameExclusive <= frame)
            .map(projectedSpanOfMember);
        rightMembers = members
            .filter((member) => member.startFrame >= frame)
            .map(projectedSpanOfMember);
        if (leftMembers.length === 0 || rightMembers.length === 0) {
            throw new ParamBlockPlanError("split_at_block_edge");
        }
    }
    const splitCover = splitBaseCoverAtFrame(clips, user.baseCover, frame, framePeriodMs);
    const left: UserParamBlock = {
        id: `split:${user.id}:${frame}:left`,
        geometry: { kind: "take", members: leftMembers },
        deleted: false,
        manual: user.manual,
        value: user.value,
        transitionOutSec: 0,
        createdSeq: nextSeq(working),
        ...(splitCover.left === undefined ? {} : { baseCover: splitCover.left }),
    };
    const right: UserParamBlock = {
        id: `split:${user.id}:${frame}:right`,
        geometry: { kind: "take", members: rightMembers },
        deleted: false,
        manual: user.manual,
        value: user.value,
        ...(user.transitionOutSec === undefined ? {} : { transitionOutSec: user.transitionOutSec }),
        createdSeq: nextSeq(working) + 1,
        ...(splitCover.right === undefined ? {} : { baseCover: splitCover.right }),
    };
    const next = replaceBlock(working, user.id, [left, right]);
    const viewAfter = planView(clips, next, framePeriodMs);
    const leftBlock = viewAfter.blocks.find((item) => item.id === left.id);
    const rightBlock = viewAfter.blocks.find((item) => item.id === right.id);
    if (leftBlock === undefined || rightBlock === undefined) {
        throw new ParamBlockPlanError("internal", "split result missing");
    }
    return {
        edits: next,
        viewAfter,
        leftBlockId: left.id,
        rightBlockId: right.id,
        leftSpan: spanOfBlock(leftBlock),
        rightSpan: spanOfBlock(rightBlock),
    };
}

/** 兼容旧调用：只返回编辑集。 */
export function splitProjectedBlock(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    frame: number,
    framePeriodMs: number,
): ParamBlockEditSet {
    return planSplitProjectedBlock(clips, edits, block, frame, framePeriodMs).edits;
}
