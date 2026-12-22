/**
 * Ports of the edit primitives the app commands reach: `editing/place.rs`
 * (`place_user_block`), `editing/game_restore.rs` and `editing/shared.rs`.
 */

import type {
    ParamBlockEditSet,
    RootSpan,
    TakeSpan,
    TimelineState,
    UserParamBlock,
} from "../../serde/kernelSchema.gen.ts";
import { blake3Hex } from "../blake3.ts";
import { displayF64, fmax, formatFixed } from "../numeric.ts";
import { clipTake } from "../takes.ts";
import { resolveRootTrackId } from "../timeline.ts";
import { nextSeq, validateEditSet } from "./model.ts";
import {
    clipProjection,
    normalizeLoopSpan,
    projectionTake,
    projectSpan,
    sourceAtProjectedFrame,
} from "./projection.ts";

const EPS = 1e-9;
const MAX_LOOP_CYCLES = 20_000;

/** `shared::new_id`. */
export function newId(prefix: string, identity: string): string {
    return `${prefix}:${blake3Hex(new TextEncoder().encode(identity))}`;
}

/** `shared::subtract_interval`. */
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

const withGeometry = (
    block: UserParamBlock,
    geometry: UserParamBlock["geometry"],
): UserParamBlock => ({
    ...structuredClone(block),
    geometry,
});

const rootGeometry = (span: RootSpan): UserParamBlock["geometry"] => ({ variant: "Root", span });

/** Members of `members` minus the `cuts` on the same source. */
function subtractMembers(members: TakeSpan[], cuts: TakeSpan[]): TakeSpan[] {
    const kept: TakeSpan[] = [];
    for (const member of members) {
        let pieces: Array<[number, number]> = [[member.source_start_sec, member.source_end_sec]];
        for (const cut of cuts) {
            if (
                cut.clip_id !== member.clip_id ||
                cut.take_id !== member.take_id ||
                cut.cycle !== member.cycle
            )
                continue;
            pieces = pieces.flatMap(([s, e]) =>
                subtractInterval(s, e, cut.source_start_sec, cut.source_end_sec),
            );
        }
        for (const [s, e] of pieces)
            if (e > s + EPS) kept.push({ ...member, source_start_sec: s, source_end_sec: e });
    }
    return kept;
}

function trimBlockAgainst(existing: UserParamBlock, target: UserParamBlock): UserParamBlock[] {
    if (target.geometry.variant === "Group") {
        let out = [existing];
        for (const child of target.geometry.children) {
            out = out.flatMap((block) => trimBlockAgainst(block, child));
            if (out.length === 0) break;
        }
        return out;
    }
    if (existing.geometry.variant === "Group") {
        const out = existing.geometry.children.flatMap((child) => trimBlockAgainst(child, target));
        if (out.length <= 1) return out;
        return [withGeometry(existing, { variant: "Group", children: out })];
    }
    const e = existing.geometry;
    const t = target.geometry;
    if (e.variant === "Take" && t.variant === "Take") {
        const kept = subtractMembers(e.members, t.members);
        return kept.length === 0
            ? []
            : [withGeometry(existing, { variant: "Take", members: kept })];
    }
    if (e.variant === "Root" && t.variant === "Root") {
        const out: UserParamBlock[] = [];
        subtractInterval(
            e.span.start_sec,
            e.span.end_sec,
            t.span.start_sec,
            t.span.end_sec,
        ).forEach(([start, end], index) => {
            if (end <= start + EPS) return;
            const next = withGeometry(existing, rootGeometry({ start_sec: start, end_sec: end }));
            if (index > 0)
                next.id = newId(
                    "ublock",
                    `root-piece:${existing.id}:${formatFixed(start, 9)}:${formatFixed(end, 9)}`,
                );
            out.push(next);
        });
        return out;
    }
    return [structuredClone(existing)];
}

/** `place_user_block`: the target trims the user blocks it covers, then joins the set. */
export function placeUserBlock(
    edits: ParamBlockEditSet,
    target: UserParamBlock,
): ParamBlockEditSet {
    const blocks: UserParamBlock[] = [];
    for (const block of edits.blocks) {
        if (block.id === target.id) continue;
        if (block.deleted || target.deleted) blocks.push(structuredClone(block));
        else blocks.push(...trimBlockAgainst(block, target));
    }
    blocks.push(target);
    const next: ParamBlockEditSet = { ...edits, blocks, revision: edits.revision + 1 };
    validateEditSet(next);
    return next;
}

function keepTakeMembersOutsideRange(
    tl: TimelineState,
    members: TakeSpan[],
    startFrame: number,
    endFrame: number,
    framePeriodMs: number,
): TakeSpan[] {
    const out: TakeSpan[] = [];
    for (const member of members) {
        const clip = tl.clips.find((c) => c.id === member.clip_id);
        const take = clip === undefined ? undefined : clipTake(clip, member.take_id);
        if (clip === undefined || take === undefined) continue;
        const projection = clipProjection(clip, take);
        for (const interval of projectSpan(projection, member, framePeriodMs)) {
            if (interval.cycle !== member.cycle) continue;
            const pieces: Array<[number, number]> = [];
            if (interval.start_frame < startFrame)
                pieces.push([
                    interval.start_frame,
                    Math.min(interval.end_frame_exclusive, startFrame),
                ]);
            if (interval.end_frame_exclusive > endFrame)
                pieces.push([
                    Math.max(interval.start_frame, endFrame),
                    interval.end_frame_exclusive,
                ]);
            for (const [a, b] of pieces) {
                if (b <= a) continue;
                const sa = sourceAtProjectedFrame(projection, a, member.cycle, framePeriodMs);
                const sb = sourceAtProjectedFrame(projection, b, member.cycle, framePeriodMs);
                if (sa === null || sb === null) continue;
                const span: TakeSpan = {
                    ...member,
                    source_start_sec: Math.min(sa, sb),
                    source_end_sec: fmax(sa, sb),
                };
                out.push(...normalizeLoopSpan(projection, span));
            }
        }
    }
    return out;
}

/** The root span minus the restored range, as pieces with their ids. */
function rootPieces(
    block: UserParamBlock,
    span: RootSpan,
    startSec: number,
    endSec: number,
    tag: string,
): UserParamBlock[] {
    const out: UserParamBlock[] = [];
    subtractInterval(span.start_sec, span.end_sec, startSec, endSec).forEach(([a, b], index) => {
        if (b <= a + EPS) return;
        const part = withGeometry(block, rootGeometry({ start_sec: a, end_sec: b }));
        if (index > 0)
            part.id = newId(
                "ublock",
                `${tag}:${block.id}:${formatFixed(a, 9)}:${formatFixed(b, 9)}`,
            );
        out.push(part);
    });
    return out;
}

/** `restore_game_blocks`: put the GAME baseline back over one frame range. */
export function restoreGameBlocks(
    tl: TimelineState,
    root: string,
    edits: ParamBlockEditSet,
    startFrame: number,
    endFrame: number,
    framePeriodMs: number,
): ParamBlockEditSet {
    const period = fmax(framePeriodMs, 0.1);
    const startSec = (startFrame * period) / 1000;
    const endSec = (endFrame * period) / 1000;
    const kept: UserParamBlock[] = [];
    for (const block of edits.blocks) {
        const g = block.geometry;
        if (g.variant === "Root") {
            kept.push(...rootPieces(block, g.span, startSec, endSec, "restore-piece"));
        } else if (g.variant === "Take") {
            const members = keepTakeMembersOutsideRange(
                tl,
                g.members,
                startFrame,
                endFrame,
                framePeriodMs,
            );
            if (members.length > 0) kept.push(withGeometry(block, { variant: "Take", members }));
        } else {
            const children: UserParamBlock[] = [];
            for (const child of g.children) {
                const cg = child.geometry;
                if (cg.variant === "Take") {
                    const members = keepTakeMembersOutsideRange(
                        tl,
                        cg.members,
                        startFrame,
                        endFrame,
                        framePeriodMs,
                    );
                    if (members.length > 0)
                        children.push(withGeometry(child, { variant: "Take", members }));
                } else if (cg.variant === "Root") {
                    children.push(...rootPieces(child, cg.span, startSec, endSec, "restore-group"));
                }
            }
            if (children.length === 0) continue;
            if (children.length === 1) {
                const only = children[0];
                if (block.value !== null) only.value = block.value;
                kept.push(only);
            } else {
                kept.push(withGeometry(block, { variant: "Group", children }));
            }
        }
    }
    let next: ParamBlockEditSet = { ...structuredClone(edits), blocks: kept };
    for (const clip of tl.clips) {
        if (resolveRootTrackId(tl, clip.track_id) !== root) continue;
        const take = projectionTake(clip);
        const baseline = take.game_block_baseline;
        if (baseline === null) continue;
        const projection = clipProjection(clip, take);
        let maxCycles = 1;
        if (projection.loop_enabled && projection.loop_cycle_sec !== null) {
            const perCycle = fmax(
                projection.loop_cycle_sec / fmax(projection.effective_rate, 1e-9),
                1e-9,
            );
            const cycles = Math.ceil(fmax(clip.length_sec, 0) / perCycle);
            maxCycles = Math.min(Math.min(Math.max(cycles, 0), 0xffffffff) + 2, MAX_LOOP_CYCLES);
        }
        baseline.source_spans_sec.forEach((span, index) => {
            const startText = displayF64(span.start_sec);
            for (let cycle = 0; cycle < maxCycles; cycle++) {
                const candidate: TakeSpan = {
                    clip_id: clip.id,
                    take_id: take.id,
                    cycle,
                    source_start_sec: span.start_sec,
                    source_end_sec: span.end_sec,
                    syllable_id: `game:${index}:${startText}`,
                    label: "GameBaseline",
                };
                for (const interval of projectSpan(projection, candidate, framePeriodMs)) {
                    if (interval.cycle !== cycle) continue;
                    const a = Math.max(interval.start_frame, startFrame);
                    const b = Math.min(interval.end_frame_exclusive, endFrame);
                    if (b <= a) continue;
                    const sa = sourceAtProjectedFrame(projection, a, cycle, framePeriodMs);
                    const sb = sourceAtProjectedFrame(projection, b, cycle, framePeriodMs);
                    if (sa === null || sb === null) continue;
                    const member: TakeSpan = {
                        clip_id: clip.id,
                        take_id: take.id,
                        cycle,
                        source_start_sec: Math.min(sa, sb),
                        source_end_sec: fmax(sa, sb),
                        syllable_id: `game:${index}:${startText}:${cycle}`,
                        label: "GameBaseline",
                    };
                    next = placeUserBlock(next, {
                        id: newId(
                            "ublock",
                            `restore:${clip.id}:${index}:${startText}:${cycle}:${a}:${b}`,
                        ),
                        geometry: { variant: "Take", members: [{ ...member }] },
                        deleted: false,
                        manual: false,
                        value: null,
                        transition_out_sec: null,
                        created_seq: nextSeq(next),
                        base_cover: { spans: [member], full: false },
                    });
                }
            }
        });
    }
    next.revision = edits.revision + 1;
    validateEditSet(next);
    return next;
}

/** `restore_game_block_ranges`: each range restored independently. */
export function restoreGameBlockRanges(
    tl: TimelineState,
    root: string,
    edits: ParamBlockEditSet,
    ranges: ReadonlyArray<[number, number]>,
    framePeriodMs: number,
): ParamBlockEditSet {
    let next = structuredClone(edits);
    for (const [start, end] of ranges) {
        if (end <= start) continue;
        next = restoreGameBlocks(tl, root, next, start, end, framePeriodMs);
    }
    return next;
}
