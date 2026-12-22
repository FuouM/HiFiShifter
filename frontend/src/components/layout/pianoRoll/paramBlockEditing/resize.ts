/**
 * Resize plans for root blocks, multi-run logical blocks and groups.
 * Split out of `../paramBlockEditing.ts`; importers keep using that module.
 */

import {
    type ParamBlockSourceClip,
    projectionForClip,
    toSec,
    toFrame,
} from "../paramBlockProjection";
import { composeParamBlockView } from "../paramBlockComposition";
import {
    type ParamBlockEditSet,
    type ProjectedParamBlock,
    logicalBlockId,
    type UserParamBlock,
    type RootSpan,
    type TakeSpan,
} from "../paramBlockTypes";
import {
    runMembersForUser,
    projectedMemberKey,
    memberSpan,
    planView,
    sourceAtMemberFrame,
    memberIsReversed,
    memberProjectionOfRun,
    normalizeSpanForProjection,
    orderSpansByProjection,
    nextSeq,
    EPS,
    spanOfBlock,
    firstProjectedFrame,
    projectLogicalUserBlock,
    replaceTopLevelBlocks,
    findViewBlock,
    sameSource,
    projectedSpanOfMember,
    minSourceWidth,
} from "./spans";
import { type ResizeProjectedBlockPlan, ParamBlockPlanError } from "./planTypes";
import { placeUserBlock, replaceBlock, ensureEditableUserBlock } from "./placement";
import { groupSideBlock } from "./split";
import { collectBaseDerivedTombstones, deleteProjectedBlocks } from "./deletion";

function resizeLogicalUserBlock(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    edge: "left" | "right",
    targetFrame: number,
    framePeriodMs: number,
): ResizeProjectedBlockPlan {
    const parentId = block.userBlockId ?? block.id;
    const parent = edits.blocks.find((item) => item.id === parentId);
    if (parent === undefined || parent.geometry.kind !== "take") {
        throw new ParamBlockPlanError("block_not_found");
    }
    const runs = runMembersForUser(clips, parent, framePeriodMs);
    const run =
        runs.find((item) => item.id === block.id) ??
        runs.find(
            (item) => item.startFrame <= targetFrame && item.endFrameExclusive >= targetFrame,
        ) ??
        (edge === "right" ? runs[runs.length - 1] : runs[0]);
    if (run === undefined) throw new ParamBlockPlanError("internal", "run not found");
    const runKeys = new Set(
        run.members.map((member) => projectedMemberKey(memberSpan(member, member.label))),
    );
    let nextMembers = parent.geometry.members.map((member) => ({ ...member }));
    const warnings: string[] = [];
    let clamped = false;
    /*
     * 多 run 逻辑块的伸缩也必须遵守 Clip / Loop 周期边界与相邻块占用。
     * 旧实现把目标帧直接交给 sourceAtMemberFrame，越过 Clip 末端时得到
     * null 后抛 internal；用户看到的是“拖到边缘就失败”。先把目标钳到
     * 合法边界，再走原来的成员改写。
     */
    const viewBefore = planView(clips, edits, framePeriodMs);
    const neighbor = nearestOtherBlock(viewBefore, block, edge);
    const edgeMember = edge === "right" ? run.members[run.members.length - 1] : run.members[0];
    let effectiveTargetFrame = targetFrame;
    if (edgeMember !== undefined) {
        const clip = clips.find((item) => item.id === edgeMember.clipId);
        if (clip !== undefined) {
            const bounds = findEdgeClipBounds(
                clip,
                projectionForClip(clip),
                edgeMember.cycle,
                framePeriodMs,
            );
            if (edge === "right") {
                effectiveTargetFrame = Math.min(
                    effectiveTargetFrame,
                    bounds.maxFrame,
                    neighbor?.startFrame ?? Number.POSITIVE_INFINITY,
                );
            } else {
                effectiveTargetFrame = Math.max(
                    effectiveTargetFrame,
                    bounds.minFrame,
                    neighbor?.endFrameExclusive ?? Number.NEGATIVE_INFINITY,
                );
            }
        }
    }
    if (effectiveTargetFrame !== targetFrame) {
        clamped = true;
        warnings.push("resize_clamped_to_edge");
    }
    const targetFrameClamped = effectiveTargetFrame;
    if (edge === "right") {
        if (targetFrameClamped >= run.endFrameExclusive) {
            const last = run.members[run.members.length - 1];
            if (last === undefined) throw new ParamBlockPlanError("internal", "run has no members");
            const lastKey = projectedMemberKey(memberSpan(last, last.label));
            const index = nextMembers.findIndex((member) => projectedMemberKey(member) === lastKey);
            if (index < 0) throw new ParamBlockPlanError("internal", "member not found");
            const source = sourceAtMemberFrame(clips, last, targetFrameClamped, framePeriodMs);
            const reversed = memberIsReversed(last, clips);
            if (reversed) {
                if (source < nextMembers[index].sourceStartSec) {
                    nextMembers[index] = { ...nextMembers[index], sourceStartSec: source };
                }
            } else if (source > nextMembers[index].sourceEndSec) {
                nextMembers[index] = { ...nextMembers[index], sourceEndSec: source };
            }
        } else {
            nextMembers = nextMembers.flatMap((member) => {
                if (!runKeys.has(projectedMemberKey(member))) return [member];
                const projected = memberProjectionOfRun(run, member);
                if (projected === undefined) return [member];
                if (projected.endFrameExclusive <= targetFrameClamped) return [member];
                if (projected.startFrame >= targetFrameClamped) return [];
                const source = sourceAtMemberFrame(
                    clips,
                    projected,
                    targetFrameClamped,
                    framePeriodMs,
                );
                const reversed = memberIsReversed(projected, clips);
                return [
                    reversed
                        ? { ...member, sourceStartSec: source }
                        : { ...member, sourceEndSec: source },
                ];
            });
        }
    } else if (targetFrameClamped <= run.startFrame) {
        const first = run.members[0];
        if (first === undefined) throw new ParamBlockPlanError("internal", "run has no members");
        const index = nextMembers.findIndex((member) => runKeys.has(projectedMemberKey(member)));
        if (index < 0) throw new ParamBlockPlanError("internal", "member not found");
        const source = sourceAtMemberFrame(clips, first, targetFrameClamped, framePeriodMs);
        const reversed = memberIsReversed(first, clips);
        if (reversed) {
            if (source > nextMembers[index].sourceEndSec) {
                nextMembers[index] = { ...nextMembers[index], sourceEndSec: source };
            }
        } else if (source < nextMembers[index].sourceStartSec) {
            nextMembers[index] = { ...nextMembers[index], sourceStartSec: source };
        }
    } else {
        nextMembers = nextMembers.flatMap((member) => {
            if (!runKeys.has(projectedMemberKey(member))) return [member];
            const projected = memberProjectionOfRun(run, member);
            if (projected === undefined) return [member];
            if (projected.startFrame >= targetFrameClamped) return [member];
            if (projected.endFrameExclusive <= targetFrameClamped) return [];
            const source = sourceAtMemberFrame(clips, projected, targetFrameClamped, framePeriodMs);
            const reversed = memberIsReversed(projected, clips);
            return [
                reversed
                    ? { ...member, sourceEndSec: source }
                    : { ...member, sourceStartSec: source },
            ];
        });
    }
    const expanded = nextMembers.flatMap((span) => normalizeSpanForProjection(clips, span));
    const ordered = orderSpansByProjection(clips, expanded, framePeriodMs);
    if (ordered.length === 0) {
        const next = removeOrTombstone(edits, parent, clips, framePeriodMs);
        return {
            edits: next,
            viewAfter: planView(clips, next, framePeriodMs),
            targetSpan: null,
            removedIds: [parent.id],
            warnings,
            clamped,
        };
    }
    const next = placeUserBlock(edits, {
        ...parent,
        geometry: { kind: "take", members: ordered },
    });
    const viewAfter = planView(clips, next, framePeriodMs);
    const targetRuns = viewAfter.blocks.filter((item) => logicalBlockId(item) === parent.id);
    if (targetRuns.length === 0) throw new ParamBlockPlanError("internal", "resize result missing");
    return {
        edits: next,
        viewAfter,
        targetSpan: {
            startFrame: Math.min(...targetRuns.map((item) => item.startFrame)),
            endFrameExclusive: Math.max(...targetRuns.map((item) => item.endFrameExclusive)),
        },
        removedIds: [],
        warnings,
        clamped,
    };
}

function removeOrTombstone(
    working: ParamBlockEditSet,
    user: UserParamBlock,
    _clips: readonly ParamBlockSourceClip[],
    _framePeriodMs: number,
): ParamBlockEditSet {
    const isManual = user.manual === true && user.baseCover === undefined;
    if (isManual || user.baseCover?.full === false) {
        return {
            ...working,
            revision: working.revision + 1,
            blocks: working.blocks.filter((block) => block.id !== user.id),
        };
    }
    const tombstone: UserParamBlock = {
        ...user,
        id: `tomb:${user.id}`,
        deleted: true,
        manual: false,
        value: null,
        transitionOutSec: undefined,
        createdSeq: nextSeq(working),
        ...(user.baseCover === undefined ? {} : { baseCover: user.baseCover }),
    };
    return replaceBlock(working, user.id, [tombstone]);
}

function rootResizePlan(
    working: ParamBlockEditSet,
    user: UserParamBlock,
    edge: "left" | "right",
    targetFrame: number,
    framePeriodMs: number,
    clips: readonly ParamBlockSourceClip[],
): ResizeProjectedBlockPlan {
    const span = user.geometry.kind === "root" ? user.geometry.span : null;
    if (span === null) throw new ParamBlockPlanError("internal");
    const minSec = framePeriodMs / 1000;
    const targetSec = toSec(targetFrame, framePeriodMs);
    const nextSpan: RootSpan =
        edge === "left"
            ? { startSec: Math.max(0, targetSec), endSec: span.endSec }
            : { startSec: span.startSec, endSec: Math.max(span.startSec + minSec, targetSec) };
    if (nextSpan.endSec <= nextSpan.startSec + EPS) {
        const edits = removeOrTombstone(working, user, clips, framePeriodMs);
        return {
            edits,
            viewAfter: planView(clips, edits, framePeriodMs),
            targetSpan: null,
            removedIds: [user.id],
            warnings: [],
            clamped: false,
        };
    }
    const edits = placeUserBlock(working, { ...user, geometry: { kind: "root", span: nextSpan } });
    const viewAfter = planView(clips, edits, framePeriodMs);
    const block = viewAfter.blocks.find((item) => item.id === user.id);
    if (block === undefined) throw new ParamBlockPlanError("internal", "resize result missing");
    return {
        edits,
        viewAfter,
        targetSpan: spanOfBlock(block),
        removedIds: [],
        warnings: [],
        clamped: false,
    };
}

function findEdgeClipBounds(
    clip: ParamBlockSourceClip,
    projection: ReturnType<typeof projectionForClip>,
    cycle: number,
    framePeriodMs: number,
): { minFrame: number; maxFrame: number } {
    const clipStart = toFrame(clip.startSec, framePeriodMs);
    const clipEnd = toFrame(clip.startSec + clip.lengthSec, framePeriodMs);
    if (projection.loopEnabled && projection.loopCycleSec !== null) {
        const cycleTimeline = projection.loopCycleSec / Math.max(1e-9, projection.rate);
        const cycleStart = toFrame(
            projection.projectStartSec + cycle * cycleTimeline,
            framePeriodMs,
        );
        const cycleEnd = toFrame(
            projection.projectStartSec + (cycle + 1) * cycleTimeline,
            framePeriodMs,
        );
        return {
            minFrame: Math.max(clipStart, cycleStart),
            maxFrame: Math.min(clipEnd, cycleEnd),
        };
    }
    return { minFrame: clipStart, maxFrame: clipEnd };
}

function nearestOtherBlock(
    view: ReturnType<typeof composeParamBlockView>,
    block: ProjectedParamBlock,
    edge: "left" | "right",
): ProjectedParamBlock | null {
    const candidates = view.blocks
        .filter((item) => item.id !== block.id)
        .filter((item) =>
            edge === "right"
                ? item.startFrame >= block.endFrameExclusive - 1
                : item.endFrameExclusive <= block.startFrame + 1,
        )
        .sort((a, b) =>
            edge === "right"
                ? a.startFrame - b.startFrame
                : b.endFrameExclusive - a.endFrameExclusive,
        );
    return candidates[0] ?? null;
}

function resizeGroupPlan(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    edge: "left" | "right",
    targetFrame: number,
    framePeriodMs: number,
): ResizeProjectedBlockPlan {
    const groupId = block.userBlockId ?? block.id;
    const group = edits.blocks.find((candidate) => candidate.id === groupId);
    if (group === undefined || group.geometry.kind !== "group") {
        throw new ParamBlockPlanError("block_not_found");
    }
    const children = group.geometry.children
        .slice()
        .sort(
            (a, b) =>
                firstProjectedFrame(clips, a, framePeriodMs) -
                firstProjectedFrame(clips, b, framePeriodMs),
        );
    if (children.length === 0) throw new ParamBlockPlanError("internal", "group has no children");
    const projectedChildren = children.map((child) => ({
        child,
        projected: projectLogicalUserBlock(clips, child, framePeriodMs),
    }));
    const projectedFirst = projectedChildren[0]?.projected;
    const projectedLast = projectedChildren[projectedChildren.length - 1]?.projected;
    if (
        projectedFirst === null ||
        projectedFirst === undefined ||
        projectedLast === null ||
        projectedLast === undefined
    ) {
        throw new ParamBlockPlanError("internal", "group child not projected");
    }
    const groupStart = Math.min(
        ...projectedChildren.map((item) => item.projected?.startFrame ?? Infinity),
    );
    const groupEnd = Math.max(
        ...projectedChildren.map((item) => item.projected?.endFrameExclusive ?? -Infinity),
    );
    if (edge === "right" && targetFrame <= groupStart + 1) {
        return deleteGroupAsResize(clips, edits, block, framePeriodMs);
    }
    if (edge === "left" && targetFrame >= groupEnd - 1) {
        return deleteGroupAsResize(clips, edits, block, framePeriodMs);
    }

    const kept: UserParamBlock[] = [];
    const warnings: string[] = [];
    let clamped = false;
    const resizeChild = (
        child: UserParamBlock,
        projected: ProjectedParamBlock,
        childEdge: "left" | "right",
    ): ResizeProjectedBlockPlan =>
        child.geometry.kind === "take"
            ? resizeLogicalUserBlock(
                  clips,
                  { schemaVersion: 2, revision: 0, blocks: [child] },
                  projected,
                  childEdge,
                  targetFrame,
                  framePeriodMs,
              )
            : planResizeProjectedBlock(
                  clips,
                  { schemaVersion: 2, revision: 0, blocks: [child] },
                  projected,
                  childEdge,
                  targetFrame,
                  framePeriodMs,
              );
    if (edge === "right") {
        for (const item of projectedChildren) {
            if (item.projected === null) continue;
            if (item.projected.endFrameExclusive <= targetFrame) {
                kept.push(item.child);
            } else if (item.projected.startFrame >= targetFrame) {
                break;
            } else {
                const plan = resizeChild(item.child, item.projected, "right");
                const result = plan.edits.blocks[0];
                if (result !== undefined) kept.push(result);
                warnings.push(...plan.warnings);
                clamped ||= plan.clamped;
                break;
            }
        }
        if (kept.length === 0) return deleteGroupAsResize(clips, edits, block, framePeriodMs);
        const last = kept[kept.length - 1];
        const lastProjected = projectLogicalUserBlock(clips, last, framePeriodMs);
        if (
            targetFrame >= groupEnd &&
            lastProjected !== null &&
            lastProjected.endFrameExclusive < targetFrame
        ) {
            kept.pop();
            const plan = resizeChild(last, lastProjected, "right");
            kept.push(...plan.edits.blocks);
            warnings.push(...plan.warnings);
            clamped ||= plan.clamped;
        }
    } else {
        for (const item of [...projectedChildren].reverse()) {
            if (item.projected === null) continue;
            if (item.projected.startFrame >= targetFrame) {
                kept.push(item.child);
            } else if (item.projected.endFrameExclusive <= targetFrame) {
                break;
            } else {
                const plan = resizeChild(item.child, item.projected, "left");
                const result = plan.edits.blocks[0];
                if (result !== undefined) kept.push(result);
                warnings.push(...plan.warnings);
                clamped ||= plan.clamped;
                break;
            }
        }
        kept.reverse();
        if (kept.length === 0) return deleteGroupAsResize(clips, edits, block, framePeriodMs);
        const first = kept[0];
        const firstProjected = projectLogicalUserBlock(clips, first, framePeriodMs);
        if (
            targetFrame <= groupStart &&
            firstProjected !== null &&
            firstProjected.startFrame > targetFrame
        ) {
            kept.shift();
            const plan = resizeChild(first, firstProjected, "left");
            kept.unshift(...plan.edits.blocks);
            warnings.push(...plan.warnings);
            clamped ||= plan.clamped;
        }
    }
    if (kept.length === 0) return deleteGroupAsResize(clips, edits, block, framePeriodMs);
    /*
     * 被缩掉的 child 不能凭空消失：base 派生 child 携带的 baseCover 是
     * "这块基块已经被替代"的唯一证据。丢掉它，compose 会把被缩掉的基块
     * 重新露出来。手工 child 没有 baseCover，直接丢弃即可。
     */
    const keptIds = new Set(kept.map((child) => child.id));
    const dropped = children.filter((child) => !keptIds.has(child.id));
    const tombstones: UserParamBlock[] = [];
    let tombSeq = nextSeq(edits);
    for (const child of dropped) {
        const childTombstones = collectBaseDerivedTombstones(child, tombSeq);
        tombstones.push(...childTombstones);
        tombSeq += childTombstones.length;
    }
    const side = groupSideBlock(
        group,
        kept,
        framePeriodMs,
        clips,
        nextSeq(edits) + tombstones.length,
        group.id,
    );
    const next = replaceTopLevelBlocks(edits, new Set([group.id]), [side, ...tombstones]);
    const viewAfter = planView(clips, next, framePeriodMs);
    const target =
        viewAfter.blocks.find(
            (candidate) => candidate.id === side.id || candidate.userBlockId === side.id,
        ) ??
        viewAfter.blocks.find(
            (candidate) =>
                candidate.startFrame < targetFrame && candidate.endFrameExclusive > targetFrame,
        );
    if (target === undefined)
        throw new ParamBlockPlanError("internal", "group resize result missing");
    const beforeIds = new Set(planView(clips, edits, framePeriodMs).blocks.map((item) => item.id));
    const afterIds = new Set(viewAfter.blocks.map((item) => item.id));
    return {
        edits: next,
        viewAfter,
        targetSpan: spanOfBlock(target),
        removedIds: [...beforeIds].filter((id) => !afterIds.has(id)),
        warnings,
        clamped,
    };
}

function deleteGroupAsResize(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    framePeriodMs: number,
): ResizeProjectedBlockPlan {
    const result = deleteProjectedBlocks(clips, edits, [block], framePeriodMs);
    return {
        edits: result.edits,
        viewAfter: planView(clips, result.edits, framePeriodMs),
        targetSpan: null,
        removedIds: [block.userBlockId ?? block.id],
        warnings: [],
        clamped: false,
    };
}

/**
 * 伸缩计划：重写**工程投影顺序**的成员区间。
 *
 * 缩短时必须删除被跨过的成员，并把落点所在成员裁到目标；扩展时只改边缘成员，
 * 由 `placeUserBlock` 按源域裁剪被覆盖的旧块。倒放时右边缘改 sourceStart、
 * 左边缘改 sourceEnd。
 */
export function planResizeProjectedBlock(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    edge: "left" | "right",
    targetFrame: number,
    framePeriodMs: number,
): ResizeProjectedBlockPlan {
    const viewBefore = planView(clips, edits, framePeriodMs);
    const current = findViewBlock(viewBefore, block.id);
    if (block.kind === "grouped") {
        return resizeGroupPlan(clips, edits, current, edge, targetFrame, framePeriodMs);
    }
    if (current.userBlockId !== undefined && current.userBlockId !== current.id) {
        return resizeLogicalUserBlock(clips, edits, current, edge, targetFrame, framePeriodMs);
    }
    const ensured = ensureEditableUserBlock(clips, edits, current, framePeriodMs);
    const working = ensured.edits;
    const user = ensured.user;
    if (user.geometry.kind === "group") {
        return resizeGroupPlan(clips, working, block, edge, targetFrame, framePeriodMs);
    }
    if (user.geometry.kind === "root") {
        return rootResizePlan(working, user, edge, targetFrame, framePeriodMs, clips);
    }
    const members = current.members;
    if (members.length === 0) throw new ParamBlockPlanError("internal", "no members");
    const edgeMember = edge === "left" ? members[0] : members[members.length - 1];
    const clip = clips.find((item) => item.id === edgeMember.clipId);
    if (clip === undefined) throw new ParamBlockPlanError("internal", "member clip missing");
    const projection = projectionForClip(clip);
    const bounds = findEdgeClipBounds(clip, projection, edgeMember.cycle, framePeriodMs);
    const minWidth = 1;
    let target = targetFrame;
    let clamped = false;
    const warnings: string[] = [];

    /*
     * 不允许跨到“不同源”的邻居：那种扩展无法用源域区间裁剪表达。钳在邻居边界，
     * 并返回警告；同一 Clip/Take/cycle 的邻居可以由 placeUserBlock 正常裁剪。
     */
    const neighbor = nearestOtherBlock(viewBefore, current, edge);
    if (neighbor !== null && neighbor.members.length > 0) {
        const neighborEdge =
            edge === "right" ? neighbor.members[0] : neighbor.members[neighbor.members.length - 1];
        if (!sameSource(edgeMember, neighborEdge)) {
            if (edge === "right" && target > neighbor.startFrame) {
                target = neighbor.startFrame;
                clamped = true;
                warnings.push("resize-blocked-by-other-source");
            } else if (edge === "left" && target < neighbor.endFrameExclusive) {
                target = neighbor.endFrameExclusive;
                clamped = true;
                warnings.push("resize-blocked-by-other-source");
            }
        }
    }
    if (edge === "right") {
        const lower = current.startFrame + minWidth;
        if (target <= lower) {
            const next = removeOrTombstone(working, user, clips, framePeriodMs);
            return {
                edits: next,
                viewAfter: planView(clips, next, framePeriodMs),
                targetSpan: null,
                removedIds: [user.id],
                warnings,
                clamped,
            };
        }
        if (target > bounds.maxFrame) {
            target = bounds.maxFrame;
            clamped = true;
            warnings.push("resize-clamped-to-clip");
        }
        if (target < lower) target = lower;
    } else {
        const upper = current.endFrameExclusive - minWidth;
        if (target >= upper) {
            const next = removeOrTombstone(working, user, clips, framePeriodMs);
            return {
                edits: next,
                viewAfter: planView(clips, next, framePeriodMs),
                targetSpan: null,
                removedIds: [user.id],
                warnings,
                clamped,
            };
        }
        if (target < bounds.minFrame) {
            target = bounds.minFrame;
            clamped = true;
            warnings.push("resize-clamped-to-clip");
        }
        if (target > upper) target = upper;
    }

    let nextMembers: TakeSpan[] = members.map(projectedSpanOfMember);
    if (edge === "right") {
        if (target >= current.endFrameExclusive) {
            const last = members[members.length - 1];
            const source = sourceAtMemberFrame(clips, last, target, framePeriodMs);
            const reversed = memberIsReversed(last, clips);
            const width = minSourceWidth(clips, last, framePeriodMs);
            const span = nextMembers[nextMembers.length - 1];
            if (reversed) {
                if (source >= span.sourceEndSec - width) {
                    throw new ParamBlockPlanError("resize_too_short");
                }
                nextMembers[nextMembers.length - 1] = { ...span, sourceStartSec: source };
            } else {
                if (source <= span.sourceStartSec + width) {
                    throw new ParamBlockPlanError("resize_too_short");
                }
                nextMembers[nextMembers.length - 1] = { ...span, sourceEndSec: source };
            }
        } else {
            const hitIndex = members.findIndex(
                (member) => member.startFrame < target && target < member.endFrameExclusive,
            );
            if (hitIndex >= 0) {
                const hit = members[hitIndex];
                const source = sourceAtMemberFrame(clips, hit, target, framePeriodMs);
                const reversed = memberIsReversed(hit, clips);
                const width = minSourceWidth(clips, hit, framePeriodMs);
                const span = nextMembers[hitIndex];
                if (reversed) {
                    if (source <= span.sourceStartSec + width) {
                        nextMembers = nextMembers.slice(0, hitIndex);
                    } else {
                        nextMembers[hitIndex] = { ...span, sourceStartSec: source };
                        nextMembers = nextMembers.slice(0, hitIndex + 1);
                    }
                } else {
                    if (source >= span.sourceEndSec - width) {
                        nextMembers = nextMembers.slice(0, hitIndex);
                    } else {
                        nextMembers[hitIndex] = { ...span, sourceEndSec: source };
                        nextMembers = nextMembers.slice(0, hitIndex + 1);
                    }
                }
            } else {
                const kept = members
                    .map((member, index) => ({ member, index }))
                    .filter((item) => item.member.endFrameExclusive <= target);
                if (kept.length === 0) {
                    const next = removeOrTombstone(working, user, clips, framePeriodMs);
                    return {
                        edits: next,
                        viewAfter: planView(clips, next, framePeriodMs),
                        targetSpan: null,
                        removedIds: [user.id],
                        warnings,
                        clamped,
                    };
                }
                nextMembers = kept.map((item) => projectedSpanOfMember(item.member));
                const lastKept = kept[kept.length - 1].member;
                if (lastKept.endFrameExclusive < target) {
                    const source = sourceAtMemberFrame(clips, lastKept, target, framePeriodMs);
                    const reversed = memberIsReversed(lastKept, clips);
                    const span = nextMembers[nextMembers.length - 1];
                    const width = minSourceWidth(clips, lastKept, framePeriodMs);
                    const canExtend = reversed
                        ? source < span.sourceStartSec - width
                        : source > span.sourceEndSec + width;
                    if (canExtend) {
                        nextMembers[nextMembers.length - 1] = reversed
                            ? { ...span, sourceStartSec: source }
                            : { ...span, sourceEndSec: source };
                    } else {
                        warnings.push("resize-stopped-at-member");
                    }
                }
            }
        }
    } else if (target <= current.startFrame) {
        const first = members[0];
        const source = sourceAtMemberFrame(clips, first, target, framePeriodMs);
        const reversed = memberIsReversed(first, clips);
        const width = minSourceWidth(clips, first, framePeriodMs);
        const span = nextMembers[0];
        if (reversed) {
            if (source <= span.sourceStartSec + width) {
                throw new ParamBlockPlanError("resize_too_short");
            }
            nextMembers[0] = { ...span, sourceEndSec: source };
        } else {
            if (source >= span.sourceEndSec - width) {
                throw new ParamBlockPlanError("resize_too_short");
            }
            nextMembers[0] = { ...span, sourceStartSec: source };
        }
    } else {
        const hitIndex = members.findIndex(
            (member) => member.startFrame < target && target < member.endFrameExclusive,
        );
        if (hitIndex >= 0) {
            const hit = members[hitIndex];
            const source = sourceAtMemberFrame(clips, hit, target, framePeriodMs);
            const reversed = memberIsReversed(hit, clips);
            const width = minSourceWidth(clips, hit, framePeriodMs);
            const span = nextMembers[hitIndex];
            if (reversed) {
                if (source >= span.sourceEndSec - width) {
                    nextMembers = nextMembers.slice(hitIndex + 1);
                } else {
                    nextMembers[hitIndex] = { ...span, sourceEndSec: source };
                    nextMembers = nextMembers.slice(hitIndex);
                }
            } else {
                if (source <= span.sourceStartSec + width) {
                    nextMembers = nextMembers.slice(hitIndex + 1);
                } else {
                    nextMembers[hitIndex] = { ...span, sourceStartSec: source };
                    nextMembers = nextMembers.slice(hitIndex);
                }
            }
        } else {
            const kept = members
                .map((member, index) => ({ member, index }))
                .filter((item) => item.member.startFrame >= target);
            if (kept.length === 0) {
                const next = removeOrTombstone(working, user, clips, framePeriodMs);
                return {
                    edits: next,
                    viewAfter: planView(clips, next, framePeriodMs),
                    targetSpan: null,
                    removedIds: [user.id],
                    warnings,
                    clamped,
                };
            }
            nextMembers = kept.map((item) => projectedSpanOfMember(item.member));
            const firstKept = kept[0].member;
            if (firstKept.startFrame > target) {
                const source = sourceAtMemberFrame(clips, firstKept, target, framePeriodMs);
                const reversed = memberIsReversed(firstKept, clips);
                const span = nextMembers[0];
                const width = minSourceWidth(clips, firstKept, framePeriodMs);
                const canExtend = reversed
                    ? source > span.sourceEndSec + width
                    : source < span.sourceStartSec - width;
                if (canExtend) {
                    nextMembers[0] = reversed
                        ? { ...span, sourceEndSec: source }
                        : { ...span, sourceStartSec: source };
                } else {
                    warnings.push("resize-stopped-at-member");
                }
            }
        }
    }

    /*
     * Loop 成员在扩展后可能跨过 anchor/media 边界：按周期拆成多个成员。
     * 这一步保证 compose 的每个成员都只覆盖一个周期的剩余部分。
     */
    const expanded = nextMembers.flatMap((span) => normalizeSpanForProjection(clips, span));
    const ordered = orderSpansByProjection(clips, expanded, framePeriodMs);
    if (ordered.length === 0) {
        const next = removeOrTombstone(working, user, clips, framePeriodMs);
        return {
            edits: next,
            viewAfter: planView(clips, next, framePeriodMs),
            targetSpan: null,
            removedIds: [user.id],
            warnings,
            clamped,
        };
    }
    const next = placeUserBlock(working, {
        ...user,
        geometry: { kind: "take", members: ordered },
    });
    const viewAfter = planView(clips, next, framePeriodMs);
    const targetBlocks = viewAfter.blocks.filter(
        (item) => item.id === user.id || item.userBlockId === user.id,
    );
    const targetBlock =
        targetBlocks.find(
            (item) => item.startFrame <= targetFrame && targetFrame <= item.endFrameExclusive,
        ) ?? targetBlocks[0];
    if (targetBlock === undefined) {
        throw new ParamBlockPlanError("internal", "resize result missing");
    }
    const targetSpan = spanOfBlock(targetBlock);
    const edgeActual = edge === "right" ? targetSpan.endFrameExclusive : targetSpan.startFrame;
    if (!clamped && edgeActual !== target) {
        throw new ParamBlockPlanError("internal", `resize edge ${edgeActual} != ${target}`);
    }
    const beforeIds = new Set(viewBefore.blocks.map((item) => item.id));
    const afterIds = new Set(viewAfter.blocks.map((item) => item.id));
    return {
        edits: next,
        viewAfter,
        targetSpan,
        removedIds: [...beforeIds].filter((id) => !afterIds.has(id)),
        warnings,
        clamped,
    };
}
