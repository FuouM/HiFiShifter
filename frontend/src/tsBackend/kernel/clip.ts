/**
 * Port of `state/model/clip.rs` and `clip_geometry.rs` (`Clip`): the parts the project
 * model uses. A clip's media fields are a projection of its active take; the take is the
 * authority on disk.
 */

import type { Clip, ClipContentIdentity, ClipTake } from "../serde/kernelSchema.gen.ts";
import { normalizeChannelModeRaw } from "./channelMode.ts";
import { clampGain } from "./gain.ts";
import { midiEffectiveLengthSec } from "./midiTake.ts";
import { clamp, F32_EPSILON, f32, fmax } from "./numeric.ts";
import { applyTakeToClip, normalizeMidiTake, takeFromClip } from "./take.ts";

/** `active_take_index`: position of the active take, 0 when absent. */
export function activeTakeIndex(clip: Clip): number {
    if (clip.active_take_id === null) return 0;
    const idx = clip.takes.findIndex((t) => t.id === clip.active_take_id);
    return idx < 0 ? 0 : idx;
}

/** `active_take`: the active take (`takes` must be non-empty). */
export function activeTake(clip: Clip): ClipTake {
    if (clip.takes.length === 0) {
        throw new Error(
            "active_take() on empty takes: normalize_takes() must run at load/construct boundaries",
        );
    }
    return clip.takes[Math.min(activeTakeIndex(clip), clip.takes.length - 1)];
}

/** `legacy_curve_to_fade_spec`: legacy named curve -> (REAPER shape, curvature). */
export function legacyCurveToFadeSpec(curve: string): [number, number] {
    switch (curve) {
        case "exponential":
            return [2, 0];
        case "logarithmic":
            return [1, 0];
        case "sine":
        case "scurve":
            return [5, 0];
        default:
            return [0, 0];
    }
}

/** `reconcile_legacy_fade_fields`: legacy curve strings become shape/curvature once. */
export function reconcileLegacyFadeFields(clip: Clip): void {
    if (clip.fade_in_curve.length > 0) {
        [clip.fade_in_shape, clip.fade_in_dir] = legacyCurveToFadeSpec(clip.fade_in_curve);
        clip.fade_in_curve = "";
    }
    if (clip.fade_out_curve.length > 0) {
        [clip.fade_out_shape, clip.fade_out_dir] = legacyCurveToFadeSpec(clip.fade_out_curve);
        clip.fade_out_curve = "";
    }
    clip.fade_in_dir = clamp(clip.fade_in_dir, -1, 1);
    clip.fade_out_dir = clamp(clip.fade_out_dir, -1, 1);
}

/** `synthesize_content_identity`: fallback identity from the published id or the file path. */
export function synthesizeContentIdentity(clip: Clip): ClipContentIdentity | null {
    if (clip.content_id !== null && clip.content_id.length > 0) return { token: clip.content_id };
    if (clip.source_path === null || clip.source_path.length === 0) return null;
    return { token: `file://${clip.source_path}` };
}

/** `set_content_identity`: the only writer; projection and active take together. */
export function setContentIdentity(clip: Clip, identity: ClipContentIdentity): void {
    clip.content_identity = { ...identity };
    const index = Math.min(activeTakeIndex(clip), Math.max(0, clip.takes.length - 1));
    const take = clip.takes[index];
    if (take) take.content_identity = { ...identity };
}

/** `sync_take_from_flat`: writes the projection back into its take (building one if none). */
export function syncTakeFromFlat(clip: Clip): void {
    const activeName = clip.takes.length === 0 ? null : activeTake(clip).name;
    const projection = takeFromClip(clip, activeName);
    if (clip.takes.length === 0) {
        normalizeMidiTake(projection);
        clip.active_take_id = projection.id;
        clip.takes.push(projection);
        return;
    }
    const idx = Math.min(activeTakeIndex(clip), clip.takes.length - 1);
    const existing = clip.takes[idx];
    projection.id = existing.id;
    projection.name = existing.name;
    projection.stretch_markers = existing.stretch_markers;
    projection.envelopes = existing.envelopes;
    projection.syllable_analysis = existing.syllable_analysis;
    projection.game_block_baseline = existing.game_block_baseline;
    projection.channel_decision = existing.channel_decision;
    if (existing.source_file_mtime !== null)
        projection.source_file_mtime = existing.source_file_mtime;
    if (existing.source_file_size !== null) projection.source_file_size = existing.source_file_size;
    if (projection.source_file_fingerprint === null)
        projection.source_file_fingerprint = existing.source_file_fingerprint;
    if (projection.content_id === null) projection.content_id = existing.content_id;
    if (projection.content_identity === null)
        projection.content_identity = existing.content_identity;
    if (projection.midi_take === null) projection.midi_take = existing.midi_take;
    normalizeMidiTake(projection);
    clip.active_take_id = existing.id;
    clip.takes[idx] = projection;
}

/** `normalize_takes`: legacy clips get a take; otherwise the active take is projected. */
export function normalizeTakes(clip: Clip): void {
    if (clip.content_identity === null) {
        const identity = synthesizeContentIdentity(clip);
        if (identity !== null) setContentIdentity(clip, identity);
    }
    for (const take of clip.takes) {
        take.channel_mode = normalizeChannelModeRaw(take.channel_mode);
        normalizeMidiTake(take);
    }
    if (clip.takes.length === 0) {
        syncTakeFromFlat(clip);
        return;
    }
    const take = structuredClone(
        clip.takes[Math.min(activeTakeIndex(clip), clip.takes.length - 1)],
    );
    clip.active_take_id = take.id;
    applyTakeToClip(take, clip);
}

/** `migrate_legacy_gain_split`: a legacy single gain moves from the takes to the item. */
export function migrateLegacyGainSplit(clip: Clip): void {
    if (clip.takes.length === 0 || Math.abs(f32(clip.clip_gain - 1)) > F32_EPSILON) return;
    const first = clip.takes[0].gain;
    if (!clip.takes.every((t) => Math.abs(f32(t.gain - first)) < f32(1e-6))) return;
    if (Math.abs(f32(first - 1)) < f32(1e-6)) return;
    clip.clip_gain = clampGain(first);
    for (const take of clip.takes) take.gain = 1;
    clip.gain = 1;
}

/**
 * `clip_source_media_duration_sec`: the loop wrap period (frames / rate, then duration, then
 * MIDI content length, then the last legacy note end).
 */
export function clipSourceMediaDurationSec(clip: Clip): number | null {
    if (clip.source_path === null && clip.midi_take !== null) {
        const length = midiEffectiveLengthSec(clip.midi_take);
        if (Number.isFinite(length) && length > 0) return length;
    }
    if (clip.duration_frames !== null && clip.source_sample_rate !== null) {
        if (clip.source_sample_rate > 0 && clip.duration_frames > 0) {
            return clip.duration_frames / clip.source_sample_rate;
        }
    }
    if (clip.duration_sec !== null && Number.isFinite(clip.duration_sec) && clip.duration_sec > 0) {
        return clip.duration_sec;
    }
    if (clip.midi_take !== null) {
        const length = midiEffectiveLengthSec(clip.midi_take);
        if (Number.isFinite(length) && length > 0) return length;
    }
    if (clip.midi_note_data !== null) {
        const maxEnd = clip.midi_note_data.reduce((acc, n) => fmax(acc, n.end_sec), 0);
        if (Number.isFinite(maxEnd) && maxEnd > 0) return maxEnd;
    }
    return null;
}

/** `normalize_source_window`: repairs a collapsed or inside-out window; true if changed. */
export function normalizeSourceWindow(clip: Clip): boolean {
    const LOOP_PERIOD_MIN_SEC = 1e-6;
    let changed = false;
    if (clip.loop_period_sec !== null) {
        const period = clip.loop_period_sec;
        if (!Number.isFinite(period) || period <= LOOP_PERIOD_MIN_SEC) {
            clip.loop_period_sec = null;
            changed = true;
        }
    }
    const start = clip.source_start_sec;
    const end = clip.source_end_sec;
    const finite = Number.isFinite(start) && Number.isFinite(end);
    const insideOut = finite && clip.loop_enabled && end < start - 1e-9;
    if (finite && !insideOut && Math.abs(end - start) > 1e-9) return changed;
    const rate =
        Number.isFinite(clip.playback_rate) && clip.playback_rate > 1e-6 ? clip.playback_rate : 1;
    const consumed = fmax(fmax(clip.length_sec, 0) * rate, 1e-6);
    const repairedStart = Number.isFinite(start) ? start : 0;
    let repairedEnd = repairedStart + consumed;
    if (clip.loop_enabled) {
        const duration = clipSourceMediaDurationSec(clip);
        if (duration !== null && Number.isFinite(duration) && duration > 1e-9)
            repairedEnd = repairedStart + duration;
    }
    clip.source_start_sec = repairedStart;
    clip.source_end_sec = repairedEnd;
    return true;
}

/** `clip_take_media_duration_sec`: the take's own media length (the loop wrap period). */
export function clipTakeMediaDurationSec(take: ClipTake): number | null {
    if (take.source_path === null && take.midi_take !== null) {
        const length = midiEffectiveLengthSec(take.midi_take);
        if (Number.isFinite(length) && length > 0) return length;
    }
    if (take.duration_frames !== null && take.source_sample_rate !== null) {
        if (take.source_sample_rate > 0 && take.duration_frames > 0)
            return take.duration_frames / take.source_sample_rate;
    }
    if (take.duration_sec !== null && Number.isFinite(take.duration_sec) && take.duration_sec > 0)
        return take.duration_sec;
    if (take.midi_note_data !== null) {
        const maxEnd = take.midi_note_data.reduce((acc, n) => fmax(acc, n.end_sec), 0);
        if (Number.isFinite(maxEnd) && maxEnd > 0) return maxEnd;
    }
    return null;
}

/** Whether a stored forward window lies inside its media and is not empty ([0, 0] is unset). */
function windowFitsMedia(start: number, end: number, mediaSec: number | null): boolean {
    return mediaSec !== null && Number.isFinite(end) && end > start && end <= mediaSec + 1e-3;
}

/**
 * `normalize_nonloop_source_window`: a forward window that is valid for the media is kept (a
 * take may be shorter than its container clip); anything else becomes the consumption window.
 */
export function normalizeNonloopSourceWindow(clip: Clip): void {
    if (clip.loop_enabled) return;
    const rate =
        Number.isFinite(clip.playback_rate) && clip.playback_rate > 1e-6 ? clip.playback_rate : 1;
    const span = fmax(clip.length_sec, 0) * rate;
    if (clip.reversed) clip.source_start_sec = clip.source_end_sec - span;
    else if (
        !windowFitsMedia(
            clip.source_start_sec,
            clip.source_end_sec,
            clipSourceMediaDurationSec(clip),
        )
    )
        clip.source_end_sec = clip.source_start_sec + span;
}

/** `normalize_nonloop_all_take_windows`: the same for every non-loop take. */
export function normalizeNonloopAllTakeWindows(clip: Clip): void {
    const clipRate =
        Number.isFinite(clip.clip_playback_rate) && clip.clip_playback_rate > 1e-6
            ? clip.clip_playback_rate
            : 1;
    for (const take of clip.takes) {
        if (take.loop_enabled) continue;
        const takeRate =
            Number.isFinite(take.playback_rate) && take.playback_rate > 1e-6
                ? take.playback_rate
                : 1;
        const span = fmax(clip.length_sec, 0) * clipRate * takeRate;
        if (take.reversed) take.source_start_sec = take.source_end_sec - span;
        else if (
            !windowFitsMedia(
                take.source_start_sec,
                take.source_end_sec,
                clipTakeMediaDurationSec(take),
            )
        )
            take.source_end_sec = take.source_start_sec + span;
    }
}

/** `resolved_content_identity`: the published identity, else the derived fallback. */
export function resolvedContentIdentity(clip: Clip): ClipContentIdentity | null {
    return clip.content_identity !== null
        ? { ...clip.content_identity }
        : synthesizeContentIdentity(clip);
}
