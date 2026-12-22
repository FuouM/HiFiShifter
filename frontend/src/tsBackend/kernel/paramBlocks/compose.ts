/**
 * Port of `param_blocks/compose.rs`: base segments plus the user override layer (suppression,
 * priority, overlap resolution, transitions), validated as a view.
 */

import type {
    BaseCover,
    ParamBlockEditSet,
    ParamBlockView,
    ProjectedBlockKind,
    ProjectedMember,
    ProjectedParamBlock,
    TakeSpan,
    TimelineState,
    UserParamBlock,
} from "../../serde/kernelSchema.gen.ts";
import { asU32, compareCodePoints, fmax, roundHalfAway } from "../numeric.ts";
import { clipTake } from "../takes.ts";
import { baseBlocksForRoot, layoutKey, rootAnalysisPending, takePitchSourceNotes } from "./base.ts";
import {
    blockMembers,
    flattenChildren,
    groupCommonValue,
    leafMembers,
    validateView,
} from "./model.ts";
import {
    clipProjection,
    projectSpan,
    projectSpanPart,
    secToFrameU32,
    sourceAtProjectedFrame,
    splitLoopSpanParts,
    type ClipProjection,
} from "./projection.ts";

const ANCHOR_TOLERANCE_SEC = 0.005;
const ANCHOR_OVERLAP_RATIO = 0.5;

interface Candidate {
    id: string;
    user_block_id: string | null;
    start: number;
    end: number;
    kind: ProjectedBlockKind;
    members: ProjectedMember[];
    value: number | null;
    transition_width_sec: number | null;
    transition_frames: number | null;
    rate: number;
    note: number | null;
    cut_start: boolean;
    cut_end: boolean;
    source_key: string | null;
    source_event_id: string | null;
    priority: number;
    seq: number;
    z_order: number;
    base_cover: BaseCover | null;
}

type Range = [number, number];

const cloneCandidate = (c: Candidate): Candidate => structuredClone(c);

const memberSourceKey = (m: { clip_id: string; take_id: string; cycle: number }): string =>
    `${m.clip_id}|${m.take_id}|${m.cycle}`;

/** The clip and take a member names, with their projection. */
function memberProjection(
    tl: TimelineState,
    clipId: string,
    takeId: string,
): ClipProjection | null {
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined) return null;
    const take = clipTake(clip, takeId);
    return take === undefined ? null : clipProjection(clip, take);
}

/** The source note overlapping the member's source span the most. */
function sourceNoteForMember(tl: TimelineState, member: ProjectedMember): number | null {
    const clip = tl.clips.find((c) => c.id === member.clip_id);
    const take = clip === undefined ? undefined : clipTake(clip, member.take_id);
    if (take === undefined) return null;
    let spans: Array<[number, number, number | null]> = [];
    if (take.syllable_analysis !== null)
        spans = take.syllable_analysis.source_spans_sec.map((s) => [
            s.start_sec,
            s.end_sec,
            s.midi_note,
        ]);
    if (spans.length === 0 && take.game_block_baseline !== null)
        spans = take.game_block_baseline.source_spans_sec.map((s) => [
            s.start_sec,
            s.end_sec,
            s.midi_note,
        ]);
    if (spans.length === 0)
        spans = (takePitchSourceNotes(take) ?? []).map((n) => [n.start_sec, n.end_sec, n.note]);
    const lo = Math.min(member.visible_source_start_sec, member.source_start_sec);
    const hi = fmax(member.visible_source_end_sec, member.source_end_sec);
    let best: [number, number] | null = null;
    for (const [start, end, note] of spans) {
        const overlap = Math.min(end, hi) - fmax(start, lo);
        if (overlap <= 0) continue;
        if (note !== null && (best === null || overlap > best[0])) best = [overlap, note];
    }
    return best === null ? null : best[1];
}

function memberFrom(
    span: TakeSpan,
    start: number,
    end: number,
    projection: ClipProjection,
    framePeriodMs: number,
    cutStart: boolean,
    cutEnd: boolean,
): ProjectedMember {
    const a =
        sourceAtProjectedFrame(projection, start, span.cycle, framePeriodMs) ??
        span.source_start_sec;
    const b =
        sourceAtProjectedFrame(projection, end, span.cycle, framePeriodMs) ?? span.source_end_sec;
    return {
        clip_id: span.clip_id,
        take_id: span.take_id,
        cycle: span.cycle,
        source_start_sec: span.source_start_sec,
        source_end_sec: span.source_end_sec,
        syllable_id: span.syllable_id,
        label: span.label,
        start_frame: start,
        end_frame_exclusive: end,
        frame_source_start_sec: a,
        frame_source_end_sec: b,
        visible_source_start_sec: Math.min(a, b),
        visible_source_end_sec: fmax(a, b),
        cut_start: cutStart,
        cut_end: cutEnd,
    };
}

function userCandidate(
    id: string,
    owner: string,
    start: number,
    end: number,
    fields: Pick<
        Candidate,
        | "kind"
        | "members"
        | "value"
        | "transition_width_sec"
        | "rate"
        | "priority"
        | "seq"
        | "base_cover"
    >,
): Candidate {
    return {
        id,
        user_block_id: owner,
        start,
        end,
        transition_frames: null,
        note: null,
        cut_start: false,
        cut_end: false,
        source_key: null,
        source_event_id: null,
        z_order: 0,
        ...fields,
    };
}

function projectTakeMembers(
    tl: TimelineState,
    id: string,
    members: TakeSpan[],
    kind: ProjectedBlockKind,
    value: number | null,
    transitionWidthSec: number | null,
    priority: number,
    createdSeq: number,
    baseCover: BaseCover | null,
    framePeriodMs: number,
): [Candidate[], number] {
    const projected: Array<[number, number, ProjectedMember, number]> = [];
    let orphan = 0;
    for (const member of members) {
        const projection = memberProjection(tl, member.clip_id, member.take_id);
        if (projection === null) {
            orphan += 1;
            continue;
        }
        let matched = false;
        for (const part of splitLoopSpanParts(projection, member)) {
            for (const interval of projectSpanPart(projection, part, framePeriodMs)) {
                if (interval.cycle !== part.span.cycle) continue;
                matched = true;
                projected.push([
                    interval.start_frame,
                    interval.end_frame_exclusive,
                    memberFrom(
                        part.span,
                        interval.start_frame,
                        interval.end_frame_exclusive,
                        projection,
                        framePeriodMs,
                        interval.cut_start,
                        interval.cut_end,
                    ),
                    projection.effective_rate,
                ]);
            }
        }
        if (!matched) orphan += 1;
    }
    if (projected.length === 0) return [[], orphan];
    projected.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
    const runs: Array<[number, number, ProjectedMember[], number]> = [];
    for (const [start, end, member, rate] of projected) {
        const run = runs[runs.length - 1];
        if (run !== undefined && start <= run[1]) {
            run[1] = Math.max(run[1], end);
            run[2].push(member);
        } else {
            runs.push([start, end, [member], rate]);
        }
    }
    const out = runs.map(([start, end, runMembers, rate], index) =>
        userCandidate(runs.length === 1 ? id : `${id}:${index}`, id, start, end, {
            kind,
            members: runMembers,
            value,
            transition_width_sec: transitionWidthSec,
            rate,
            priority,
            seq: createdSeq,
            base_cover: baseCover === null ? null : structuredClone(baseCover),
        }),
    );
    return [out, orphan];
}

function rootRange(start: number, end: number, framePeriodMs: number): Range | null {
    const a = secToFrameU32(start, framePeriodMs);
    const b = secToFrameU32(end, framePeriodMs);
    return b > a ? [a, b] : null;
}

function projectGroupBlock(
    tl: TimelineState,
    block: UserParamBlock,
    children: UserParamBlock[],
    framePeriodMs: number,
): [Candidate[], number] {
    const leaves = flattenChildren(block);
    const manual = block.manual || leaves.some((child) => child.manual);
    const priority = manual ? 4 : 3;
    const value = block.value ?? groupCommonValue(block);
    const transitionWidthSec =
        block.transition_out_sec ?? children[children.length - 1]?.transition_out_sec ?? null;
    if (leaves.some((child) => child.geometry.variant === "Root")) {
        const runs: Range[] = [];
        for (const child of leaves) {
            if (child.geometry.variant !== "Root") continue;
            const range = rootRange(
                child.geometry.span.start_sec,
                child.geometry.span.end_sec,
                framePeriodMs,
            );
            if (range !== null) runs.push(range);
        }
        runs.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
        return [
            runs.map(([start, end], index) =>
                userCandidate(
                    runs.length === 1 ? block.id : `${block.id}:${index}`,
                    block.id,
                    start,
                    end,
                    {
                        kind: "Grouped",
                        members: [],
                        value,
                        transition_width_sec: transitionWidthSec,
                        rate: 1,
                        priority,
                        seq: block.created_seq,
                        base_cover: null,
                    },
                ),
            ),
            0,
        ];
    }
    return projectTakeMembers(
        tl,
        block.id,
        leafMembers(block),
        "Grouped",
        value,
        transitionWidthSec,
        priority,
        block.created_seq,
        null,
        framePeriodMs,
    );
}

function projectUserBlock(
    tl: TimelineState,
    block: UserParamBlock,
    framePeriodMs: number,
): [Candidate[], number] {
    const g = block.geometry;
    const kind: ProjectedBlockKind = block.manual ? "Manual" : "User";
    const priority = block.manual ? 4 : 3;
    if (g.variant === "Root") {
        const range = rootRange(g.span.start_sec, g.span.end_sec, framePeriodMs);
        if (range === null) return [[], 0];
        return [
            [
                userCandidate(block.id, block.id, range[0], range[1], {
                    kind,
                    members: [],
                    value: block.value,
                    transition_width_sec: block.transition_out_sec,
                    rate: 1,
                    priority,
                    seq: block.created_seq,
                    base_cover:
                        block.base_cover === null ? null : structuredClone(block.base_cover),
                }),
            ],
            0,
        ];
    }
    if (g.variant === "Take")
        return projectTakeMembers(
            tl,
            block.id,
            g.members,
            kind,
            block.value,
            block.transition_out_sec,
            priority,
            block.created_seq,
            block.base_cover === null ? null : structuredClone(block.base_cover),
            framePeriodMs,
        );
    return projectGroupBlock(tl, block, g.children, framePeriodMs);
}

function toProjected(c: Candidate, sourceEventId: string | null): ProjectedParamBlock {
    return {
        id: c.id,
        user_block_id: c.user_block_id,
        start_frame: c.start,
        end_frame_exclusive: c.end,
        transition_frames: c.transition_frames,
        kind: c.kind,
        members: c.members,
        value: c.value,
        source_note: c.note,
        source_key: c.source_key,
        source_event_id: sourceEventId,
        cut_start: c.cut_start,
        cut_end: c.cut_end,
        base_cover: c.base_cover,
    };
}

/** `project_single_user_block`: one user block projected alone (its first run). */
export function projectSingleUserBlock(
    tl: TimelineState,
    block: UserParamBlock,
    framePeriodMs: number,
): ProjectedParamBlock | null {
    const [candidates] = projectUserBlock(tl, block, framePeriodMs);
    const found = candidates.find((c) => c.id === block.id) ?? candidates[0];
    return found === undefined ? null : toProjected(found, null);
}

function anchorMatches(base: TakeSpan, member: TakeSpan): boolean {
    if (
        base.syllable_id !== null &&
        member.syllable_id !== null &&
        base.syllable_id === member.syllable_id
    )
        return true;
    if (
        Math.abs(base.source_start_sec - member.source_start_sec) <= ANCHOR_TOLERANCE_SEC &&
        Math.abs(base.source_end_sec - member.source_end_sec) <= ANCHOR_TOLERANCE_SEC
    )
        return true;
    const overlap =
        Math.min(base.source_end_sec, member.source_end_sec) -
        fmax(base.source_start_sec, member.source_start_sec);
    const width = Math.min(
        base.source_end_sec - base.source_start_sec,
        member.source_end_sec - member.source_start_sec,
    );
    return overlap > 0 && width > 1e-9 && overlap / width >= ANCHOR_OVERLAP_RATIO;
}

const baseSpanOf = (c: Candidate): TakeSpan | null => c.base_cover?.spans[0] ?? null;

function collectBaseCovers(block: UserParamBlock): BaseCover[] {
    const covers: BaseCover[] = block.base_cover !== null ? [block.base_cover] : [];
    if (block.geometry.variant === "Group")
        for (const child of block.geometry.children) covers.push(...collectBaseCovers(child));
    return covers;
}

/** Frames of `span` inside the base candidate, for the spans on the same source. */
function coverFrames(
    tl: TimelineState,
    base: Candidate,
    span: TakeSpan,
    framePeriodMs: number,
    out: Range[],
): void {
    const projection = memberProjection(tl, span.clip_id, span.take_id);
    if (projection === null) return;
    for (const interval of projectSpan(projection, span, framePeriodMs)) {
        if (interval.cycle !== span.cycle) continue;
        const start = Math.max(base.start, interval.start_frame);
        const end = Math.min(base.end, interval.end_frame_exclusive);
        if (end > start) out.push([start, end]);
    }
}

const sameSource = (a: TakeSpan, b: TakeSpan): boolean =>
    a.clip_id === b.clip_id && a.take_id === b.take_id && a.cycle === b.cycle;

function coverIntervalsForBase(
    tl: TimelineState,
    base: Candidate,
    edits: ParamBlockEditSet,
    framePeriodMs: number,
): Range[] {
    const baseSpan = baseSpanOf(base);
    if (baseSpan === null) return [];
    const intervals: Range[] = [];
    for (const block of edits.blocks) {
        const covers = collectBaseCovers(block);
        if (covers.length === 0) {
            if (block.deleted)
                for (const span of blockMembers(block))
                    if (sameSource(span, baseSpan))
                        coverFrames(tl, base, span, framePeriodMs, intervals);
            continue;
        }
        for (const cover of covers) {
            for (const span of cover.spans) {
                if (!sameSource(span, baseSpan)) continue;
                if (
                    cover.full &&
                    anchorMatches(baseSpan, span) &&
                    span.source_start_sec <= baseSpan.source_start_sec + 1e-7 &&
                    span.source_end_sec >= baseSpan.source_end_sec - 1e-7
                )
                    return [[base.start, base.end]];
                coverFrames(tl, base, span, framePeriodMs, intervals);
            }
        }
    }
    return intervals;
}

function subtractSpan(start: number, end: number, occupied: Range[]): Range[] {
    let pieces: Range[] = [[start, end]];
    for (const [os, oe] of occupied) {
        const next: Range[] = [];
        for (const [ps, pe] of pieces) {
            if (oe <= ps || os >= pe) {
                next.push([ps, pe]);
                continue;
            }
            if (ps < os) next.push([ps, os]);
            if (pe > oe) next.push([oe, pe]);
        }
        pieces = next;
        if (pieces.length === 0) break;
    }
    return pieces;
}

function basePieceCandidate(
    base: Candidate,
    start: number,
    end: number,
    tl: TimelineState,
    framePeriodMs: number,
): Candidate | null {
    const member = base.members[0];
    const baseSpan = baseSpanOf(base);
    if (member === undefined || baseSpan === null) return null;
    const projection = memberProjection(tl, member.clip_id, member.take_id);
    if (projection === null) return null;
    const a = sourceAtProjectedFrame(projection, start, member.cycle, framePeriodMs);
    const b = sourceAtProjectedFrame(projection, end, member.cycle, framePeriodMs);
    if (a === null || b === null) return null;
    const lo = Math.min(a, b);
    const hi = fmax(a, b);
    const sourceStart = lo;
    let sourceEnd =
        hi > lo + 1e-12
            ? hi
            : lo + (fmax(framePeriodMs, 0.1) / 1000) * fmax(projection.effective_rate, 1e-9);
    if (sourceEnd <= sourceStart) sourceEnd = sourceStart + 1e-12;
    const pieceSpan: TakeSpan = {
        clip_id: member.clip_id,
        take_id: member.take_id,
        cycle: member.cycle,
        source_start_sec: sourceStart,
        source_end_sec: sourceEnd,
        syllable_id: null,
        label: member.label ?? baseSpan.label,
    };
    const piece = cloneCandidate(base);
    piece.id = `${base.id}:${start}:${end}`;
    piece.start = start;
    piece.end = end;
    piece.members = [
        memberFrom(
            pieceSpan,
            start,
            end,
            projection,
            framePeriodMs,
            piece.cut_start && start === base.start,
            piece.cut_end && end === base.end,
        ),
    ];
    piece.base_cover = { spans: [{ ...pieceSpan }], full: false };
    return piece;
}

function trimMember(
    tl: TimelineState,
    member: ProjectedMember,
    start: number,
    end: number,
    framePeriodMs: number,
): ProjectedMember {
    const projection = memberProjection(tl, member.clip_id, member.take_id);
    if (projection === null) return { ...member, start_frame: start, end_frame_exclusive: end };
    const a = sourceAtProjectedFrame(projection, start, member.cycle, framePeriodMs);
    const b = sourceAtProjectedFrame(projection, end, member.cycle, framePeriodMs);
    const next = { ...member };
    next.cut_start = member.start_frame === start && member.cut_start;
    next.cut_end = member.end_frame_exclusive === end && member.cut_end;
    next.start_frame = start;
    next.end_frame_exclusive = end;
    if (a !== null) next.frame_source_start_sec = a;
    if (b !== null) next.frame_source_end_sec = b;
    next.visible_source_start_sec = Math.min(
        next.frame_source_start_sec,
        next.frame_source_end_sec,
    );
    next.visible_source_end_sec = fmax(next.frame_source_start_sec, next.frame_source_end_sec);
    return next;
}

/** `compose_param_block_view` (throws the kernel's error string when the view is invalid). */
export function composeParamBlockView(
    tl: TimelineState,
    root: string,
    edits: ParamBlockEditSet,
    framePeriodMsIn: number,
): ParamBlockView {
    const framePeriodMs = fmax(framePeriodMsIn, 0.1);
    const candidates: Candidate[] = [];
    let orphanCount = 0;

    for (const base of baseBlocksForRoot(tl, root, framePeriodMs)) {
        const interval = base.projected[0];
        const candidate: Candidate = {
            id: base.id,
            user_block_id: null,
            start: interval.start_frame,
            end: interval.end_frame_exclusive,
            kind: "Base",
            members: [
                memberFrom(
                    base.span,
                    interval.start_frame,
                    interval.end_frame_exclusive,
                    base.projection,
                    framePeriodMs,
                    interval.cut_start,
                    interval.cut_end,
                ),
            ],
            value: null,
            note: base.note,
            cut_start: interval.cut_start,
            cut_end: interval.cut_end,
            source_key: `${base.span.clip_id}|${base.span.take_id}|${interval.cycle}`,
            source_event_id: base.event_id,
            transition_width_sec: null,
            transition_frames: null,
            rate: base.rate,
            priority: 1,
            seq: 0,
            z_order: base.z_order,
            base_cover: { spans: [{ ...base.span }], full: true },
        };
        const covers = coverIntervalsForBase(tl, candidate, edits, framePeriodMs);
        for (const [start, end] of subtractSpan(candidate.start, candidate.end, covers)) {
            if (end <= start) continue;
            if (start === candidate.start && end === candidate.end) {
                candidates.push(cloneCandidate(candidate));
            } else {
                const piece = basePieceCandidate(candidate, start, end, tl, framePeriodMs);
                if (piece !== null) candidates.push(piece);
            }
        }
    }

    for (const block of edits.blocks) {
        if (block.deleted) continue;
        const [projected, orphan] = projectUserBlock(tl, block, framePeriodMs);
        orphanCount += orphan;
        candidates.push(...projected);
    }

    candidates.sort(
        (a, b) =>
            b.priority - a.priority ||
            b.seq - a.seq ||
            b.z_order - a.z_order ||
            compareCodePoints(a.id, b.id),
    );

    const occupied: Range[] = [];
    const accepted: Candidate[] = [];
    for (const candidate of candidates) {
        const pieces = subtractSpan(candidate.start, candidate.end, occupied);
        occupied.push([candidate.start, candidate.end]);
        pieces.forEach(([start, end], index) => {
            if (end <= start) return;
            const trimmed = pieces.length > 1 || start !== candidate.start || end !== candidate.end;
            if (candidate.kind === "Base" && trimmed) {
                const piece = basePieceCandidate(candidate, start, end, tl, framePeriodMs);
                if (piece !== null) {
                    piece.id = `${piece.id}:${index}`;
                    accepted.push(piece);
                }
                return;
            }
            const piece = cloneCandidate(candidate);
            piece.start = start;
            piece.end = end;
            if (trimmed) {
                piece.id = `${candidate.id}:${start}:${end}`;
                if (pieces.length > 1) piece.id = `${piece.id}:${index}`;
            }
            piece.members = piece.members
                .filter((m) => m.end_frame_exclusive > start && m.start_frame < end)
                .map((m) =>
                    trimMember(
                        tl,
                        m,
                        Math.max(m.start_frame, start),
                        Math.min(m.end_frame_exclusive, end),
                        framePeriodMs,
                    ),
                );
            accepted.push(piece);
        });
    }

    accepted.sort((a, b) => a.start - b.start || a.end - b.end || compareCodePoints(a.id, b.id));
    for (const candidate of accepted) {
        if (candidate.source_key === null && candidate.members.length > 0)
            candidate.source_key = memberSourceKey(candidate.members[0]);
        if (candidate.members.length === 1 && candidate.kind !== "Grouped")
            candidate.note = sourceNoteForMember(tl, candidate.members[0]);
        candidate.cut_start = candidate.members[0]?.cut_start ?? false;
        candidate.cut_end = candidate.members[candidate.members.length - 1]?.cut_end ?? false;
    }

    for (let index = 0; index + 1 < accepted.length; index++) {
        const prev = accepted[index];
        const next = accepted[index + 1];
        if (
            prev.end !== next.start ||
            prev.source_key === null ||
            prev.source_key !== next.source_key
        )
            continue;
        const widthSec = prev.transition_width_sec;
        if (widthSec === null || widthSec <= 1e-9) continue;
        const width = asU32(
            roundHalfAway((widthSec * 1000) / framePeriodMs / fmax(prev.rate, 1e-9)),
        );
        const maxWidth = Math.min(
            Math.max(prev.end - prev.start, 0),
            Math.floor(Math.max(next.end - next.start, 0) / 2),
        );
        if (width > 0 && maxWidth > 0) prev.transition_frames = Math.min(width, maxWidth);
    }

    const view: ParamBlockView = {
        schema_version: 1,
        root_track_id: root,
        edit_revision: edits.revision,
        layout_key: layoutKey(tl, root, framePeriodMs),
        frame_period_ms: framePeriodMs,
        blocks: accepted.map((c) => toProjected(c, c.source_event_id)),
        orphan_count: orphanCount,
        analysis_pending: rootAnalysisPending(tl, root),
    };
    validateView(view);
    return view;
}
