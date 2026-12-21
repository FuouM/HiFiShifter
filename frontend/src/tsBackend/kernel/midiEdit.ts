/**
 * Port of the MIDI take editing layer: `midi_edit.rs` (`validate_patch`, `apply_patch`),
 * `MidiTakeData::flatten_with` / `pitch_source_notes` / `new_midi_take`,
 * `ClipTake::set_midi_take` / `Clip::set_midi_take`, and the `TimelineState` side of
 * `state/midi.rs` (`midi_take_snapshot`, `edit_midi_take`, `create_midi_clip`, the bake) and
 * `state/takes.rs` (`attach_midi_pitch_source`). Also `add_clip` for clips without media.
 */

import { MANUAL_DEFAULTS } from "../serde/manualCodecs.ts";
import type {
    AttachPitchSourceRequest,
    BakePitchSourceOutcome,
    BakePitchSourceRequest,
    Clip,
    ClipTake,
    MidiEditPatch,
    MidiExpressionEvent,
    MidiNoteEvent,
    MidiPreviewSettings,
    MidiTakeData,
    MidiTakeInit,
    MidiTakeSnapshot,
    PitchRange,
    PitchSourceOptions,
    TimelineState,
} from "../serde/kernelSchema.gen.ts";
import { activeTakeIndex, syncTakeFromFlat } from "./clip.ts";
import { newId } from "./ids.ts";
import {
    midiBakedNotes,
    midiEffectiveLengthSec,
    midiNormalize,
    midiRefreshHash,
} from "./midiTake.ts";
import { clamp, f32, fmax, totalCmp } from "./numeric.ts";
import { applyTakeToClip, syncLegacyMidiMirror } from "./take.ts";
import { ensureProjectEndSec } from "./takes.ts";
import { normalizeTrackVec } from "./timeline.ts";
import { addTrack } from "./tracks.ts";
import { trackPaletteColor } from "./defaults.ts";
import type { ClipPolicy } from "./clipPatch.ts";

type Result<T> = { ok: true; value: T } | { ok: false; error: string };
const ok = <T>(value: T): Result<T> => ({ ok: true, value });
const err = <T>(error: string): Result<T> => ({ ok: false, error });

// ── midi_edit.rs ─────────────────────────────────────────────────────────────────────────

const MAX_NOTES = 1_000_000;
const MAX_OPS = 100_000;
const utf8 = new TextEncoder();

function validateNote(note: MidiNoteEvent): string | null {
    if (
        !Number.isFinite(note.start_sec) ||
        !Number.isFinite(note.end_sec) ||
        note.start_sec < 0 ||
        note.end_sec <= note.start_sec
    )
        return "invalid_patch: note time";
    if (!Number.isFinite(note.note) || !(note.note >= 0 && note.note <= 127))
        return "invalid_patch: note pitch";
    if (note.channel >= 16 || note.velocity > 127 || note.release_velocity > 127)
        return "invalid_patch: note fields";
    return null;
}

/** `validate_patch`: shape and size only; changes nothing. */
export function validatePatch(patch: MidiEditPatch): string | null {
    // Rust compares the UTF-8 byte length.
    if (utf8.encode(patch.expected_hash).length > 256)
        return "invalid_patch: expected_hash too long";
    if (patch.ops.length > MAX_OPS) return "invalid_patch: too many operations";
    let totalNotes = 0;
    let replaceCount = 0;
    for (const op of patch.ops) {
        switch (op.variant) {
            case "InsertNotes":
            case "ReplaceNotes": {
                totalNotes += op.notes.length;
                if (op.variant === "ReplaceNotes") replaceCount += 1;
                for (const note of op.notes) {
                    const error = validateNote(note);
                    if (error !== null) return error;
                }
                break;
            }
            case "UpdateNotes":
                totalNotes += op.updates.length;
                for (const update of op.updates) {
                    const error = validateNote(update.note);
                    if (error !== null) return error;
                }
                break;
            case "RemoveNotes":
                totalNotes += op.indices.length;
                break;
            case "SetExpression":
                if (op.expression.length > MAX_NOTES)
                    return "invalid_patch: too many expression events";
                for (const event of op.expression)
                    if (!Number.isFinite(event.time_sec) || event.time_sec < 0)
                        return "invalid_patch: expression event time";
                break;
            case "SetLength":
                if (!Number.isFinite(op.length_sec) || op.length_sec < 0)
                    return "invalid_patch: length_sec";
                break;
            case "SetName":
                if (utf8.encode(op.name).length > 512) return "invalid_patch: name too long";
                break;
        }
    }
    if (totalNotes > MAX_NOTES) return "invalid_patch: note budget exceeded";
    if (replaceCount > 1) return "invalid_patch: replace_notes appears more than once";
    return null;
}

/** `apply_patch`: the operations, then normalize and rehash. Nothing partial on an error. */
export function applyPatch(data: MidiTakeData, patch: MidiEditPatch): Result<MidiTakeData> {
    const invalid = validatePatch(patch);
    if (invalid !== null) return err(invalid);

    const base = structuredClone(data);
    midiNormalize(base);
    if (base.content_hash.length === 0) midiRefreshHash(base);
    if (patch.expected_hash.length > 0 && base.content_hash !== patch.expected_hash)
        return err("midi_take_conflict");

    const original = base.notes;
    const remove: number[] = [];
    const updates: Array<{ index: number; note: MidiNoteEvent }> = [];
    const inserts: MidiNoteEvent[] = [];
    let replacement: MidiNoteEvent[] | null = null;
    let expression: MidiExpressionEvent[] | null = null;
    let length: number | null = null;
    let name: string | null = null;
    for (const op of patch.ops) {
        switch (op.variant) {
            case "InsertNotes":
                inserts.push(...op.notes);
                break;
            case "RemoveNotes":
                remove.push(...op.indices);
                break;
            case "UpdateNotes":
                updates.push(...op.updates);
                break;
            case "ReplaceNotes":
                replacement = op.notes;
                break;
            case "SetExpression":
                expression = op.expression;
                break;
            case "SetLength":
                length = op.length_sec;
                break;
            case "SetName":
                name = op.name;
                break;
        }
    }
    const hasNoteMutation = remove.length > 0 || updates.length > 0 || inserts.length > 0;
    if (replacement !== null && hasNoteMutation)
        return err("invalid_patch: replace_notes is exclusive");

    const next = structuredClone(base);
    if (replacement !== null) next.notes = structuredClone(replacement);
    else {
        const removed = new Array<boolean>(original.length).fill(false);
        for (const index of remove) {
            if (index >= original.length)
                return err(`invalid_patch: note index ${index} out of range`);
            removed[index] = true;
        }
        const replaced = new Array<MidiNoteEvent | null>(original.length).fill(null);
        for (const update of updates) {
            if (update.index >= original.length)
                return err(`invalid_patch: note index ${update.index} out of range`);
            replaced[update.index] = update.note;
        }
        const notes: MidiNoteEvent[] = [];
        original.forEach((note, index) => {
            if (!removed[index]) notes.push({ ...(replaced[index] ?? note) });
        });
        for (const note of inserts) notes.push({ ...note });
        next.notes = notes;
    }
    if (expression !== null) next.expression = structuredClone(expression);
    if (length !== null) next.length_sec = length;
    if (name !== null) next.name = name;
    midiNormalize(next);
    midiRefreshHash(next);
    return ok(next);
}

// ── midi_take.rs ─────────────────────────────────────────────────────────────────────────

const bitsView = new DataView(new ArrayBuffer(4));

/** `pitch_order_key`: f32 bits mapped to an unsigned key in numeric order. */
export function pitchOrderKey(value: number): number {
    bitsView.setFloat32(0, value);
    const bits = bitsView.getUint32(0);
    return (bits & 0x8000_0000) !== 0 ? ~bits >>> 0 : (bits ^ 0x8000_0000) >>> 0;
}

function channelEnabled(options: PitchSourceOptions, channel: number): boolean {
    if (channel >= 16) return true;
    return (options.channels & (1 << channel)) !== 0;
}

/** `flatten_with`: the derived single line (sweep over note boundaries). */
export function flattenWith(data: MidiTakeData, options: PitchSourceOptions): MidiNoteEvent[] {
    const source = midiBakedNotes(data).filter(
        (note) => !note.muted && channelEnabled(options, note.channel),
    );
    if (source.length === 0) return [];
    const times: number[] = [];
    for (const note of source) times.push(note.start_sec, note.end_sec);
    times.sort(totalCmp);
    const bounds: number[] = [];
    for (const time of times) {
        const last = bounds[bounds.length - 1];
        if (last === undefined || !(Math.abs(time - last) <= 1e-9)) bounds.push(time);
    }
    const boundIndex = (time: number): number => {
        let lo = 0;
        let hi = bounds.length;
        while (lo < hi) {
            const mid = (lo + hi) >> 1;
            if (bounds[mid] <= time) lo = mid + 1;
            else hi = mid;
        }
        return Math.max(lo - 1, 0);
    };
    const startsAt: number[][] = bounds.map(() => []);
    const stopsAt: number[][] = bounds.map(() => []);
    source.forEach((note, index) => {
        startsAt[boundIndex(note.start_sec)].push(index);
        stopsAt[boundIndex(note.end_sec)].push(index);
    });
    // The active set, ordered by (pitch key, source index) as the Rust BTreeSet.
    const active: Array<[number, number]> = [];
    const cmp = (a: [number, number], b: [number, number]) => a[0] - b[0] || a[1] - b[1];
    const position = (entry: [number, number]) => {
        let lo = 0;
        let hi = active.length;
        while (lo < hi) {
            const mid = (lo + hi) >> 1;
            if (cmp(active[mid], entry) < 0) lo = mid + 1;
            else hi = mid;
        }
        return lo;
    };
    const out: MidiNoteEvent[] = [];
    for (let index = 0; index < bounds.length; index++) {
        for (const i of stopsAt[index]) {
            const entry: [number, number] = [pitchOrderKey(source[i].note), i];
            const at = position(entry);
            if (at < active.length && cmp(active[at], entry) === 0) active.splice(at, 1);
        }
        for (const i of startsAt[index]) {
            const entry: [number, number] = [pitchOrderKey(source[i].note), i];
            const at = position(entry);
            if (!(at < active.length && cmp(active[at], entry) === 0)) active.splice(at, 0, entry);
        }
        const end = bounds[index + 1];
        if (end === undefined) break;
        const start = bounds[index];
        if (end <= start + 1e-9) continue;
        const picked = options.flatten === "Lowest" ? active[0] : active[active.length - 1];
        if (picked === undefined) continue;
        const selected = source[picked[1]];
        const last = out[out.length - 1];
        if (
            last !== undefined &&
            last.channel === selected.channel &&
            Math.abs(last.end_sec - start) <= 1e-6 &&
            Math.abs(f32(last.note - selected.note)) <= f32(1e-6)
        ) {
            last.end_sec = end;
            continue;
        }
        out.push({
            start_sec: start,
            end_sec: end,
            note: selected.note,
            velocity: selected.velocity,
            channel: selected.channel,
            muted: false,
            release_velocity: selected.release_velocity,
        });
    }
    return out;
}

/** `MidiTakeData::new_midi_take` (from `Default`: name "MIDI", 16 bend ranges of 2). */
export function newMidiTake(notes: MidiNoteEvent[], lengthSec: number, name: string): MidiTakeData {
    const data: MidiTakeData = {
        pitch_source: {
            enabled: false,
            options: MANUAL_DEFAULTS.PitchSourceOptions() as PitchSourceOptions,
        },
        pitch_target: "Own",
        legacy_role: null,
        legacy_pitch_reference: null,
        notes,
        expression: [],
        length_sec: lengthSec,
        source_bpm: 0,
        ticks_per_beat: 0,
        pitch_bend_ranges: Array.from({ length: 16 }, () => 2),
        tempo_map: [],
        time_signatures: [],
        key_signatures: [],
        name,
        source_path: "",
        content_hash: "",
        preview: MANUAL_DEFAULTS.MidiPreviewSettings() as MidiPreviewSettings,
    };
    midiNormalize(data);
    midiRefreshHash(data);
    return data;
}

// ── take / clip ──────────────────────────────────────────────────────────────────────────

/** `ClipTake::set_midi_take`: the content, its length projections and the legacy mirror. */
export function setTakeMidiTake(take: ClipTake, data: MidiTakeData): void {
    midiNormalize(data);
    midiRefreshHash(data);
    const contentLength = midiEffectiveLengthSec(data);
    const previousLength = take.midi_take === null ? null : midiEffectiveLengthSec(take.midi_take);
    const sourceEndWasDerived =
        previousLength !== null && Math.abs(take.source_end_sec - previousLength) <= 1e-9;
    take.midi_take = data;
    if (take.source_path === null && Number.isFinite(contentLength) && contentLength > 0) {
        take.duration_sec = contentLength;
        take.duration_frames = null;
        take.source_sample_rate = null;
        if (
            sourceEndWasDerived ||
            !Number.isFinite(take.source_end_sec) ||
            Math.abs(take.source_end_sec) <= 1e-9
        )
            take.source_end_sec = contentLength;
    }
    syncLegacyMidiMirror(take);
}

/** `Clip::set_midi_take`: into the active (or first) take, then projected onto the clip. */
export function setClipMidiTake(clip: Clip, data: MidiTakeData): void {
    if (clip.takes.length === 0) syncTakeFromFlat(clip);
    const takeId = clip.active_take_id ?? clip.takes[0]?.id ?? null;
    if (takeId === null) return;
    const take = clip.takes.find((t) => t.id === takeId);
    if (take === undefined) return;
    setTakeMidiTake(take, data);
    applyTakeToClip(structuredClone(take), clip);
}

// ── state/midi.rs ────────────────────────────────────────────────────────────────────────

function findTake(clip: Clip, takeId: string | null): Result<ClipTake> {
    if (takeId !== null && takeId.length > 0) {
        const take = clip.takes.find((t) => t.id === takeId);
        return take === undefined ? err(`take_not_found: ${takeId}`) : ok(take);
    }
    const take = clip.takes[activeTakeIndex(clip)];
    return take === undefined ? err("take_not_found") : ok(take);
}

/** `midi_take_content`. */
function midiTakeContent(
    tl: TimelineState,
    clipId: string,
    takeId: string | null,
): Result<{ clip: Clip; take: ClipTake; data: MidiTakeData }> {
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined) return err(`clip_not_found: ${clipId}`);
    const take = findTake(clip, takeId);
    if (!take.ok) return take;
    const data = take.value.midi_take;
    if (data === null) return err("not_a_midi_take");
    return ok({ clip, take: take.value, data });
}

/** `midi_take_snapshot`: a copy with its content hash filled. */
export function midiTakeSnapshot(
    tl: TimelineState,
    clipId: string,
    takeId: string | null,
): Result<MidiTakeSnapshot> {
    const found = midiTakeContent(tl, clipId, takeId);
    if (!found.ok) return found;
    const data = structuredClone(found.value.data);
    if (data.content_hash.length === 0) midiRefreshHash(data);
    return ok({
        clip_id: found.value.clip.id,
        take_id: found.value.take.id,
        pitch_source: structuredClone(data.pitch_source),
        pitch_source_notes: data.pitch_source.enabled
            ? flattenWith(data, data.pitch_source.options)
            : [],
        content_hash: data.content_hash,
        expression_round_trip: "Full",
        data,
    });
}

/** `edit_midi_take`: the patch on the take, projected when it is the active one. */
export function editMidiTake(
    tl: TimelineState,
    clipId: string,
    takeId: string | null,
    patch: MidiEditPatch,
): Result<MidiTakeData> {
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined) return err(`clip_not_found: ${clipId}`);
    const active = activeTakeIndex(clip);
    let takeIndex = active;
    if (takeId !== null && takeId.length > 0) {
        takeIndex = clip.takes.findIndex((t) => t.id === takeId);
        if (takeIndex < 0) return err(`take_not_found: ${takeId}`);
    }
    const take = clip.takes[takeIndex];
    if (take === undefined) return err("take_not_found");
    if (take.midi_take === null) return err("not_a_midi_take");
    const next = applyPatch(take.midi_take, patch);
    if (!next.ok) return next;
    setTakeMidiTake(take, structuredClone(next.value));
    if (takeIndex === active) applyTakeToClip(structuredClone(take), clip);
    return next;
}

/** The media fields `add_clip` reads (or inherits) before building the clip. */
export interface NewClipMedia {
    source_path: string;
    duration_sec: number | null;
    duration_frames: number | null;
    source_sample_rate: number | null;
    source_file_mtime: number | null;
    source_file_size: number | null;
    source_file_fingerprint: bigint | null;
    waveform_preview: number[] | null;
    /** Inherited from a clip of the same source; `null` gives the default range. */
    pitch_range: PitchRange | null;
    source_channels: number | null;
}

/**
 * `add_clip`'s state change: the track (selected, first, or a new "Main"; an unknown id is
 * created), the clip at the playhead by default, selected. `media` carries what the kernel
 * reads from disk for a source path (`kernel/clipCreate.ts`); `null` is a clip without media.
 */
export function addClip(
    tl: TimelineState,
    trackId: string | null,
    name: string | null,
    startSec: number | null,
    lengthSec: number | null,
    policy: ClipPolicy,
    media: NewClipMedia | null = null,
): string {
    const track =
        trackId ?? tl.selected_track_id ?? tl.tracks[0]?.id ?? addTrack(tl, "Main", null, null);
    if (!tl.tracks.some((t) => t.id === track)) {
        tl.tracks.push({
            id: track,
            name: "Track",
            parent_id: null,
            order: tl.next_track_order,
            muted: false,
            solo: false,
            volume: 1,
            compose_enabled: false,
            pitch_analysis_algo: "NsfHifiganOnnx",
            color: trackPaletteColor(tl.tracks.length),
        });
        normalizeTrackVec(tl);
    }
    const id = newId("clip");
    const ss = fmax(startSec ?? tl.playhead_sec, 0);
    const ls = fmax(lengthSec ?? 4, 0.01);
    ensureProjectEndSec(tl, ss + ls);
    const clip: Clip = {
        loop_period_sec: null,
        takes: [],
        active_take_id: null,
        id,
        group_id: null,
        track_id: track,
        name: name ?? "Clip",
        start_sec: ss,
        length_sec: ls,
        color: "emerald",
        source_path: media?.source_path ?? null,
        source_path_relative: null,
        duration_sec: media?.duration_sec ?? null,
        duration_frames: media?.duration_frames ?? null,
        source_sample_rate: media?.source_sample_rate ?? null,
        source_file_mtime: media?.source_file_mtime ?? null,
        source_file_size: media?.source_file_size ?? null,
        source_file_fingerprint: media?.source_file_fingerprint ?? null,
        content_id: null,
        content_identity: null,
        waveform_preview: media?.waveform_preview ?? null,
        pitch_range: media?.pitch_range ?? { min: -24, max: 24 },
        gain: 1,
        clip_gain: 1,
        muted: false,
        source_start_sec: 0,
        source_end_sec: media?.duration_sec ?? ls,
        playback_rate: 1,
        clip_playback_rate: 1,
        reversed: false,
        channel_mode: 0,
        source_channels: media?.source_channels ?? null,
        loop_enabled: policy.loopNewClips,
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
    tl.clips.push(clip);
    syncTakeFromFlat(clip);
    tl.selected_clip_id = id;
    tl.playhead_sec = ss;
    return id;
}

/** `create_midi_clip`: an empty (or seeded) MIDI clip; a pitch source from the start if asked. */
export function createMidiClip(
    tl: TimelineState,
    trackId: string | null,
    startSec: number,
    lengthSec: number,
    name: string,
    pitchSource: PitchSourceOptions | null,
    init: MidiTakeInit | null,
    policy: ClipPolicy,
): Result<string> {
    if (!Number.isFinite(startSec) || startSec < 0) return err("invalid_start_sec");
    if (!Number.isFinite(lengthSec) || lengthSec <= 0) return err("invalid_length_sec");
    const length = clamp(lengthSec, 0.01, 86_400);
    const seed = init ?? { notes: [], expression: [] };
    const data = newMidiTake(structuredClone(seed.notes), length, name);
    data.expression = structuredClone(seed.expression);
    midiNormalize(data);
    data.pitch_source =
        pitchSource !== null
            ? { enabled: true, options: structuredClone(pitchSource) }
            : {
                  enabled: false,
                  options: MANUAL_DEFAULTS.PitchSourceOptions() as PitchSourceOptions,
              };
    data.preview.enabled = !data.pitch_source.enabled;
    midiRefreshHash(data);
    const clipId = addClip(
        tl,
        trackId,
        name.trim().length === 0 ? "MIDI" : name,
        startSec,
        length,
        policy,
    );
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip !== undefined) {
        setClipMidiTake(clip, data);
        clip.color = pitchSource !== null ? "cyan" : "blue";
        clip.source_path = null;
        clip.source_path_relative = null;
        clip.pitch_range = null;
    }
    tl.selected_clip_id = clipId;
    return ok(clipId);
}

/** `sibling_index_of`: a track's position among its siblings, and its parent. */
function siblingIndexOf(tl: TimelineState, trackId: string): [number, string | null] | null {
    const track = tl.tracks.find((t) => t.id === trackId);
    if (track === undefined) return null;
    const siblings = tl.tracks
        .filter((t) => t.parent_id === track.parent_id)
        .sort((a, b) => a.order - b.order);
    const position = siblings.findIndex((t) => t.id === trackId);
    return position < 0 ? null : [position, track.parent_id];
}

/** `validate_bake_midi_pitch_source`. */
export function validateBakeMidiPitchSource(
    tl: TimelineState,
    request: BakePitchSourceRequest,
): string | null {
    const found = midiTakeContent(tl, request.source_clip_id, request.take_id);
    if (!found.ok) return found.error;
    const data = found.value.data;
    if (!data.pitch_source.enabled) return "midi_pitch_source_missing";
    if (
        request.expected_content_hash.length > 0 &&
        data.content_hash !== request.expected_content_hash
    )
        return "midi_pitch_source_stale";
    if (flattenWith(data, data.pitch_source.options).length === 0) return "midi_pitch_source_empty";
    return null;
}

/** `bake_midi_pitch_source`: the derived line frozen into a new clip (and track). */
export function bakeMidiPitchSource(
    tl: TimelineState,
    request: BakePitchSourceRequest,
    fallbackName: string,
    policy: ClipPolicy,
): Result<BakePitchSourceOutcome> {
    const sourceIndex = tl.clips.findIndex((c) => c.id === request.source_clip_id);
    if (sourceIndex < 0) return err(`clip_not_found: ${request.source_clip_id}`);
    const source = structuredClone(tl.clips[sourceIndex]);
    const take = findTake(source, request.take_id);
    if (!take.ok) return take;
    const data = take.value.midi_take;
    if (data === null) return err("not_a_midi_take");
    if (!data.pitch_source.enabled) return err("midi_pitch_source_missing");
    const options = data.pitch_source.options;
    if (
        request.expected_content_hash.length > 0 &&
        data.content_hash !== request.expected_content_hash
    )
        return err("midi_pitch_source_stale");
    const notes = flattenWith(data, options);
    if (notes.length === 0) return err("midi_pitch_source_empty");
    const requested = request.name?.trim() ?? "";
    const name =
        requested.length > 0
            ? requested
            : source.name.trim().length === 0
              ? fallbackName
              : `${source.name} · ${fallbackName}`;

    const createdTrackIds: string[] = [];
    let trackId = source.track_id;
    if (request.target !== "SameTrack") {
        const [position, parent] = siblingIndexOf(tl, source.track_id) ?? [0, null];
        const index = request.target === "NewTrackAbove" ? position : position + 1;
        trackId = addTrack(tl, name, parent, index);
        createdTrackIds.push(trackId);
    }
    const clipId = addClip(tl, trackId, name, source.start_sec, source.length_sec, policy);
    const next = newMidiTake(structuredClone(notes), source.length_sec, name);
    next.pitch_source = { enabled: true, options: structuredClone(options) };
    next.preview.enabled = false;
    next.source_bpm = data.source_bpm;
    next.ticks_per_beat = data.ticks_per_beat;
    midiRefreshHash(next);
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip !== undefined) {
        clip.color = "cyan";
        setClipMidiTake(clip, next);
        clip.source_start_sec = source.source_start_sec;
        clip.source_end_sec = source.source_end_sec;
        clip.playback_rate = source.playback_rate;
        clip.clip_playback_rate = source.clip_playback_rate;
        clip.reversed = source.reversed;
        clip.loop_enabled = source.loop_enabled;
        clip.loop_period_sec = source.loop_period_sec;
        clip.snap_offset_sec = source.snap_offset_sec;
    }
    tl.selected_clip_id = clipId;
    return ok({
        created_clip_ids: [clipId],
        created_track_ids: createdTrackIds,
        note_count: notes.length,
    });
}

// ── state/takes.rs ───────────────────────────────────────────────────────────────────────

/** `validate_attach_midi_pitch_source`. */
export function validateAttachMidiPitchSource(
    tl: TimelineState,
    request: AttachPitchSourceRequest,
): string | null {
    if (request.clip_id === request.source_clip_id) return "midi_pitch_reference_self";
    const source = midiTakeContent(tl, request.source_clip_id, request.take_id);
    if (!source.ok) return source.error;
    const target = tl.clips.find((c) => c.id === request.clip_id);
    if (target === undefined) return `clip_not_found: ${request.clip_id}`;
    if (target.takes[activeTakeIndex(target)] === undefined) return "take_not_found";
    return null;
}

/** `attach_midi_pitch_source`: the source's MIDI content into the target's active take. */
export function attachMidiPitchSource(
    tl: TimelineState,
    request: AttachPitchSourceRequest,
): Result<{ noteCount: number; sourceName: string }> {
    const invalid = validateAttachMidiPitchSource(tl, request);
    if (invalid !== null) return err(invalid);
    const source = midiTakeContent(tl, request.source_clip_id, request.take_id);
    if (!source.ok) return source;
    const data = structuredClone(source.value.data);
    const sourceName = source.value.clip.name;
    const options = request.options ?? (MANUAL_DEFAULTS.PitchSourceOptions() as PitchSourceOptions);
    data.pitch_source = { enabled: true, options: structuredClone(options) };
    data.preview.enabled = false;
    data.name = `参考 · ${sourceName}`;
    data.pitch_target = {
        variant: "Clip",
        clip_id: request.source_clip_id,
        take_id: request.take_id !== null && request.take_id.length > 0 ? request.take_id : null,
    };
    const noteCount = data.notes.length;
    const clip = tl.clips.find((c) => c.id === request.clip_id);
    if (clip === undefined) return err(`clip_not_found: ${request.clip_id}`);
    const take = clip.takes[activeTakeIndex(clip)];
    if (take === undefined) return err("take_not_found");
    setTakeMidiTake(take, data);
    applyTakeToClip(structuredClone(clip.takes[activeTakeIndex(clip)]), clip);
    return ok({ noteCount, sourceName });
}
