/**
 * Port of `state/clips/patch.rs`: `patch_clip_state` (the `set_clip_state` and
 * `set_clips_state_bulk` commands), with "sync edit all takes" (`ClipPolicy`).
 */

import { decode, SerdeError } from "../serde/codec.ts";
import type { ClipStatePatch, TimelineState } from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { normalizeChannelModeRaw } from "./channelMode.ts";
import {
    clipSourceMediaDurationSec,
    clipTakeMediaDurationSec,
    normalizeSourceWindow,
    syncTakeFromFlat,
} from "./clip.ts";
import { clampGain, clampTakeGain } from "./gain.ts";
import { clamp, f32, fmax } from "./numeric.ts";
import {
    ensureProjectEndSec,
    flipDirectionSourceWindow,
    flipTakePlaybackDirection,
    rateOr1,
    remEuclid,
} from "./takes.ts";

/** `ClipPolicy`: the clip settings the app reads from its config. */
export interface ClipPolicy {
    /** New audio blocks start looping ("loop new audio blocks"). */
    loopNewClips: boolean;
    /** Content-level edits go to every take ("sync edit all takes"). */
    syncEditsAcrossTakes: boolean;
}

const RATE_MIN = f32(0.1);
const clampRate = (v: number) => clamp(v, RATE_MIN, 10);
/** `clamp_fade_dir`. */
const clampFadeDir = (dir: number) => clamp(dir, -1, 1);

/** An empty patch (every field `None`). */
export function emptyClipPatch(): ClipStatePatch {
    return {
        name: null,
        start_sec: null,
        length_sec: null,
        take_gain: null,
        item_gain: null,
        muted: null,
        source_start_sec: null,
        source_end_sec: null,
        playback_rate: null,
        clip_playback_rate: null,
        reversed: null,
        loop_enabled: null,
        snap_offset_sec: null,
        fade_in_sec: null,
        fade_out_sec: null,
        fade_in_shape: null,
        fade_out_shape: null,
        fade_in_dir: null,
        fade_out_dir: null,
        fade_in_s: null,
        fade_out_s: null,
        auto_fade_in_sec: null,
        auto_fade_out_sec: null,
        color: null,
        formant_morph: null,
        channel_mode: null,
        host_group_id: null,
    };
}

/**
 * `patch_clip_state`: writes the set fields into the clip's flat projection, spreads the
 * content-level ones to the other takes (by relative shift for source windows) when the
 * policy syncs takes, repairs a collapsed window, syncs the active take and extends the
 * project end.
 */
export function patchClipState(
    tl: TimelineState,
    clipId: string,
    patch: ClipStatePatch,
    policy: ClipPolicy,
): void {
    const c = tl.clips.find((x) => x.id === clipId);
    if (c === undefined) return;
    const beforeSourceStart = c.source_start_sec;
    const beforeSourceEnd = c.source_end_sec;
    const beforeActiveIdx = Math.min(activeIndex(c), Math.max(c.takes.length - 1, 0));
    const beforeActiveRateRaw = c.takes[beforeActiveIdx]?.playback_rate;
    const beforeActiveTakeRate =
        beforeActiveRateRaw !== undefined &&
        Number.isFinite(beforeActiveRateRaw) &&
        beforeActiveRateRaw > 1e-6
            ? beforeActiveRateRaw
            : 1;

    if (patch.name !== null) c.name = patch.name;
    if (patch.start_sec !== null) c.start_sec = fmax(patch.start_sec, 0);
    if (patch.length_sec !== null) c.length_sec = fmax(patch.length_sec, 0);
    if (patch.take_gain !== null) c.gain = clampTakeGain(patch.take_gain);
    if (patch.item_gain !== null) c.clip_gain = clampGain(patch.item_gain);
    if (patch.muted !== null) c.muted = patch.muted;
    if (patch.source_start_sec !== null && Number.isFinite(patch.source_start_sec))
        c.source_start_sec = clamp(patch.source_start_sec, -1_000_000, 1_000_000);
    if (patch.source_end_sec !== null && Number.isFinite(patch.source_end_sec))
        c.source_end_sec = clamp(patch.source_end_sec, -1_000_000, 1_000_000);
    if (patch.playback_rate !== null) c.playback_rate = clampRate(patch.playback_rate);
    if (patch.clip_playback_rate !== null) {
        const nextClipRate = clampRate(patch.clip_playback_rate);
        const oldClipRate = rateOr1(c.clip_playback_rate);
        const takeRate = rateOr1(
            c.takes.length === 0
                ? f32(c.playback_rate / oldClipRate)
                : c.takes[activeIndex(c)].playback_rate,
        );
        c.clip_playback_rate = nextClipRate;
        c.playback_rate = f32(nextClipRate * takeRate);
        if (patch.playback_rate !== null) c.playback_rate = clampRate(patch.playback_rate);
    }
    if (patch.reversed !== null) {
        const v = patch.reversed;
        if (c.reversed !== v && patch.source_start_sec === null && patch.source_end_sec === null) {
            const span = fmax(c.length_sec, 0) * rateOr1(c.playback_rate);
            [c.source_start_sec, c.source_end_sec] = flipDirectionSourceWindow(
                v,
                c.loop_enabled,
                span,
                clipSourceMediaDurationSec(c),
                c.source_start_sec,
                c.source_end_sec,
            );
        }
        c.reversed = v;
    }
    if (patch.loop_enabled !== null) c.loop_enabled = patch.loop_enabled;
    if (patch.snap_offset_sec !== null && Number.isFinite(patch.snap_offset_sec)) {
        c.snap_offset_sec = clamp(patch.snap_offset_sec, 0, fmax(c.length_sec, 0));
    } else if (patch.length_sec !== null) {
        c.snap_offset_sec = clamp(c.snap_offset_sec, 0, fmax(c.length_sec, 0));
    }
    if (patch.fade_in_sec !== null) c.fade_in_sec = fmax(patch.fade_in_sec, 0);
    if (patch.fade_out_sec !== null) c.fade_out_sec = fmax(patch.fade_out_sec, 0);
    if (patch.fade_in_shape !== null) c.fade_in_shape = patch.fade_in_shape;
    if (patch.fade_out_shape !== null) c.fade_out_shape = patch.fade_out_shape;
    if (patch.fade_in_dir !== null) c.fade_in_dir = clampFadeDir(patch.fade_in_dir);
    if (patch.fade_out_dir !== null) c.fade_out_dir = clampFadeDir(patch.fade_out_dir);
    if (patch.fade_in_s !== null) c.fade_in_s = clampFadeDir(patch.fade_in_s);
    if (patch.fade_out_s !== null) c.fade_out_s = clampFadeDir(patch.fade_out_s);
    if (patch.auto_fade_in_sec !== null) c.auto_fade_in_sec = fmax(patch.auto_fade_in_sec, 0);
    if (patch.auto_fade_out_sec !== null) c.auto_fade_out_sec = fmax(patch.auto_fade_out_sec, 0);
    if (patch.color !== null) c.color = patch.color;
    if (patch.formant_morph !== null) c.formant_morph = structuredClone(patch.formant_morph);
    if (patch.channel_mode !== null) c.channel_mode = normalizeChannelModeRaw(patch.channel_mode);

    if (policy.syncEditsAcrossTakes) {
        const clipRate = rateOr1(c.clip_playback_rate);
        const clipLen = c.length_sec;
        const activeReversed = c.reversed;
        const activeIdx =
            c.takes.length === 0 ? null : Math.min(activeIndex(c), c.takes.length - 1);
        const sourceEdited = patch.source_start_sec !== null || patch.source_end_sec !== null;
        const deltaStart = c.source_start_sec - beforeSourceStart;
        const deltaEnd = c.source_end_sec - beforeSourceEnd;
        const hasStart = Math.abs(deltaStart) > 1e-9;
        const hasEnd = Math.abs(deltaEnd) > 1e-9;
        const slip = hasStart && hasEnd;
        // Single-edge trim: true = left timeline edge, false = right, null = no shift.
        let trimEdgeLeft: boolean | null = null;
        if (sourceEdited && !slip) {
            if (hasStart) trimEdgeLeft = !activeReversed;
            else if (hasEnd) trimEdgeLeft = activeReversed;
        }
        c.takes.forEach((take, idx) => {
            if (idx === activeIdx) return;
            const reversedBefore = take.reversed;
            const loopBefore = take.loop_enabled;
            const rateBefore = rateOr1(take.playback_rate);
            if (patch.take_gain !== null) take.gain = clampTakeGain(patch.take_gain);
            if (patch.playback_rate !== null)
                take.playback_rate = clampRate(f32(clampRate(patch.playback_rate) / clipRate));
            if (sourceEdited && (hasStart || hasEnd)) {
                const ratio = f32(rateBefore / beforeActiveTakeRate);
                if (slip) {
                    take.source_start_sec += deltaStart * ratio;
                    take.source_end_sec += deltaEnd * ratio;
                } else if (trimEdgeLeft !== null && !(loopBefore && !trimEdgeLeft)) {
                    const delta =
                        (hasStart ? deltaStart : deltaEnd) *
                        ratio *
                        (reversedBefore === activeReversed ? 1 : -1);
                    if (trimEdgeLeft) {
                        if (reversedBefore) take.source_end_sec += delta;
                        else take.source_start_sec += delta;
                    } else if (reversedBefore) {
                        take.source_start_sec += delta;
                    } else {
                        take.source_end_sec += delta;
                    }
                }
                if (loopBefore) {
                    const duration = clipTakeMediaDurationSec(take);
                    if (duration !== null && Number.isFinite(duration) && duration > 1e-9) {
                        take.source_start_sec = remEuclid(take.source_start_sec, duration);
                        take.source_end_sec = remEuclid(take.source_end_sec, duration);
                    }
                }
            }
            if (patch.reversed !== null) {
                if (reversedBefore !== patch.reversed && !sourceEdited)
                    flipTakePlaybackDirection(take, clipLen, clipRate);
                take.reversed = patch.reversed;
            }
            if (patch.loop_enabled !== null) take.loop_enabled = patch.loop_enabled;
            if (patch.channel_mode !== null)
                take.channel_mode = normalizeChannelModeRaw(patch.channel_mode);
        });
    }

    normalizeSourceWindow(c);
    syncTakeFromFlat(c);
    if (patch.channel_mode !== null) sealUserChannelMode(c, policy.syncEditsAcrossTakes);
    ensureProjectEndSec(tl, c.start_sec + c.length_sec);
}

/** `patch_clips_state`. */
export function patchClipsState(
    tl: TimelineState,
    updates: ReadonlyArray<{ clipId: string; patch: ClipStatePatch }>,
    policy: ClipPolicy,
): void {
    for (const u of updates) patchClipState(tl, u.clipId, u.patch, policy);
}

function activeIndex(c: TimelineState["clips"][number]): number {
    if (c.active_take_id === null) return 0;
    const idx = c.takes.findIndex((t) => t.id === c.active_take_id);
    return idx < 0 ? 0 : idx;
}

/** `Clip::seal_user_channel_mode`: the user's choice stamped on the active (or every) take. */
function sealUserChannelMode(c: TimelineState["clips"][number], allTakes: boolean): void {
    for (const take of c.takes) {
        if (allTakes || take.id === c.active_take_id)
            take.channel_decision = {
                origin: 1,
                verdict: 4,
                chosen_mode: take.channel_mode,
                fingerprint: null,
                policy_sig: 0n,
                region_q: null,
            };
    }
}

/** `BulkClipStatePatch` from the wire: `clipId` plus the flattened camelCase patch. */
export function bulkClipPatchesFromWire(
    raw: unknown,
    path = "updates",
): Array<{ clipId: string; patch: ClipStatePatch }> {
    if (!Array.isArray(raw)) throw new SerdeError(path, "expected an array");
    return raw.map((item: unknown, i) => {
        const at = `${path}[${i}]`;
        const clipId = (item as { clipId?: unknown } | null)?.clipId;
        if (typeof clipId !== "string") throw new SerdeError(at, "missing field `clipId`");
        return { clipId, patch: decode("ClipStatePatch", item as Wire, at) as ClipStatePatch };
    });
}

/** `ClipStatePatch` from the wire (camelCase). */
export function clipPatchFromWire(raw: unknown, path = "patch"): ClipStatePatch {
    return decode("ClipStatePatch", raw as Wire, path) as ClipStatePatch;
}
