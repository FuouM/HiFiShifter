/**
 * Port of `param_blocks/types.rs` (the block helpers and `ParamBlockEditSet::replace`) and
 * `param_blocks/validate.rs`. Error strings match the kernel.
 */

import type {
    ParamBlockEditSet,
    ParamBlockView,
    TakeSpan,
    UserParamBlock,
} from "../../serde/kernelSchema.gen.ts";
import { compareCodePoints } from "../numeric.ts";

export const MAX_BLOCKS = 20_000;
export const MAX_MEMBERS = 20_000;
export const MAX_GROUP_DEPTH = 8;

/** `UserParamBlock::members`: the Take geometry's members, else none. */
export function blockMembers(block: UserParamBlock): TakeSpan[] {
    return block.geometry.variant === "Take" ? block.geometry.members : [];
}

export function isTakeBlock(block: UserParamBlock): boolean {
    return block.geometry.variant === "Take";
}

export function isGroupBlock(block: UserParamBlock): boolean {
    return block.geometry.variant === "Group";
}

/** `flatten_children`: a group's leaves (nested groups only in old data). */
export function flattenChildren(block: UserParamBlock): UserParamBlock[] {
    const out: UserParamBlock[] = [];
    const visit = (b: UserParamBlock): void => {
        if (b.geometry.variant === "Group") for (const child of b.geometry.children) visit(child);
        else out.push(b);
    };
    if (block.geometry.variant === "Group")
        for (const child of block.geometry.children) visit(child);
    return out;
}

/** `leaf_members`. */
export function leafMembers(block: UserParamBlock): TakeSpan[] {
    return flattenChildren(block).flatMap((child) => blockMembers(child).map((m) => ({ ...m })));
}

/** `group_common_value`: the value every leaf shares, if any. */
export function groupCommonValue(block: UserParamBlock): number | null {
    const children = flattenChildren(block);
    const first = children[0]?.value ?? null;
    if (first === null) return null;
    return children.every((child) => child.value === first) ? first : null;
}

/** `ParamBlockEditSet::next_seq`. */
export function nextSeq(edits: ParamBlockEditSet): number {
    return edits.blocks.reduce((max, b) => Math.max(max, b.created_seq), 0) + 1;
}

/** `ParamBlockEditSet::replace`: CAS on the revision, sort by (`created_seq`, id), validate. */
export function replaceEditSet(
    edits: ParamBlockEditSet,
    expectedRevision: number,
    blocks: UserParamBlock[],
): ParamBlockEditSet {
    if (edits.revision !== expectedRevision)
        throw new Error("Conflict: parameter block edits changed");
    const next: ParamBlockEditSet = {
        ...structuredClone(edits),
        blocks: [...blocks].sort(
            (a, b) => a.created_seq - b.created_seq || compareCodePoints(a.id, b.id),
        ),
        revision: edits.revision + 1,
    };
    validateEditSet(next);
    return next;
}

function invalid(message: string): never {
    throw new Error(`Invalid: ${message}`);
}

/** `validate_edit_set` (throws the kernel's error string). */
export function validateEditSet(edits: ParamBlockEditSet): void {
    if (edits.schema_version !== 2) invalid("parameter block schema version");
    const state = { total: 0, ids: new Set<string>() };
    for (const block of edits.blocks) validateBlock(block, 0, state);
    if (state.total > MAX_BLOCKS) invalid("parameter block count exceeded");
}

/** Rust `String::len`: UTF-8 bytes. */
function byteLength(text: string): number {
    return new TextEncoder().encode(text).length;
}

function validSpan(span: TakeSpan): boolean {
    return (
        span.clip_id.length > 0 &&
        span.take_id.length > 0 &&
        Number.isFinite(span.source_start_sec) &&
        Number.isFinite(span.source_end_sec) &&
        span.source_end_sec > span.source_start_sec
    );
}

function sameSource(a: TakeSpan, b: TakeSpan): boolean {
    return a.clip_id === b.clip_id && a.take_id === b.take_id && a.cycle === b.cycle;
}

function validateBlock(
    block: UserParamBlock,
    depth: number,
    state: { total: number; ids: Set<string> },
): void {
    if (depth > MAX_GROUP_DEPTH) invalid("parameter block group depth");
    state.total += 1;
    if (state.total > MAX_BLOCKS) invalid("parameter block count exceeded");
    if (block.id.length === 0 || byteLength(block.id) > 512 || state.ids.has(block.id))
        invalid("parameter block id");
    state.ids.add(block.id);
    if (block.deleted && isGroupBlock(block)) invalid("deleted grouped block");
    const g = block.geometry;
    if (g.variant === "Take") {
        if (g.members.length === 0 || g.members.length > MAX_MEMBERS)
            invalid("parameter block members");
        g.members.forEach((member, index) => {
            if (!validSpan(member)) invalid("parameter block source span");
            for (const other of g.members.slice(0, index)) {
                if (
                    sameSource(member, other) &&
                    member.source_start_sec < other.source_end_sec - 1e-9 &&
                    other.source_start_sec < member.source_end_sec - 1e-9
                )
                    invalid("parameter block overlapping members");
            }
        });
    } else if (g.variant === "Root") {
        if (block.deleted) invalid("deleted root block");
        if (
            !Number.isFinite(g.span.start_sec) ||
            !Number.isFinite(g.span.end_sec) ||
            g.span.end_sec <= g.span.start_sec
        )
            invalid("parameter block root span");
        if (block.base_cover !== null) invalid("root block base cover");
    } else {
        if (block.deleted) invalid("deleted grouped block");
        if (g.children.length < 2 || g.children.length > MAX_MEMBERS)
            invalid("parameter block group members");
        if (block.base_cover !== null) invalid("group block base cover");
        for (const child of g.children) {
            if (child.deleted) invalid("deleted group child");
            validateBlock(child, depth + 1, state);
        }
        const leaves = flattenChildren(block);
        const hasTake = leaves.some(isTakeBlock);
        const hasRoot = leaves.some((leaf) => leaf.geometry.variant === "Root");
        if (hasTake && hasRoot) invalid("mixed parameter block group geometry");
    }
    const width = block.transition_out_sec;
    if (width !== null && (!Number.isFinite(width) || width < 0))
        invalid("parameter block transition");
    if (block.value !== null && !Number.isFinite(block.value)) invalid("parameter block value");
    const cover = block.base_cover;
    if (cover !== null) {
        if (cover.spans.length === 0 || cover.spans.length > MAX_MEMBERS)
            invalid("parameter block base cover");
        cover.spans.forEach((span, index) => {
            if (!validSpan(span)) invalid("parameter block base cover span");
            for (const other of cover.spans.slice(0, index)) {
                if (
                    sameSource(span, other) &&
                    Math.abs(span.source_start_sec - other.source_start_sec) <= 1e-9 &&
                    Math.abs(span.source_end_sec - other.source_end_sec) <= 1e-9
                )
                    invalid("parameter block base cover duplicate");
            }
        });
    }
}

/** `validate_view`. */
export function validateView(view: ParamBlockView): void {
    if (
        view.schema_version !== 1 ||
        !Number.isFinite(view.frame_period_ms) ||
        view.frame_period_ms <= 0
    )
        invalid("parameter block view schema");
    if (view.blocks.length > MAX_BLOCKS) invalid("parameter block view count");
    const ids = new Set<string>();
    let previousEnd = 0;
    for (const block of view.blocks) {
        if (
            block.id.length === 0 ||
            byteLength(block.id) > 512 ||
            ids.has(block.id) ||
            block.end_frame_exclusive <= block.start_frame ||
            block.start_frame < previousEnd ||
            block.end_frame_exclusive > 1_000_000
        )
            invalid("parameter block view interval");
        ids.add(block.id);
        const width = block.transition_frames;
        if (width !== null && width > Math.max(block.end_frame_exclusive - block.start_frame, 0))
            invalid("parameter block view transition");
        previousEnd = block.end_frame_exclusive;
    }
}
