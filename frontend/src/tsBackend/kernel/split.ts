/**
 * Port of `state/clips/split.rs`: `split_clip`, the split transition (fades or extend-overlap,
 * from the UI settings), and multi-clip `split_clips_at` with its group bookkeeping; plus
 * `split_clip_take_window` (`clip_geometry.rs`) and `Clip::remap_take_ids`.
 */

import type { Clip, ClipTake, TimelineState } from "../serde/kernelSchema.gen.ts";
import {
    activeTakeIndex,
    clipTakeMediaDurationSec,
    normalizeTakes,
    syncTakeFromFlat,
} from "./clip.ts";
import { newId } from "./ids.ts";
import { clamp, fmax, fmin } from "./numeric.ts";
import { ensureProjectEndSec, remEuclid } from "./takes.ts";

/** `SplitTransitionOptions`, as `split_transition_options` builds it from the UI settings. */
export interface SplitTransitionOptions {
    enabled: boolean;
    mode: "fadeOnly" | "extendOverlap";
    durationUnit: "seconds" | "percent";
    durationSec: number;
    durationPercent: number;
    /** A REAPER fade preset id, or null for "keep". */
    curve: string | null;
    overlapFades: boolean;
}

/** The split-transition UI settings (`UiSettings::split_transition_*`, `auto_crossfade`). */
export interface SplitTransitionSettings {
    enabled: boolean;
    mode: string;
    durationUnit: string;
    durationSec: number;
    durationPercent: number;
    curve: string;
    overlapCrossfade: string;
    autoCrossfade: boolean;
}

export const DEFAULT_SPLIT_TRANSITION_SETTINGS: SplitTransitionSettings = {
    enabled: true,
    mode: "overlap",
    durationUnit: "seconds",
    durationSec: 0.01,
    durationPercent: 1,
    curve: "keep",
    overlapCrossfade: "auto",
    autoCrossfade: true,
};

/** `split_transition_options` (src-tauri `commands/timeline.rs`). */
export function splitTransitionOptions(s: SplitTransitionSettings): SplitTransitionOptions {
    return {
        enabled: s.enabled,
        mode: s.mode === "overlap" ? "extendOverlap" : "fadeOnly",
        durationUnit: s.durationUnit === "percent" ? "percent" : "seconds",
        durationSec: s.durationSec,
        durationPercent: s.durationPercent,
        curve: s.curve === "keep" ? null : s.curve,
        overlapFades: s.autoCrossfade || s.overlapCrossfade === "always",
    };
}

/** `split_transition_curve_spec`: preset id -> (shape, fade-in dir, fade-out dir). */
function splitTransitionCurveSpec(curve: string): [number, number, number] | null {
    switch (curve) {
        case "linear":
            return [0, 0, 0];
        case "convexSlight":
            return [1, 0, 0];
        case "lateSlight":
            return [2, 1, -1];
        case "convexSharp":
            return [3, -1, 1];
        case "lateSharp":
            return [4, 1, -1];
        case "sSlight":
            return [5, 0, 0];
        case "sSharp":
            return [6, 0, 0];
        default:
            return null;
    }
}

const rateOr1 = (r: number) => (Number.isFinite(r) && r > 1e-6 ? r : 1);

/** `split_clip_take_window`: one side of a take's source window after a split. */
function splitClipTakeWindow(
    take: ClipTake,
    clipRate: number,
    leftLen: number,
    rightLen: number,
    isRightSide: boolean,
): void {
    const origStart = take.source_start_sec;
    const origEnd = take.source_end_sec;
    const rate = fmax(fmax(clipRate, 1e-6) * rateOr1(take.playback_rate), 1e-6);
    if (take.loop_enabled) {
        if (isRightSide) {
            const mediaTotal = clipTakeMediaDurationSec(take) ?? fmax(origEnd, origStart);
            if (Number.isFinite(mediaTotal) && mediaTotal > 1e-9) {
                let consumed = (leftLen * rate) % mediaTotal;
                if (consumed < 0) consumed += mediaTotal;
                if (take.reversed) {
                    const wrapped = remEuclid(origEnd - consumed, mediaTotal);
                    take.source_end_sec = wrapped <= 0 ? mediaTotal : wrapped;
                } else {
                    take.source_start_sec = remEuclid(origStart + consumed, mediaTotal);
                }
            }
        }
    } else if (take.reversed) {
        if (isRightSide) {
            const newEnd = origEnd - leftLen * rate;
            take.source_start_sec = newEnd - rightLen * rate;
            take.source_end_sec = newEnd;
        } else {
            take.source_start_sec = origEnd - leftLen * rate;
            take.source_end_sec = origEnd;
        }
    } else if (isRightSide) {
        take.source_start_sec = origStart + leftLen * rate;
        take.source_end_sec = take.source_start_sec + rightLen * rate;
    } else {
        take.source_start_sec = origStart;
        take.source_end_sec = origStart + leftLen * rate;
    }
}

/** `Clip::remap_take_ids`: fresh take ids, the active one followed. */
export function remapTakeIds(clip: Clip): void {
    const oldActive = clip.active_take_id;
    let newActive: string | null = null;
    for (const take of clip.takes) {
        const id = newId("take");
        if (oldActive === take.id) newActive = id;
        take.id = id;
    }
    if (newActive !== null) clip.active_take_id = newActive;
    else if (clip.takes.length > 0) clip.active_take_id = clip.takes[0].id;
}

/** `Clip::midi_content_kind().is_some()`. */
function hasMidiContent(clip: Clip): boolean {
    const take = clip.takes[activeTakeIndex(clip)];
    if (take !== undefined && (take.midi_take !== null || take.midi_note_data !== null))
        return true;
    return clip.midi_note_data !== null;
}

/** `can_split_at`: the cut lies inside the clip (1e-6 s from either edge). */
export function canSplitAt(tl: TimelineState, clipId: string, splitSec: number): boolean {
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined || !Number.isFinite(splitSec)) return false;
    const start = clip.start_sec;
    const end = start + clip.length_sec;
    const split = clamp(splitSec, start, end);
    return split > start + 1e-6 && split < end - 1e-6;
}

/** `assign_snap_offset_to_split`: the part holding the marker keeps the snap offset. */
function assignSnapOffsetToSplit(
    tl: TimelineState,
    leftId: string,
    rightId: string,
    markerPosSec: number,
): void {
    const l = tl.clips.find((c) => c.id === leftId);
    const r = tl.clips.find((c) => c.id === rightId);
    if (l === undefined || r === undefined) return;
    const m = fmax(markerPosSec, 0);
    if (m >= r.start_sec - 1e-9) {
        r.snap_offset_sec = fmin(m - r.start_sec, fmax(r.length_sec, 0));
        l.snap_offset_sec = 0;
    } else {
        l.snap_offset_sec = clamp(m - l.start_sec, 0, fmax(l.length_sec, 0));
        r.snap_offset_sec = 0;
    }
}

/**
 * `split_clip`: the clip keeps the left part, a new clip (new take ids) takes the right; every
 * take's window is cut, fades stay on the outer edges. Returns the right clip's id.
 */
export function splitClip(tl: TimelineState, clipId: string, splitSec: number): string | null {
    const idx = tl.clips.findIndex((c) => c.id === clipId);
    if (idx < 0) return null;
    const left = structuredClone(tl.clips[idx]);
    syncTakeFromFlat(left);
    const start = left.start_sec;
    const end = start + left.length_sec;
    if (!Number.isFinite(splitSec)) return null;
    const split = clamp(splitSec, start, end);
    if (split <= start + 1e-6 || split >= end - 1e-6) return null;

    ensureProjectEndSec(tl, end);
    const leftLen = split - start;
    const rightLen = end - split;
    const clipRate = rateOr1(left.clip_playback_rate);
    const source = structuredClone(left);

    left.length_sec = leftLen;
    for (const take of left.takes) splitClipTakeWindow(take, clipRate, leftLen, rightLen, false);
    left.fade_in_sec = fmin(left.fade_in_sec, fmax(leftLen, 0));
    left.fade_out_sec = 0;
    left.auto_fade_out_sec = 0;
    left.auto_fade_in_sec = fmin(left.auto_fade_in_sec, fmax(leftLen, 0));
    const markerPosSec = start + left.snap_offset_sec;

    const right = source;
    right.id = newId("clip");
    remapTakeIds(right);
    right.start_sec = split;
    right.length_sec = rightLen;
    right.fade_in_sec = 0;
    right.fade_out_sec = fmin(right.fade_out_sec, fmax(rightLen, 0));
    right.auto_fade_in_sec = 0;
    right.auto_fade_out_sec = fmin(right.auto_fade_out_sec, fmax(rightLen, 0));
    for (const take of right.takes) splitClipTakeWindow(take, clipRate, leftLen, rightLen, true);
    right.group_id = left.group_id;

    normalizeTakes(left);
    normalizeTakes(right);
    tl.clips[idx] = left;
    tl.clips.push(right);
    assignSnapOffsetToSplit(tl, clipId, right.id, markerPosSec);
    return right.id;
}

/** `split_clip_with_transition`: the split, then fades or extend-overlap at the cut. */
export function splitClipWithTransition(
    tl: TimelineState,
    clipId: string,
    splitSec: number,
    opts: SplitTransitionOptions,
): string | null {
    const orig = tl.clips.find((c) => c.id === clipId);
    if (orig === undefined) return null;
    const markerPosSec = orig.start_sec + orig.snap_offset_sec;
    const rightId = splitClip(tl, clipId, splitSec);
    if (rightId === null) return null;
    const lengthOf = (id: string) => tl.clips.find((c) => c.id === id)?.length_sec ?? 0;
    const duration =
        opts.durationUnit === "seconds"
            ? opts.durationSec
            : ((lengthOf(clipId) + lengthOf(rightId)) * opts.durationPercent) / 100;
    const midiInvolved = [clipId, rightId].some((id) => {
        const clip = tl.clips.find((c) => c.id === id);
        return clip !== undefined && hasMidiContent(clip);
    });
    if (opts.enabled && !midiInvolved && Number.isFinite(duration) && duration > 0)
        applySplitTransition(tl, clipId, rightId, opts, duration);
    assignSnapOffsetToSplit(tl, clipId, rightId, markerPosSec);
    return rightId;
}

/** `source_file_duration_sec`. */
function sourceFileDurationSec(clip: Clip): number | null {
    if (clip.duration_frames !== null && clip.source_sample_rate !== null) {
        if (clip.source_sample_rate > 0 && clip.duration_frames > 0)
            return clip.duration_frames / clip.source_sample_rate;
    }
    if (clip.duration_sec !== null && Number.isFinite(clip.duration_sec) && clip.duration_sec > 0)
        return clip.duration_sec;
    return null;
}

/** `value % d`, made non-negative; the value itself when `d` is unknown. */
function wrapBy(d: number | null, value: number): number {
    if (d === null || !(Number.isFinite(d) && d > 1e-9)) return value;
    const m = value % d;
    return m < 0 ? m + d : m;
}

function applySplitTransition(
    tl: TimelineState,
    leftId: string,
    rightId: string,
    opts: SplitTransitionOptions,
    durationSec: number,
): void {
    const left = tl.clips.find((c) => c.id === leftId);
    const right = tl.clips.find((c) => c.id === rightId);
    if (left === undefined || right === undefined) return;
    const duration = fmax(durationSec, 0);
    if (duration <= 0) return;
    const spec = opts.curve === null ? null : splitTransitionCurveSpec(opts.curve);
    const setCurve = () => {
        if (spec === null) return;
        const [shape, dirIn, dirOut] = spec;
        left.fade_out_shape = shape;
        left.fade_out_dir = dirOut;
        right.fade_in_shape = shape;
        right.fade_in_dir = dirIn;
    };

    if (opts.mode === "fadeOnly") {
        left.fade_out_sec = fmin(duration, left.length_sec);
        right.fade_in_sec = fmin(duration, right.length_sec);
        left.auto_fade_out_sec = 0;
        right.auto_fade_in_sec = 0;
        setCurve();
    } else {
        const flatRate = (c: Clip) =>
            Number.isFinite(c.playback_rate) && c.playback_rate > 0 ? c.playback_rate : 1;
        const leftRate = flatRate(left);
        const leftGrow = fmax(duration, 0);
        const rightRate = flatRate(right);
        const rightGrow = fmax(fmin(duration, right.start_sec), 0);
        const overlapSec = leftGrow + rightGrow;
        if (overlapSec <= 0) return;

        {
            const clipRate = rateOr1(left.clip_playback_rate);
            const combined = (takeRate: number) => clipRate * rateOr1(takeRate);
            left.length_sec += leftGrow;
            if (!left.loop_enabled) {
                if (left.reversed) {
                    for (const take of left.takes)
                        take.source_start_sec -= leftGrow * combined(take.playback_rate);
                    left.source_start_sec -= leftGrow * leftRate;
                } else {
                    for (const take of left.takes)
                        take.source_end_sec += leftGrow * combined(take.playback_rate);
                    left.source_end_sec += leftGrow * leftRate;
                }
            }
            syncTakeFromFlat(left);
        }
        {
            const mediaDur = sourceFileDurationSec(right);
            const clipRate = rateOr1(right.clip_playback_rate);
            const combined = (takeRate: number) => clipRate * rateOr1(takeRate);
            right.start_sec = fmax(right.start_sec - rightGrow, 0);
            right.length_sec += rightGrow;
            if (right.loop_enabled) {
                if (right.reversed)
                    right.source_end_sec = wrapBy(
                        mediaDur,
                        right.source_end_sec + rightGrow * rightRate,
                    );
                else
                    right.source_start_sec = wrapBy(
                        mediaDur,
                        right.source_start_sec - rightGrow * rightRate,
                    );
                for (const take of right.takes) {
                    const r = combined(take.playback_rate);
                    const takeMedia = clipTakeMediaDurationSec(take);
                    if (right.reversed)
                        take.source_end_sec = wrapBy(
                            takeMedia,
                            take.source_end_sec + rightGrow * r,
                        );
                    else
                        take.source_start_sec = wrapBy(
                            takeMedia,
                            take.source_start_sec - rightGrow * r,
                        );
                }
            } else if (right.reversed) {
                for (const take of right.takes) {
                    const r = combined(take.playback_rate);
                    take.source_end_sec += rightGrow * r;
                    take.source_start_sec = take.source_end_sec - right.length_sec * r;
                }
                right.source_end_sec += rightGrow * rightRate;
                right.source_start_sec = right.source_end_sec - right.length_sec * rightRate;
            } else {
                for (const take of right.takes) {
                    const r = combined(take.playback_rate);
                    take.source_start_sec -= rightGrow * r;
                    take.source_end_sec = take.source_start_sec + right.length_sec * r;
                }
                right.source_start_sec -= rightGrow * rightRate;
                right.source_end_sec = right.source_start_sec + right.length_sec * rightRate;
            }
            syncTakeFromFlat(right);
        }
        if (opts.overlapFades) {
            left.auto_fade_out_sec = fmin(overlapSec, left.length_sec);
            right.auto_fade_in_sec = fmin(overlapSec, right.length_sec);
            left.fade_out_sec = 0;
            right.fade_in_sec = 0;
            setCurve();
        }
    }
    ensureProjectEndSec(tl, left.start_sec + left.length_sec);
}

/**
 * `split_clips_at(_with_transition)`: every clip split at the same time. A group that really
 * split moves its right part (new halves and members right of the cut) to a new group; new
 * groups left with one member dissolve, the original groups never do.
 */
export function splitClipsAt(
    tl: TimelineState,
    clipIds: readonly string[],
    splitSec: number,
    opts: SplitTransitionOptions | null,
): void {
    const affectedGroups = new Set<string | null>();
    for (const id of clipIds) {
        const clip = tl.clips.find((c) => c.id === id);
        if (clip !== undefined) affectedGroups.add(clip.group_id);
    }
    const beforeIds = new Set(tl.clips.map((c) => c.id));
    for (const id of clipIds) {
        if (opts !== null) splitClipWithTransition(tl, id, splitSec, opts);
        else splitClip(tl, id, splitSec);
    }
    const newIds = new Set(tl.clips.map((c) => c.id).filter((id) => !beforeIds.has(id)));
    if (newIds.size === 0) return;

    const rightGroupMap = new Map<string, string>();
    for (const gid of affectedGroups) {
        if (gid === null) continue;
        if (tl.clips.some((c) => newIds.has(c.id) && c.group_id === gid))
            rightGroupMap.set(gid, newId("group"));
    }
    for (const [gid, migrated] of rightGroupMap) {
        for (const clip of tl.clips) {
            if (clip.group_id !== gid) continue;
            if (newIds.has(clip.id) || clip.start_sec >= splitSec - 1e-6) clip.group_id = migrated;
        }
    }
    const protectedGroups = new Set([...affectedGroups].filter((g): g is string => g !== null));
    const involved = new Set([...protectedGroups, ...rightGroupMap.values()]);
    const counts = new Map<string, number>();
    for (const clip of tl.clips)
        if (clip.group_id !== null) counts.set(clip.group_id, (counts.get(clip.group_id) ?? 0) + 1);
    for (const clip of tl.clips) {
        const gid = clip.group_id;
        if (gid === null || !involved.has(gid) || protectedGroups.has(gid)) continue;
        if ((counts.get(gid) ?? 0) < 2) clip.group_id = null;
    }
}
