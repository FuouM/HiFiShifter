/**
 * Port of `state/clips/move_ops.rs` (moves, ripple shift, close gaps, removal), the clip
 * groups of `state/clips/group.rs`, and the ripple glue of the app's `move_clips` /
 * `remove_clips` commands (src-tauri `commands/timeline.rs`), which decide how far later
 * clips follow an edit.
 */

import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { normalizeSourceWindow, syncTakeFromFlat } from "./clip.ts";
import { newUuid } from "./ids.ts";
import {
    applyLinkedParamsToRootRange,
    clearLinkedParamsInRootRange,
    extractLinkedParamsFromRootRange,
    type LinkedParamCurvesPayload,
} from "./linkedParams.ts";
import { fmax, fmin, partialCmp } from "./numeric.ts";
import { ensureProjectEndSec, removeClips } from "./takes.ts";
import { resolveRootTrackId } from "./timeline.ts";

/** `MoveClipPayload` (camelCase on the wire; see `moveClipPayloadFromWire`). */
export interface MoveClipPayload {
    clip_id: string;
    start_sec: number;
    track_id?: string | null;
    auto_fade_in_sec?: number | null;
    auto_fade_out_sec?: number | null;
}

/** `MoveClipPayload` from the wire: `{ clipId, startSec, trackId?, autoFadeInSec?, autoFadeOutSec? }`. */
export function moveClipPayloadFromWire(raw: unknown): MoveClipPayload {
    const o = (raw ?? {}) as Record<string, unknown>;
    if (typeof o.clipId !== "string" || typeof o.startSec !== "number")
        throw new Error("invalid args: a move needs `clipId` and `startSec`");
    const optNum = (v: unknown) => (typeof v === "number" ? v : null);
    return {
        clip_id: o.clipId,
        start_sec: o.startSec,
        track_id: typeof o.trackId === "string" ? o.trackId : null,
        auto_fade_in_sec: optNum(o.autoFadeInSec),
        auto_fade_out_sec: optNum(o.autoFadeOutSec),
    };
}

/** `RippleMode` after `ripple_settings`: the switch and the direction folded into one. */
export type RippleMode = "off" | "track" | "all";

export interface RippleSettings {
    mode: RippleMode;
    /** `lock_param_lines`: whether the shifted clips take their param curves along. */
    linkParams: boolean;
}

/** `RippleMode::from_persisted` behind the `ripple_enabled` switch. */
export function rippleModeFrom(enabled: boolean, persisted: string): RippleMode {
    if (!enabled) return "off";
    return persisted === "track" || persisted === "all" ? persisted : "off";
}

const F64_EPSILON = Number.EPSILON;

interface LinkedMovePlan {
    oldRoot: string;
    oldStartSec: number;
    clipLengthSec: number;
    sourceExtraKeys: string[];
    newRoot: string;
    newStartSec: number;
    linked: LinkedParamCurvesPayload;
}

/**
 * `move_clips`: every distinct existing clip goes to its new start (and track, when that
 * track exists). With `moveLinkedParams` the edits under each moved clip follow it: all old
 * ranges are extracted first, then cleared, then written at the new places.
 */
export function moveClips(
    tl: TimelineState,
    moves: readonly MoveClipPayload[],
    moveLinkedParams: boolean,
): void {
    const seen = new Set<string>();
    const plans: {
        clipId: string;
        trackId: string;
        startSec: number;
        endSec: number;
        linked: LinkedMovePlan | null;
    }[] = [];
    for (const move of moves) {
        if (seen.has(move.clip_id)) continue;
        seen.add(move.clip_id);
        const clip = tl.clips.find((c) => c.id === move.clip_id);
        if (clip === undefined) continue;
        const oldTrackId = clip.track_id;
        const oldStartSec = clip.start_sec;
        const clipLengthSec = fmax(clip.length_sec, 0);
        const newStartSec = fmax(move.start_sec, 0);
        const requested = move.track_id ?? null;
        const newTrackId =
            requested !== null && tl.tracks.some((t) => t.id === requested)
                ? requested
                : oldTrackId;

        let linked: LinkedMovePlan | null = null;
        if (moveLinkedParams && clipLengthSec > 0) {
            const oldRoot = resolveRootTrackId(tl, oldTrackId);
            const newRoot = resolveRootTrackId(tl, newTrackId);
            if (
                oldRoot !== null &&
                newRoot !== null &&
                (oldRoot !== newRoot || Math.abs(newStartSec - oldStartSec) > F64_EPSILON)
            ) {
                const sourceExtraKeys = Object.keys(
                    tl.params_by_root_track[oldRoot]?.extra_curves ?? {},
                );
                linked = {
                    oldRoot,
                    oldStartSec,
                    clipLengthSec,
                    sourceExtraKeys,
                    newRoot,
                    newStartSec,
                    linked: extractLinkedParamsFromRootRange(
                        tl,
                        oldRoot,
                        oldStartSec,
                        clipLengthSec,
                    ),
                };
            }
        }
        plans.push({
            clipId: move.clip_id,
            trackId: newTrackId,
            startSec: newStartSec,
            endSec: newStartSec + clipLengthSec,
            linked,
        });
    }

    for (const plan of plans) {
        const clip = tl.clips.find((c) => c.id === plan.clipId);
        if (clip !== undefined) {
            clip.start_sec = plan.startSec;
            clip.track_id = plan.trackId;
        }
        ensureProjectEndSec(tl, plan.endSec);
    }
    const linkedMoves = plans.flatMap((p) => (p.linked === null ? [] : [p.linked]));
    for (const m of linkedMoves)
        clearLinkedParamsInRootRange(
            tl,
            m.oldRoot,
            m.oldStartSec,
            m.clipLengthSec,
            m.linked.pitch_edit.length > 0,
            m.sourceExtraKeys,
        );
    for (const m of linkedMoves)
        applyLinkedParamsToRootRange(tl, m.newRoot, m.newStartSec, m.linked);
}

/**
 * `ripple_shift_clips`: clips at or after `origin` that are not in `editedIds` (on
 * `affectedTracks`, or every track when null) shift by `deltaSec`. Returns the shifted ids.
 */
export function rippleShiftClips(
    tl: TimelineState,
    editedIds: readonly string[],
    affectedTracks: ReadonlySet<string> | null,
    origin: number,
    deltaSec: number,
    moveLinkedParams: boolean,
): string[] {
    if (!Number.isFinite(deltaSec) || Math.abs(deltaSec) < 1e-9) return [];
    const edited = new Set(editedIds);
    const originOk = Number.isFinite(origin);
    const moves: MoveClipPayload[] = [];
    const shifted: string[] = [];
    for (const clip of tl.clips) {
        if (edited.has(clip.id)) continue;
        if (affectedTracks !== null && !affectedTracks.has(clip.track_id)) continue;
        if (!originOk || clip.start_sec + 1e-9 < origin) continue;
        moves.push({ clip_id: clip.id, start_sec: fmax(clip.start_sec + deltaSec, 0) });
        shifted.push(clip.id);
    }
    if (moves.length === 0) return [];
    moveClips(tl, moves, moveLinkedParams);
    return shifted;
}

/**
 * `close_track_gaps_moves`: the left shifts that close the gaps between the clips of a track
 * after `fromSec` (pure). Overlapping or touching clips inherit their predecessor's shift.
 */
export function closeTrackGapsMoves(
    tl: TimelineState,
    trackId: string,
    fromSec: number,
): MoveClipPayload[] {
    const ordered = tl.clips
        .filter((c) => c.track_id === trackId)
        .map((c) => ({ id: c.id, start: c.start_sec, length: c.length_sec }))
        .sort((a, b) => partialCmp(a.start, b.start));
    const fromOk = Number.isFinite(fromSec);
    const moves: MoveClipPayload[] = [];
    let cursor = 0;
    let prevEnd = Number.NEGATIVE_INFINITY;
    let prevDelta = 0;
    for (const { id, start, length } of ordered) {
        const end = start + length;
        if (!fromOk || start <= fromSec) {
            cursor = fmax(cursor, end);
            prevEnd = end;
            prevDelta = 0;
            continue;
        }
        const origGap = start - prevEnd;
        const delta = !Number.isFinite(prevEnd) || origGap > 1e-9 ? cursor - start : prevDelta;
        if (Math.abs(delta) > 1e-9) {
            const target = fmax(start + delta, 0);
            moves.push({ clip_id: id, start_sec: target });
            prevDelta = target - start;
        } else {
            prevDelta = 0;
        }
        cursor = fmax(cursor, start + delta + length);
        prevEnd = end;
    }
    return moves;
}

/**
 * The auto-crossfade part of `patch_clips_state` for a move: only the two auto-fade fields
 * change, so the take-sync loop is a no-op and only the common exit (window repair, take
 * sync, project end) runs.
 */
function patchAutoFades(tl: TimelineState, moves: readonly MoveClipPayload[]): void {
    for (const m of moves) {
        const fadeIn = m.auto_fade_in_sec ?? null;
        const fadeOut = m.auto_fade_out_sec ?? null;
        if (fadeIn === null && fadeOut === null) continue;
        const clip = tl.clips.find((c) => c.id === m.clip_id);
        if (clip === undefined) continue;
        if (fadeIn !== null) clip.auto_fade_in_sec = fmax(fadeIn, 0);
        if (fadeOut !== null) clip.auto_fade_out_sec = fmax(fadeOut, 0);
        normalizeSourceWindow(clip);
        syncTakeFromFlat(clip);
        ensureProjectEndSec(tl, clip.start_sec + clip.length_sec);
    }
}

function rootsOf(tl: TimelineState, clipIds: Iterable<string>, into: Set<string>): void {
    for (const id of clipIds) {
        const clip = tl.clips.find((c) => c.id === id);
        if (clip === undefined) continue;
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root !== null) into.add(root);
    }
}

/**
 * The app's `move_clips` after its checkpoint: the move, the auto-fade patch, and the ripple
 * of later clips by the change of the edited range's right edge. Returns the roots whose
 * pitch analysis the move touched.
 */
export function moveClipsWithRipple(
    tl: TimelineState,
    moves: readonly MoveClipPayload[],
    moveLinkedParams: boolean,
    ripple: RippleSettings,
): Set<string> {
    const affected = new Set<string>();
    const before = new Map<string, { track: string; start: number; length: number }>();
    for (const m of moves) {
        const clip = tl.clips.find((c) => c.id === m.clip_id);
        if (clip !== undefined)
            before.set(clip.id, {
                track: clip.track_id,
                start: clip.start_sec,
                length: clip.length_sec,
            });
    }
    for (const { track } of before.values()) {
        const root = resolveRootTrackId(tl, track);
        if (root !== null) affected.add(root);
    }
    moveClips(tl, moves, moveLinkedParams);
    patchAutoFades(tl, moves);

    if (ripple.mode !== "off" && before.size > 0) {
        let origin = Number.POSITIVE_INFINITY;
        let oldRightEdge = Number.NEGATIVE_INFINITY;
        for (const b of before.values()) {
            origin = fmin(origin, b.start);
            oldRightEdge = fmax(oldRightEdge, b.start + b.length);
        }
        let newRightEdge = Number.NEGATIVE_INFINITY;
        for (const m of moves) {
            const clip = tl.clips.find((c) => c.id === m.clip_id);
            if (clip !== undefined)
                newRightEdge = fmax(newRightEdge, clip.start_sec + clip.length_sec);
        }
        const tracks =
            ripple.mode === "track" ? new Set([...before.values()].map((b) => b.track)) : null;
        const shifted = rippleShiftClips(
            tl,
            [...before.keys()],
            tracks,
            origin,
            newRightEdge - oldRightEdge,
            ripple.linkParams,
        );
        rootsOf(tl, shifted, affected);
    }
    rootsOf(
        tl,
        moves.map((m) => m.clip_id),
        affected,
    );
    return affected;
}

/**
 * The app's `remove_clips` after its checkpoint: the removal, then later clips close up by
 * the removed range. Returns the roots whose pitch analysis the removal touched.
 */
export function removeClipsWithRipple(
    tl: TimelineState,
    clipIds: readonly string[],
    ripple: RippleSettings,
): Set<string> {
    const affected = new Set<string>();
    let origin = Number.POSITIVE_INFINITY;
    let oldRightEdge = Number.NEGATIVE_INFINITY;
    const removedTracks = new Set<string>();
    let foundAny = false;
    for (const id of clipIds) {
        const clip = tl.clips.find((c) => c.id === id);
        if (clip === undefined) continue;
        foundAny = true;
        origin = fmin(origin, clip.start_sec);
        oldRightEdge = fmax(oldRightEdge, clip.start_sec + clip.length_sec);
        removedTracks.add(clip.track_id);
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root !== null) affected.add(root);
    }
    removeClips(tl, clipIds);
    if (ripple.mode !== "off" && foundAny) {
        const shifted = rippleShiftClips(
            tl,
            clipIds,
            ripple.mode === "track" ? removedTracks : null,
            origin,
            origin - oldRightEdge,
            ripple.linkParams,
        );
        rootsOf(tl, shifted, affected);
    }
    return affected;
}

// ── groups ──────────────────────────────────────────────────────────────────────────────

/** `group_clips`: two or more ids share one new group. */
export function groupClips(tl: TimelineState, clipIds: readonly string[]): void {
    if (clipIds.length < 2) return;
    const ids = new Set(clipIds);
    const groupId = newUuid();
    for (const c of tl.clips) if (ids.has(c.id)) c.group_id = groupId;
}

/** The app's `group_clips` guard: at least two live clips not all in one group. */
export function clipsGroupable(tl: TimelineState, clipIds: readonly string[]): boolean {
    const live = clipIds.flatMap((id) => tl.clips.filter((c) => c.id === id).slice(0, 1));
    return live.length >= 2 && new Set(live.map((c) => c.group_id)).size > 1;
}

/** `ungroup_clips`: the clips leave their groups; a group left with one member dissolves. */
export function ungroupClips(tl: TimelineState, clipIds: readonly string[]): void {
    const ids = new Set(clipIds);
    const affected = new Set<string>();
    for (const c of tl.clips) if (ids.has(c.id) && c.group_id !== null) affected.add(c.group_id);
    if (affected.size === 0) return;
    for (const c of tl.clips) if (ids.has(c.id)) c.group_id = null;
    for (const gid of affected) {
        const count = tl.clips.filter((c) => c.group_id === gid).length;
        if (count <= 1) {
            for (const c of tl.clips) if (c.group_id === gid) c.group_id = null;
            tl.disabled_group_ids.delete(gid);
        }
    }
}

/** `toggle_group_disabled`: returns the new state (true = disabled). */
export function toggleGroupDisabled(tl: TimelineState, groupId: string): boolean {
    if (tl.disabled_group_ids.has(groupId)) {
        tl.disabled_group_ids.delete(groupId);
        return false;
    }
    tl.disabled_group_ids.add(groupId);
    return true;
}
