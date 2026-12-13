/**
 * Reversible block deletion: tombstones and restore snapshots.
 * Split out of `../paramBlockEditing.ts`; importers keep using that module.
 */

import { type ParamBlockSourceClip } from "../paramBlockProjection";
import { composeParamBlockView } from "../paramBlockComposition";
import {
    type UserParamBlock,
    flattenGroupChildren,
    type ParamBlockEditSet,
    type ProjectedParamBlock,
    logicalBlockId,
} from "../paramBlockTypes";
import { baseCoverKey, sameMemberSet, nextSeq } from "./spans";
import { ensureLogicalUserBlock, placeUserBlock } from "./placement";

/**
 * 递归收集组内所有需要保留的 base 派生叶子墓碑。
 *
 * 删除 / 缩短组时不能只看直接 children：嵌套组里的 base 派生 leaf 一旦
 * 丢掉 baseCover，基块会在原位置复活。手工 leaf（manual 且无 baseCover）
 * 不生成墓碑。
 */
export function collectBaseDerivedTombstones(
    group: UserParamBlock,
    startSeq: number,
): UserParamBlock[] {
    const tombstones: UserParamBlock[] = [];
    let seq = startSeq;
    for (const leaf of flattenGroupChildren(group)) {
        if (leaf.manual === true && leaf.baseCover === undefined) continue;
        if (leaf.baseCover?.full === false) continue;
        if (leaf.geometry.kind !== "take") continue;
        tombstones.push({
            id: "tomb:" + leaf.id,
            geometry: {
                kind: "take",
                members: leaf.geometry.members.map((member) => ({ ...member })),
            },
            deleted: true,
            manual: false,
            createdSeq: seq,
            ...(leaf.baseCover === undefined ? {} : { baseCover: leaf.baseCover }),
        });
        seq += 1;
    }
    return tombstones;
}

function tombstoneMatchesBlock(tombstone: UserParamBlock, block: UserParamBlock): boolean {
    if (tombstone.deleted !== true || tombstone.geometry.kind !== "take") return false;
    if (block.geometry.kind !== "take") return false;
    const tombstoneCover = baseCoverKey(tombstone.baseCover);
    const blockCover = baseCoverKey(block.baseCover);
    if (tombstoneCover !== null && blockCover !== null && tombstoneCover === blockCover) {
        return true;
    }
    return sameMemberSet(tombstone.geometry.members, block.geometry.members);
}

export interface DeletedParamBlockSnapshot {
    readonly block: UserParamBlock;
    /** 删除发生时的根；根切换后“恢复删除”不得把旧根源区间插进新根。 */
    readonly rootTrackId?: string;
    /** 组删除时为 base 派生 child 生成的墓碑；恢复时按 id 精确移除。 */
    readonly childTombstones?: readonly UserParamBlock[];
}

/** 删除块并返回精确到源区间的可逆快照。base / 多 run 片段先物化。 */
export function deleteProjectedBlocks(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    selected: readonly ProjectedParamBlock[],
    framePeriodMs: number,
): { edits: ParamBlockEditSet; deleted: DeletedParamBlockSnapshot[] } {
    let working = edits;
    const deleted: DeletedParamBlockSnapshot[] = [];
    const removed = new Set<string>();
    for (const block of selected) {
        const logicalId = logicalBlockId(block);
        if (removed.has(logicalId)) continue;
        const ensured = ensureLogicalUserBlock(clips, working, block, framePeriodMs);
        working = ensured.edits;
        if (removed.has(ensured.user.id)) continue;
        removed.add(ensured.user.id);
        const childTombstones: UserParamBlock[] = [];
        if (ensured.user.geometry.kind === "group") {
            childTombstones.push(...collectBaseDerivedTombstones(ensured.user, nextSeq(working)));
        }
        /*
         * 删除基块派生块时，墓碑必须同时拥有“它当前实际覆盖的基块片段”。
         * 否则把块拉长到相邻基块上再删除，被覆盖的那段基块会重新露出来。
         * 只对已有 baseCover 的块做；纯手工块仍然不生成墓碑。
         */
        let owned = ensured.user.baseCover;
        if (owned !== undefined) {
            const viewBefore = composeParamBlockView("", clips, working, framePeriodMs);
            const targets = viewBefore.blocks.filter(
                (item) => logicalBlockId(item) === ensured.user.id,
            );
            if (targets.length > 0) {
                const target = {
                    startFrame: Math.min(...targets.map((item) => item.startFrame)),
                    endFrameExclusive: Math.max(...targets.map((item) => item.endFrameExclusive)),
                };
                // 目标块自己会遮住它覆盖的基块；移除目标后再合成，才能看到这些基块。
                const withoutTarget: ParamBlockEditSet = {
                    ...working,
                    blocks: working.blocks.filter((item) => item.id !== ensured.user.id),
                };
                const baseView = composeParamBlockView("", clips, withoutTarget, framePeriodMs);
                const extra = baseView.blocks
                    .filter(
                        (item) =>
                            item.kind === "base" &&
                            item.startFrame < target.endFrameExclusive &&
                            item.endFrameExclusive > target.startFrame,
                    )
                    .flatMap((item) => item.baseCover?.spans ?? []);
                if (extra.length > 0) {
                    const seen = new Set(
                        owned.spans.map(
                            (span) =>
                                `${span.clipId}|${span.takeId}|${span.cycle}|${span.sourceStartSec.toFixed(6)}|${span.sourceEndSec.toFixed(6)}`,
                        ),
                    );
                    const spans = [...owned.spans];
                    for (const span of extra) {
                        const key = `${span.clipId}|${span.takeId}|${span.cycle}|${span.sourceStartSec.toFixed(6)}|${span.sourceEndSec.toFixed(6)}`;
                        if (seen.has(key)) continue;
                        // 已被某个覆盖 span 包含的片段不再追加，避免 baseCover 内部重叠。
                        if (
                            spans.some(
                                (existing) =>
                                    existing.clipId === span.clipId &&
                                    existing.takeId === span.takeId &&
                                    existing.cycle === span.cycle &&
                                    existing.sourceStartSec <= span.sourceStartSec + 1e-7 &&
                                    existing.sourceEndSec >= span.sourceEndSec - 1e-7,
                            )
                        ) {
                            continue;
                        }
                        seen.add(key);
                        spans.push(span);
                    }
                    owned = { spans, full: owned.full };
                }
            }
        }
        working = {
            ...working,
            revision: working.revision + 1,
            blocks: working.blocks.filter((item) => item.id !== ensured.user.id),
        };
        deleted.push({
            block: { ...ensured.user, ...(owned === undefined ? {} : { baseCover: owned }) },
            childTombstones,
        });
    }
    if (deleted.length === 0) throw new Error("block not found");
    const tombstones: UserParamBlock[] = [];
    for (const snapshot of deleted) {
        /*
         * 纯手工块删除后必须让基块回来：它没有 baseCover，也不需要墓碑。
         * 基块派生块（manual=false 或带 baseCover）才需要墓碑，且墓碑携带
         * 同一个 baseCover —— 删除的是“对基块的替代”，不是基块本身。
         */
        if (snapshot.block.manual === true && snapshot.block.baseCover === undefined) continue;
        if (snapshot.block.baseCover?.full === false) continue;
        if (snapshot.block.geometry.kind !== "take") continue;
        if (working.blocks.some((candidate) => tombstoneMatchesBlock(candidate, snapshot.block))) {
            continue;
        }
        tombstones.push({
            id: `tomb:${snapshot.block.id}`,
            geometry: {
                kind: "take",
                members: snapshot.block.geometry.members.map((member) => ({ ...member })),
            },
            deleted: true,
            manual: false,
            createdSeq: nextSeq(working),
            ...(snapshot.block.baseCover === undefined
                ? {}
                : { baseCover: snapshot.block.baseCover }),
        });
    }
    for (const tombstone of tombstones) working = placeUserBlock(working, tombstone);
    for (const snapshot of deleted) {
        for (const tombstone of snapshot.childTombstones ?? []) {
            if (!working.blocks.some((candidate) => candidate.id === tombstone.id)) {
                working = placeUserBlock(working, tombstone);
            }
        }
    }
    return { edits: { ...working, revision: edits.revision + 1 }, deleted };
}

export function restoreDeletedBlocks(
    edits: ParamBlockEditSet,
    snapshots: readonly DeletedParamBlockSnapshot[],
): ParamBlockEditSet {
    if (snapshots.length === 0) throw new Error("no deleted blocks");
    let next = edits;
    for (const snapshot of snapshots) {
        const childTombstoneIds = new Set(
            (snapshot.childTombstones ?? []).map((tombstone) => tombstone.id),
        );
        next = {
            ...next,
            blocks: next.blocks.filter((candidate) => {
                if (childTombstoneIds.has(candidate.id)) return false;
                if (candidate.id === `tomb:${snapshot.block.id}`) return false;
                return !tombstoneMatchesBlock(candidate, snapshot.block);
            }),
        };
        next = placeUserBlock(next, snapshot.block);
    }
    return { ...next, revision: edits.revision + 1 };
}
