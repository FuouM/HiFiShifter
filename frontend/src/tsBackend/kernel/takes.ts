/**
 * Port of the take command layer: `Clip`'s take methods (`state/model/clip.rs`), the take
 * direction flip and media length (`clip_geometry.rs`), and `state/takes.rs` (reverse,
 * channel mode, pack, explode, MIDI pitch source and preview), plus the small clip and
 * project-length commands the take commands lean on (`clips/add.rs`, `clips/move_ops.rs`,
 * `tempo.rs`).
 */

import type { Clip, ClipTake, MidiTakeData, TimelineState } from "../serde/kernelSchema.gen.ts";
import { activeTake, activeTakeIndex, normalizeTakes, syncTakeFromFlat } from "./clip.ts";
import { normalizeChannelModeRaw } from "./channelMode.ts";
import {
    applyPitchSourceUpdate,
    applyPreviewPatch,
    checkPitchSourceUpdate,
    type MidiPreviewPatch,
    type PitchSourceUpdate,
} from "./editOps.ts";
import { clampGain, clampTakeGain } from "./gain.ts";
import { newId } from "./ids.ts";
import { midiEffectiveLengthSec } from "./midiTake.ts";
import { clamp, f32, fmax, fmin } from "./numeric.ts";
import { applyTakeToClip, syncLegacyMidiMirror } from "./take.ts";
import { normalizeTrackVec, projectPitchReferences } from "./timeline.ts";
import { visualTrackIds } from "./tracks.ts";

export type Result<T> = { ok: true; value: T } | { ok: false; error: string };
const ok = <T>(value: T): Result<T> => ({ ok: true, value });
const err = <T>(error: string): Result<T> => ({ ok: false, error });

/** Rust `f64::rem_euclid`. */
export function remEuclid(a: number, b: number): number {
    const r = a % b;
    return r < 0 ? r + Math.abs(b) : r;
}

/** A finite rate above 1e-6, else 1. */
export function rateOr1(rate: number): number {
    return Number.isFinite(rate) && rate > 1e-6 ? rate : 1;
}

// ── Clip take methods ────────────────────────────────────────────────────────────────────

/** `Clip::take`. */
export function clipTake(clip: Clip, takeId: string): ClipTake | undefined {
    return clip.takes.find((t) => t.id === takeId);
}

/** `switch_active_take`: switch and project the take into the clip. */
export function switchActiveTake(clip: Clip, takeId: string): Result<void> {
    if (clip.takes.length === 0) syncTakeFromFlat(clip);
    const idx = clip.takes.findIndex((t) => t.id === takeId);
    if (idx < 0) return err(`take not found: ${takeId}`);
    clip.active_take_id = clip.takes[idx].id;
    applyTakeToClip(structuredClone(clip.takes[idx]), clip);
    return ok(undefined);
}

/** `cycle_active_take`: next (direction >= 0) or previous take; false with a single take. */
export function cycleActiveTake(clip: Clip, direction: number): boolean {
    const n = clip.takes.length;
    if (n <= 1) return false;
    const current = activeTakeIndex(clip);
    const next = direction >= 0 ? (current + 1) % n : (current + n - 1) % n;
    clip.active_take_id = clip.takes[next].id;
    applyTakeToClip(structuredClone(clip.takes[next]), clip);
    return true;
}

/** `add_take`: appends (a fresh id when it has none) and returns the id. */
export function addTake(clip: Clip, take: ClipTake): string {
    const id = take.id.length === 0 ? newId("take") : take.id;
    clip.takes.push({ ...take, id });
    return id;
}

/** `remove_take`: not the last one; removing the active take switches to the first. */
export function removeTake(clip: Clip, takeId: string): Result<void> {
    if (clip.takes.length <= 1) return err("cannot remove the last take");
    const idx = clip.takes.findIndex((t) => t.id === takeId);
    if (idx < 0) return err(`take not found: ${takeId}`);
    const removingActive = clip.active_take_id === takeId;
    clip.takes.splice(idx, 1);
    if (removingActive) return switchActiveTake(clip, clip.takes[0].id);
    return ok(undefined);
}

/** `rename_take`: trimmed. */
export function renameTake(clip: Clip, takeId: string, name: string): Result<void> {
    const take = clipTake(clip, takeId);
    if (!take) return err(`take not found: ${takeId}`);
    take.name = name.trim();
    return ok(undefined);
}

/** `duplicate_clip_take` (src-tauri `commands/timeline.rs`): a copy named "<name> Copy". */
export function duplicateTake(clip: Clip, takeId: string): Result<string> {
    const source = clipTake(clip, takeId);
    if (!source) return err(`take not found: ${takeId}`);
    const copy = structuredClone(source);
    copy.id = newId("take");
    copy.name = copy.name.trim().length === 0 ? "Take Copy" : `${copy.name} Copy`;
    return ok(addTake(clip, copy));
}

// ── geometry ─────────────────────────────────────────────────────────────────────────────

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

/**
 * `flip_direction_source_window`: the source window / loop anchor after a direction flip,
 * keeping the consumed content. Returns `[source_start_sec, source_end_sec]`.
 */
export function flipDirectionSourceWindow(
    flipToReversed: boolean,
    loopEnabled: boolean,
    spanSec: number,
    mediaTotalSec: number | null,
    sourceStartSec: number,
    sourceEndSec: number,
): [number, number] {
    let start = sourceStartSec;
    let end = sourceEndSec;
    const d = mediaTotalSec;
    if (loopEnabled && d !== null && Number.isFinite(d) && d > 1e-9) {
        if (flipToReversed) end = remEuclid(start + spanSec, d);
        else start = remEuclid(end - spanSec, d);
    } else if (flipToReversed) {
        end = start + spanSec;
    } else {
        start = end - spanSec;
    }
    return [start, end];
}

/** `flip_take_playback_direction`: call before rewriting `take.reversed`. */
export function flipTakePlaybackDirection(
    take: ClipTake,
    lengthSec: number,
    clipRate: number,
): void {
    const span = fmax(lengthSec, 0) * rateOr1(clipRate) * rateOr1(take.playback_rate);
    [take.source_start_sec, take.source_end_sec] = flipDirectionSourceWindow(
        !take.reversed,
        take.loop_enabled,
        span,
        clipTakeMediaDurationSec(take),
        take.source_start_sec,
        take.source_end_sec,
    );
}

// ── TimelineState take commands ──────────────────────────────────────────────────────────

function findClip(tl: TimelineState, clipId: string): Clip | undefined {
    return tl.clips.find((c) => c.id === clipId);
}

/** `set_clip_take_reversed`: returns whether the take is the active one. */
export function setClipTakeReversed(
    tl: TimelineState,
    clipId: string,
    takeId: string,
    reversed: boolean,
): Result<boolean> {
    const clip = findClip(tl, clipId);
    if (!clip) return err(`clip not found: ${clipId}`);
    const isActive = clip.active_take_id === takeId;
    if (isActive) syncTakeFromFlat(clip);
    const take = clipTake(clip, takeId);
    if (!take) return err(`take not found: ${takeId}`);
    if (take.reversed !== reversed) {
        flipTakePlaybackDirection(take, clip.length_sec, clip.clip_playback_rate);
        take.reversed = reversed;
    }
    if (isActive) applyTakeToClip(structuredClone(take), clip);
    return ok(isActive);
}

/** `set_clip_take_channel_mode`: also stamps the user seal; returns whether active. */
export function setClipTakeChannelMode(
    tl: TimelineState,
    clipId: string,
    takeId: string,
    channelMode: number,
): Result<boolean> {
    const mode = normalizeChannelModeRaw(channelMode);
    const clip = findClip(tl, clipId);
    if (!clip) return err(`clip not found: ${clipId}`);
    const isActive = clip.active_take_id === takeId;
    if (isActive) syncTakeFromFlat(clip);
    const take = clipTake(clip, takeId);
    if (!take) return err(`take not found: ${takeId}`);
    take.channel_mode = mode;
    // `ChannelDecisionRecord::user`.
    take.channel_decision = {
        origin: 1,
        verdict: 4,
        chosen_mode: mode,
        fingerprint: null,
        policy_sig: 0n,
        region_q: null,
    };
    if (isActive) applyTakeToClip(structuredClone(take), clip);
    return ok(isActive);
}

/**
 * `pack_clips_into_takes`: the clips become one multi-take clip spanning them all, on the
 * first source's track; every take keeps sounding at its original timeline position.
 */
export function packClipsIntoTakes(tl: TimelineState, clipIds: readonly string[]): string | null {
    const sources: Clip[] = [];
    for (const id of clipIds) {
        const clip = findClip(tl, id);
        if (clip && !sources.some((c) => c.id === clip.id)) sources.push(structuredClone(clip));
    }
    if (sources.length < 2) return null;

    const trackId = sources[0].track_id;
    const start = fmax(
        sources.reduce((acc, c) => fmin(acc, c.start_sec), Infinity),
        0,
    );
    const end = fmax(
        sources.reduce((acc, c) => fmax(acc, c.start_sec + c.length_sec), -Infinity),
        start + 0.01,
    );
    const length = fmax(end - start, 0.01);

    const packedTakes: ClipTake[] = [];
    for (const source of sources) {
        normalizeTakes(source);
        const delta = fmax(source.start_sec - start, 0);
        for (const take of source.takes) {
            const rate = rateOr1(source.clip_playback_rate) * rateOr1(take.playback_rate);
            const packed = structuredClone(take);
            packed.id = newId("take");
            if (source.takes.length > 1) packed.name = `${source.name} · ${packed.name}`;
            else if (source.name.length > 0) packed.name = source.name;
            packed.playback_rate = clamp(f32(rate), f32(0.1), f32(10));
            if (take.loop_enabled) {
                const media = clipTakeMediaDurationSec(take);
                if (media !== null && Number.isFinite(media) && media > 1e-9) {
                    const wrap = (value: number) => {
                        const m = value % media;
                        return m < 0 ? m + media : m;
                    };
                    if (take.reversed)
                        packed.source_end_sec = wrap(take.source_end_sec + delta * rate);
                    else packed.source_start_sec = wrap(take.source_start_sec - delta * rate);
                } else if (take.reversed) {
                    packed.source_end_sec = take.source_end_sec + delta * rate;
                } else {
                    packed.source_start_sec = take.source_start_sec - delta * rate;
                }
            } else if (take.reversed) {
                packed.source_end_sec = take.source_end_sec + delta * rate;
                packed.source_start_sec = take.source_start_sec + delta * rate;
            } else {
                packed.source_start_sec = take.source_start_sec - delta * rate;
                packed.source_end_sec = take.source_end_sec - delta * rate;
            }
            if (packed.midi_note_data !== null) {
                for (const note of packed.midi_note_data) {
                    note.start_sec += delta;
                    note.end_sec += delta;
                }
            }
            const muteFold = source.muted ? 0 : 1;
            packed.gain = clampTakeGain(
                f32(f32(packed.gain * clampGain(source.clip_gain)) * muteFold),
            );
            packedTakes.push(packed);
        }
    }
    if (packedTakes.length === 0) return null;

    const packedId = newId("clip");
    const packed: Clip = {
        loop_period_sec: null,
        id: packedId,
        group_id: null,
        track_id: trackId,
        name: sources[0].name,
        start_sec: start,
        length_sec: length,
        color: sources[0].color,
        takes: packedTakes,
        active_take_id: packedTakes[0].id,
        clip_playback_rate: 1,
        source_path: null,
        source_path_relative: null,
        duration_sec: null,
        duration_frames: null,
        source_sample_rate: null,
        source_file_mtime: null,
        source_file_size: null,
        source_file_fingerprint: null,
        content_id: null,
        content_identity: null,
        waveform_preview: null,
        pitch_range: null,
        gain: 1,
        clip_gain: 1,
        muted: false,
        source_start_sec: 0,
        source_end_sec: length,
        playback_rate: 1,
        reversed: false,
        channel_mode: 0,
        source_channels: null,
        loop_enabled: false,
        snap_offset_sec: 0,
        fade_in_sec: 0,
        fade_out_sec: 0,
        fade_in_shape: 1,
        fade_out_shape: 1,
        fade_in_dir: 0,
        fade_out_dir: 0,
        fade_in_s: 0,
        fade_out_s: 0,
        fade_in_curve: "",
        fade_out_curve: "",
        auto_fade_in_sec: 0,
        auto_fade_out_sec: 0,
        extra_curves: null,
        extra_params: null,
        formant_morph: null,
        midi_note_data: null,
        midi_fill_gaps: false,
        midi_take: null,
    };
    normalizeTakes(packed);

    const remove = new Set(sources.map((c) => c.id));
    tl.clips = tl.clips.filter((c) => !remove.has(c.id));
    ensureProjectEndSec(tl, start + length);
    tl.clips.push(packed);
    tl.selected_clip_id = packedId;
    tl.selected_track_id = packed.track_id;
    return packedId;
}

/**
 * `explode_clip_takes`: one clip per take, take `idx` on the track `idx` rows below the
 * source (missing rows are created from the source track's settings).
 */
export function explodeClipTakes(tl: TimelineState, clipId: string): string[] {
    const found = findClip(tl, clipId);
    if (!found) return [];
    const source = structuredClone(found);
    normalizeTakes(source);
    const template = tl.tracks.find((t) => t.id === source.track_id);
    let visualIds = visualTrackIds(tl);
    const row = visualIds.indexOf(source.track_id);
    const sourceRow = row < 0 ? 0 : row;

    const created: string[] = [];
    source.takes.forEach((take, idx) => {
        const targetRow = sourceRow + idx;
        while (visualIds.length <= targetRow && template) {
            tl.tracks.push({
                ...structuredClone(template),
                id: newId("track"),
                order: tl.next_track_order,
            });
            tl.next_track_order += 1;
            normalizeTrackVec(tl);
            visualIds = visualTrackIds(tl);
        }
        const targetTrackId = visualIds[targetRow];
        if (targetTrackId === undefined) return;
        const clip = structuredClone(source);
        clip.id = newId("clip");
        clip.group_id = null;
        clip.track_id = targetTrackId;
        if (idx > 0)
            clip.name = take.name.trim().length === 0 ? `${source.name} ${idx + 1}` : take.name;
        clip.takes = [structuredClone(take)];
        clip.active_take_id = take.id;
        normalizeTakes(clip);
        ensureProjectEndSec(tl, clip.start_sec + clip.length_sec);
        tl.clips.push(clip);
        created.push(clip.id);
    });
    tl.clips = tl.clips.filter((c) => c.id !== clipId);
    if (created.length > 0) {
        tl.selected_clip_id = created[0];
        const first = findClip(tl, created[0]);
        if (first) tl.selected_track_id = first.track_id;
    }
    return created;
}

// ── MIDI takes ───────────────────────────────────────────────────────────────────────────

/** The take a MIDI command addresses: by id, or the active one when the id is empty. */
function midiTarget(
    tl: TimelineState,
    clipId: string,
    takeId: string | null,
    emptyIsActive = true,
): Result<{ clip: Clip; take: ClipTake; data: MidiTakeData }> {
    const clip = findClip(tl, clipId);
    if (!clip) return err(`clip_not_found: ${clipId}`);
    const byId = takeId !== null && (takeId.length > 0 || !emptyIsActive);
    let take: ClipTake | undefined;
    if (byId) {
        take = clipTake(clip, takeId);
        if (!take) return err(`take_not_found: ${takeId}`);
    } else {
        take = clip.takes[activeTakeIndex(clip)];
        if (!take) return err("take_not_found");
    }
    if (take.midi_take === null) return err("not_a_midi_take");
    return ok({ clip, take, data: take.midi_take });
}

/** `validate_midi_pitch_source`: would `setMidiPitchSource` succeed? Error or null. */
export function validateMidiPitchSource(
    tl: TimelineState,
    clipId: string,
    takeId: string | null,
    update: PitchSourceUpdate,
): string | null {
    const target = midiTarget(tl, clipId, takeId);
    if (!target.ok) return target.error;
    return checkPitchSourceUpdate(target.value.data, update);
}

/** `set_midi_pitch_source`: the pitch-source patch, then the mirror and the projection. */
export function setMidiPitchSource(
    tl: TimelineState,
    clipId: string,
    takeId: string | null,
    update: PitchSourceUpdate,
): string | null {
    const invalid = validateMidiPitchSource(tl, clipId, takeId, update);
    if (invalid !== null) return invalid;
    const target = midiTarget(tl, clipId, takeId);
    if (!target.ok) return target.error;
    const { clip, take, data } = target.value;
    const error = applyPitchSourceUpdate(data, update);
    if (error !== null) return error;
    syncLegacyMidiMirror(take);
    applyTakeToClip(structuredClone(activeTake(clip)), clip);
    return null;
}

/** `set_midi_preview_patch`: only the supplied preview fields change. */
export function setMidiPreviewPatch(
    tl: TimelineState,
    clipId: string,
    takeId: string | null,
    patch: MidiPreviewPatch,
): string | null {
    const target = midiTarget(tl, clipId, takeId);
    if (!target.ok) return target.error;
    const { clip, data } = target.value;
    applyPreviewPatch(patch, data.preview);
    applyTakeToClip(structuredClone(activeTake(clip)), clip);
    return null;
}

// ── clips and project length ─────────────────────────────────────────────────────────────

/** `select_clip`: null clears; an existing clip also selects its track. */
export function selectClip(tl: TimelineState, clipId: string | null): void {
    if (clipId === null) {
        tl.selected_clip_id = null;
        return;
    }
    const clip = findClip(tl, clipId);
    if (clip) {
        tl.selected_clip_id = clipId;
        tl.selected_track_id = clip.track_id;
    }
}

/** `remove_clips`: one state change; dangling pitch references fall back right away. */
export function removeClips(tl: TimelineState, clipIds: readonly string[]): void {
    const ids = new Set(clipIds);
    tl.clips = tl.clips.filter((c) => !ids.has(c.id));
    if (tl.selected_clip_id !== null && ids.has(tl.selected_clip_id)) tl.selected_clip_id = null;
    projectPitchReferences(tl);
}

/** `ensure_project_end_sec`: only extends, to a whole second of at least 4. */
export function ensureProjectEndSec(tl: TimelineState, endSec: number): void {
    if (!Number.isFinite(endSec)) return;
    const target = Math.ceil(fmax(endSec, 4));
    if (target > tl.project_sec) tl.project_sec = target;
}

/** `set_project_length`: at least 4 s. */
export function setProjectLength(tl: TimelineState, projectSec: number): void {
    if (Number.isFinite(projectSec)) tl.project_sec = fmax(projectSec, 4);
}
