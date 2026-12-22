/**
 * `ParamBlockState` edit operations: group, split, create, delete, values, transitions.
 * Split out of `../paramBlocks.ts`; importers keep using that module.
 */

import {
    groupProjectedBlocks,
    ungroupUserBlock,
    ParamBlockEditError,
    ParamBlockPlanError,
    planSplitProjectedBlock,
    createUserBlock,
    deleteProjectedBlocks,
    restoreDeletedBlocks,
    setProjectedBlockTransition,
} from "../paramBlockEditing";
import { type ParamBlockSourceClip, toFrame } from "../paramBlockProjection";
import {
    EMPTY_PARAM_BLOCK_EDIT_SET,
    type ParamBlockEditSet,
    blockMatchesLogicalId,
    logicalBlockId,
    type ProjectedParamBlock,
} from "../paramBlockTypes";
import {
    type ParamBlockState,
    type ParamBlock,
    type BlockGroupResult,
    type ParamBlockEditFailureReason,
    type ParamBlockSplitInput,
    type ParamBlockEditResult,
    type ParamBlockCreateInput,
} from "../paramBlocks";

export const EMPTY_PARAM_BLOCK_STATE: ParamBlockState = {
    editSet: EMPTY_PARAM_BLOCK_EDIT_SET,
    framePeriodMs: 5,
};

function withEdits(state: ParamBlockState, edits: ParamBlockEditSet): ParamBlockState {
    return { ...state, editSet: edits };
}

function paramBlockRangesOverlap(
    ranges: readonly { readonly startSec: number; readonly endSec: number }[],
): boolean {
    const ordered = ranges.slice().sort((a, b) => a.startSec - b.startSec || a.endSec - b.endSec);
    for (let index = 1; index < ordered.length; index += 1) {
        if (ordered[index]!.startSec < ordered[index - 1]!.endSec - 1e-6) return true;
    }
    return false;
}

export function canGroupParamBlocks(
    blocks: readonly ParamBlock[],
    selectedIds: readonly string[],
): boolean {
    const identities = new Set<string>();
    for (const block of blocks) {
        if (selectedIds.some((id) => blockMatchesLogicalId(block, id))) {
            identities.add(logicalBlockId(block));
        }
    }
    if (identities.size < 2) return false;
    const selected = [...identities]
        .map((id) => {
            const runs = blocks.filter((block) => logicalBlockId(block) === id);
            return {
                id,
                runs,
                startSec: Math.min(...runs.map((block) => block.startSec)),
                hasRoot: runs.some((block) => block.members.length === 0),
            };
        })
        .sort((a, b) => a.startSec - b.startSec);
    if (
        selected.some((block) => block.runs[0]?.rootTrackId !== selected[0]?.runs[0]?.rootTrackId)
    ) {
        return false;
    }
    const hasRoot = selected.some((block) => block.hasRoot);
    const hasTake = selected.some((block) => !block.hasRoot);
    if (hasRoot && hasTake) return false;
    return !paramBlockRangesOverlap(selected.flatMap((block) => block.runs));
}

export function groupParamBlocks(args: {
    readonly state: ParamBlockState;
    readonly blocks: readonly ParamBlock[];
    readonly selectedBlockIds: readonly string[];
    /** 与派生视图同源的 clip 快照（编组要按它把源域区间并起来）。 */
    readonly clips: readonly ParamBlockSourceClip[];
}): BlockGroupResult {
    const identities = new Set<string>();
    for (const block of args.blocks) {
        if (args.selectedBlockIds.some((id) => blockMatchesLogicalId(block, id))) {
            identities.add(logicalBlockId(block));
        }
    }
    if (identities.size < 2) return { ok: false, reason: "empty" };
    const selected = args.blocks.filter((block) => identities.has(logicalBlockId(block)));
    if (selected.some((block) => block.rootTrackId !== selected[0]?.rootTrackId)) {
        return { ok: false, reason: "different_root" };
    }
    const hasRoot = selected.some((block) => block.members.length === 0);
    const hasTake = selected.some((block) => block.members.length > 0);
    if (hasRoot && hasTake) return { ok: false, reason: "mixed_geometry" };
    if (paramBlockRangesOverlap(selected)) {
        return { ok: false, reason: "overlap" };
    }
    const projected = selected
        .map((block) => block.projected)
        .filter((block): block is ProjectedParamBlock => block !== undefined);
    if (projected.length === 0) return { ok: false, reason: "nothing_to_group" };
    const framePeriodMs = args.state.framePeriodMs;
    try {
        const edits = groupProjectedBlocks(
            args.clips,
            args.state.editSet,
            projected,
            framePeriodMs,
        );
        return { ok: true, state: withEdits(args.state, edits) };
    } catch (error) {
        const message = error instanceof Error ? error.message : "";
        if (message.includes("overlap")) return { ok: false, reason: "overlap" };
        if (message.includes("already grouped")) return { ok: false, reason: "already_grouped" };
        if (message.includes("root and take")) return { ok: false, reason: "mixed_geometry" };
        return { ok: false, reason: "nothing_to_group" };
    }
}
export function ungroupParamBlocks(
    state: ParamBlockState,
    blockIds: readonly string[],
): ParamBlockState {
    let edits = state.editSet;
    for (const id of blockIds) edits = ungroupUserBlock(edits, id);
    return withEdits(state, edits);
}

function editFailureFromError(error: unknown): ParamBlockEditFailureReason {
    if (error instanceof ParamBlockEditError) {
        return error.code === "no_source" ? "no_members" : "too_short";
    }
    if (error instanceof ParamBlockPlanError) {
        switch (error.code) {
            case "split_too_close_to_edge":
                return "too_close_to_edge";
            case "split_at_block_edge":
            case "split_outside_block":
            case "resize_too_short":
                return "too_short";
            case "resize_blocked_by_other_source":
                return "resize_blocked";
            case "block_not_found":
            case "block_deleted":
                return "not_found";
            case "loop_span_crosses_cycle":
                return "multi_fragment_unsupported";
            default:
                return "unknown";
        }
    }
    const message = error instanceof Error ? error.message : "";
    if (message.includes("no source") || message.includes("no members")) return "no_members";
    if (message.includes("not found") || message.includes("missing")) return "not_found";
    return "unknown";
}

export function splitParamBlock(input: ParamBlockSplitInput): ParamBlockEditResult {
    const block = input.block.projected;
    if (block === undefined) return { ok: false, reason: "not_found" };
    const framePeriodMs = input.state.framePeriodMs;
    const frame = toFrame(input.sec, framePeriodMs);
    if (frame <= block.startFrame || frame >= block.endFrameExclusive) {
        return { ok: false, reason: "too_short" };
    }
    try {
        const plan = planSplitProjectedBlock(
            input.clips,
            input.state.editSet,
            block,
            frame,
            framePeriodMs,
        );
        return { ok: true, blockId: plan.rightBlockId, state: withEdits(input.state, plan.edits) };
    } catch (error) {
        return { ok: false, reason: editFailureFromError(error) };
    }
}

export function createParamBlock(input: ParamBlockCreateInput): ParamBlockEditResult {
    const clips = input.clips ?? (input.clip === undefined ? [] : [input.clip]);
    const framePeriodMs = input.state.framePeriodMs;
    try {
        const edits = createUserBlock(
            clips,
            input.state.editSet,
            toFrame(input.startSec, framePeriodMs),
            toFrame(input.endSec, framePeriodMs),
            input.value,
            framePeriodMs,
            input.blockId,
        );
        const actualId = input.blockId ?? edits.blocks[edits.blocks.length - 1]?.id ?? "created";
        return {
            ok: true,
            blockId: actualId,
            state: withEdits(input.state, edits),
        };
    } catch (error) {
        return { ok: false, reason: editFailureFromError(error) };
    }
}

export function deleteParamBlocks(args: {
    readonly state: ParamBlockState;
    readonly blocks: readonly ParamBlock[];
    readonly selectedBlockIds: readonly string[];
    /** 与派生视图同源的 clip 快照（删除要按它把源域区间拆开）。 */
    readonly clips: readonly ParamBlockSourceClip[];
}): ParamBlockEditResult {
    const identities = new Set<string>();
    for (const block of args.blocks) {
        if (args.selectedBlockIds.some((id) => blockMatchesLogicalId(block, id))) {
            identities.add(logicalBlockId(block));
        }
    }
    const selected = args.blocks.filter((block) => identities.has(logicalBlockId(block)));
    if (selected.length === 0) return { ok: false, reason: "not_found" };
    const projected = selected
        .map((block) => block.projected)
        .filter((block): block is ProjectedParamBlock => block !== undefined);
    if (projected.length === 0) return { ok: false, reason: "not_found" };
    const framePeriodMs = args.state.framePeriodMs;
    try {
        const result = deleteProjectedBlocks(
            args.clips,
            args.state.editSet,
            projected,
            framePeriodMs,
        );
        return {
            ok: true,
            blockId: selected[0]!.id,
            state: {
                ...withEdits(args.state, result.edits),
                lastDeletedBlocks: result.deleted.map((snapshot) => ({
                    ...snapshot,
                    rootTrackId: args.state.rootTrackId,
                })),
            },
        };
    } catch (error) {
        return { ok: false, reason: editFailureFromError(error) };
    }
}
export function restoreDeletedParamBlocks(args: {
    readonly state: ParamBlockState;
}): ParamBlockEditResult {
    const deleted = (args.state.lastDeletedBlocks ?? []).filter(
        (snapshot) =>
            snapshot.rootTrackId === undefined ||
            args.state.rootTrackId === undefined ||
            snapshot.rootTrackId === args.state.rootTrackId,
    );
    if (deleted.length === 0) return { ok: false, reason: "not_found" };
    try {
        const edits = restoreDeletedBlocks(args.state.editSet, deleted);
        return {
            ok: true,
            blockId: deleted[0].block.id,
            state: { ...withEdits(args.state, edits), lastDeletedBlocks: [] },
        };
    } catch (error) {
        return { ok: false, reason: editFailureFromError(error) };
    }
}

/**
 * 参数命令改变曲线后，pitch 块的持久化中心不再代表曲线重心 —— 必须清掉，
 * 让块高重新从新曲线派生（否则块会悬空在旧高度）。
 *
 * 只改 `value`，不动几何；调用方应把它当作**布局**变更提交（不进撤销栈）。
 */
export function clearParamBlockValues(
    state: ParamBlockState,
    blockIds?: readonly string[],
): ParamBlockState {
    const ids = blockIds === undefined ? null : new Set(blockIds);
    let changed = false;
    const blocks = state.editSet.blocks.map((block) => {
        if (block.value === undefined || block.value === null) return block;
        if (ids !== null && !ids.has(block.id)) return block;
        changed = true;
        return { ...block, value: null };
    });
    if (!changed) return state;
    return {
        ...state,
        editSet: { ...state.editSet, revision: state.editSet.revision + 1, blocks },
    };
}

/** 把拖拽得到的逻辑中心写回可持久化的用户块 value；自动块没有 value，保持原样。 */
export function setParamBlockLogicalCenters(args: {
    readonly state: ParamBlockState;
    readonly blocks: readonly ParamBlock[];
    readonly centers: readonly (number | null)[] | ReadonlyMap<string, number | null>;
}): ParamBlockState {
    let changed = false;
    /*
     * 多 run 块的 view id 是 `parent:0` / `parent:1`，editSet 里只有 `parent`。
     * 只按 view id 查会让 value 永远写不回去（拖动看着动了，落库没有）。这里同时
     * 按 parent id 与任意一个 run 的 id 查，并让同一块的所有成员共享一个逻辑中心。
     */
    const centerFor = (blockId: string, index: number): number | null => {
        if (args.centers instanceof Map) {
            const direct = args.centers.get(blockId);
            if (direct !== undefined) return direct;
            const run = args.blocks.find(
                (item) => item.userBlockId === blockId || item.id === blockId,
            );
            return run === undefined ? null : (args.centers.get(run.id) ?? null);
        }
        const list = args.centers as readonly (number | null)[];
        if (index >= 0 && list[index] !== undefined) return list[index] ?? null;
        const run = args.blocks.find((item) => item.userBlockId === blockId || item.id === blockId);
        if (run === undefined) return null;
        const runIndex = args.blocks.findIndex((item) => item.id === run.id);
        return runIndex >= 0 ? (list[runIndex] ?? null) : null;
    };
    const blocks = args.state.editSet.blocks.map((block) => {
        const index = args.blocks.findIndex(
            (item) => item.id === block.id || item.userBlockId === block.id,
        );
        const center = centerFor(block.id, index);
        if (center === null || center === undefined || !Number.isFinite(center)) return block;
        if (block.value === center) return block;
        changed = true;
        return { ...block, value: center };
    });
    if (!changed) return args.state;
    const edits = { ...args.state.editSet, revision: args.state.editSet.revision + 1, blocks };
    return withEdits(args.state, edits);
}

export function setParamBlockTransition(args: {
    readonly state: ParamBlockState;
    readonly left: ParamBlock;
    readonly right: ParamBlock;
    readonly transitionSec: number;
    /** 与派生视图同源的 clip 快照（过渡宽度按源域速率折算成帧）。 */
    readonly clips: readonly ParamBlockSourceClip[];
}): ParamBlockEditResult {
    if (args.left.projected === undefined) return { ok: false, reason: "not_found" };
    const framePeriodMs = args.state.framePeriodMs;
    try {
        const edits = setProjectedBlockTransition(
            args.clips,
            args.state.editSet,
            args.left.projected,
            args.transitionSec,
            framePeriodMs,
        );
        return { ok: true, blockId: args.left.id, state: withEdits(args.state, edits) };
    } catch {
        return { ok: false, reason: "not_found" };
    }
}
