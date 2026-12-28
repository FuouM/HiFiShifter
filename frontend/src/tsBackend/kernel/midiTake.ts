/**
 * Port of `midi_take.rs` (`MidiTakeData`): the parts the project model and the take
 * projection use. Function names follow the Rust methods.
 */

import { encode } from "../serde/codec.ts";
import { defaultPitchSourceOptions, MANUAL_DEFAULTS } from "../serde/manualCodecs.ts";
import { ser, toJsonText } from "../serde/ser.ts";
import type {
    MidiExpressionKind,
    MidiNoteEvent,
    MidiPreviewSettings,
    MidiTakeData,
    PitchSourceOptions,
    PitchSourceTarget,
} from "../serde/kernelSchema.gen.ts";
import { blake3Hex } from "./blake3.ts";
import { clamp, f32, fmax, fmin, totalCmp } from "./numeric.ts";

/** `MIDI_TAKE_MAX_SEC`: 24 hours. */
export const MIDI_TAKE_MAX_SEC = 86_400;

function defaultPitchBendRanges(): number[] {
    return Array.from({ length: 16 }, () => 2);
}

/** `MidiTakeData::from_legacy_notes`: legacy pitch-reference notes are always a pitch source. */
export function midiTakeFromLegacyNotes(
    notes: MidiNoteEvent[],
    fillGaps: boolean,
    name: string,
): MidiTakeData {
    const lengthSec = notes.reduce((acc, n) => fmax(acc, n.end_sec), 0);
    const preview = MANUAL_DEFAULTS.MidiPreviewSettings() as MidiPreviewSettings;
    return {
        pitch_source: {
            enabled: true,
            options: { ...defaultPitchSourceOptions(), fill_gaps: fillGaps },
        },
        pitch_target: "Own",
        legacy_role: null,
        legacy_pitch_reference: null,
        notes,
        expression: [],
        length_sec: lengthSec,
        source_bpm: 0,
        ticks_per_beat: 0,
        pitch_bend_ranges: defaultPitchBendRanges(),
        tempo_map: [],
        time_signatures: [],
        key_signatures: [],
        name,
        source_path: "",
        content_hash: "",
        preview: { ...preview, enabled: false },
    };
}

/** `has_pitch_source`. */
export function midiHasPitchSource(data: MidiTakeData): boolean {
    return data.pitch_source.enabled;
}

/** `pitch_reference`: the other clip the pitch line comes from, if any. */
export function midiPitchReference(data: MidiTakeData): PitchSourceTarget | null {
    if (!data.pitch_source.enabled) return null;
    return data.pitch_target === "Own" ? null : data.pitch_target;
}

/** `effective_length_sec`: max(explicit length, last note end, last event, 0), capped at 24 h. */
export function midiEffectiveLengthSec(data: MidiTakeData): number {
    const explicit = Number.isFinite(data.length_sec) ? data.length_sec : 0;
    const lastNoteEnd = data.notes
        .map((n) => n.end_sec)
        .filter(Number.isFinite)
        .reduce((acc, v) => fmax(acc, v), 0);
    const lastExpression = data.expression
        .map((e) => e.time_sec)
        .filter(Number.isFinite)
        .reduce((acc, v) => fmax(acc, v), 0);
    return clamp(fmax(fmax(explicit, lastNoteEnd), lastExpression), 0, MIDI_TAKE_MAX_SEC);
}

function pitchBendOf(kind: MidiExpressionKind): { channel: number; value: number } | null {
    return typeof kind === "object" && kind.variant === "PitchBend"
        ? { channel: kind.channel, value: kind.value }
        : null;
}

/** Semitone bend of a raw pitch-bend value: `(value as f32 / 8192.0 * range).clamp(-96, 96)`. */
function bendSemitones(value: number, range: number): number {
    return clamp(f32(f32(value / 8192) * range), -96, 96);
}

/** `baked_notes`: pitch bend baked into single-pitch note pieces. */
export function midiBakedNotes(data: MidiTakeData): MidiNoteEvent[] {
    if (!data.expression.some((e) => pitchBendOf(e.kind) !== null)) {
        return data.notes.map((n) => ({ ...n }));
    }
    const out: MidiNoteEvent[] = [];
    for (const note of data.notes) {
        const channel = Math.min(note.channel, 15);
        const range = data.pitch_bend_ranges[channel];
        const points: Array<[number, number]> = [];
        for (const event of data.expression) {
            const bend = pitchBendOf(event.kind);
            if (
                bend &&
                bend.channel === channel &&
                event.time_sec <= note.end_sec &&
                event.time_sec > note.start_sec
            ) {
                points.push([event.time_sec, bendSemitones(bend.value, range)]);
            }
        }
        points.sort((a, b) => totalCmp(a[0], b[0]));
        let cursor = note.start_sec;
        let bend = 0;
        for (const event of data.expression) {
            const pb = pitchBendOf(event.kind);
            if (event.time_sec <= note.start_sec && pb && pb.channel === channel) {
                bend = bendSemitones(pb.value, range);
            }
        }
        const piece = (start: number, end: number, semis: number): MidiNoteEvent => ({
            start_sec: start,
            end_sec: end,
            note: clamp(f32(note.note + semis), 0, 127),
            velocity: note.velocity,
            channel,
            muted: note.muted,
            release_velocity: note.release_velocity,
        });
        for (const [time, nextBend] of points) {
            if (time > cursor + 1e-9) out.push(piece(cursor, time, bend));
            cursor = time;
            bend = nextBend;
        }
        if (note.end_sec > cursor + 1e-9) out.push(piece(cursor, note.end_sec, bend));
    }
    out.sort((a, b) => totalCmp(a.start_sec, b.start_sec));
    return out;
}

/** `legacy_mirror_notes`: only a pitch source mirrors notes. */
export function midiLegacyMirrorNotes(data: MidiTakeData): MidiNoteEvent[] | null {
    return midiHasPitchSource(data) ? midiBakedNotes(data) : null;
}

/** `migrate_legacy_pitch_source`: folds `role` / `pitch_reference` into `pitch_source`. */
function migrateLegacyPitchSource(data: MidiTakeData): void {
    const legacyRole = data.legacy_role;
    const legacy = data.legacy_pitch_reference;
    data.legacy_role = null;
    data.legacy_pitch_reference = null;
    if (data.pitch_source.enabled) return;
    if (legacyRole !== "PitchReference") return;
    const flatten = legacy?.flatten ?? "Highest";
    const options: PitchSourceOptions = {
        channels:
            typeof flatten === "object" && flatten.variant === "Channel"
                ? 1 << Math.min(flatten.value, 15)
                : 0xffff,
        flatten: flatten === "Lowest" ? "Lowest" : "Highest",
        fill_gaps: legacy?.fill_gaps ?? false,
    };
    data.pitch_source = { enabled: true, options };
}

function expressionValid(kind: MidiExpressionKind): boolean {
    if (typeof kind === "string") return true;
    switch (kind.variant) {
        case "PitchBend":
            return kind.channel < 16 && kind.value >= -8192 && kind.value <= 8191;
        case "ControlChange":
            return kind.channel < 16 && kind.controller <= 127 && kind.value <= 127;
        case "ProgramChange":
            return kind.channel < 16 && kind.program <= 127;
        case "ChannelAftertouch":
            return kind.channel < 16 && kind.value <= 127;
        case "PolyAftertouch":
            return kind.channel < 16 && kind.key <= 127 && kind.value <= 127;
        default:
            return true;
    }
}

/**
 * `normalize`: valid, stably sorted content; one-time legacy pitch-source migration.
 * `pitch_target` survives a disabled source, so switching it back on keeps the reference.
 */
export function midiNormalize(data: MidiTakeData): void {
    migrateLegacyPitchSource(data);
    data.notes = data.notes.filter(
        (n) =>
            Number.isFinite(n.start_sec) &&
            Number.isFinite(n.end_sec) &&
            n.start_sec >= 0 &&
            n.end_sec > n.start_sec &&
            Number.isFinite(n.note) &&
            n.note >= 0 &&
            n.note <= 127 &&
            n.channel < 16 &&
            n.velocity <= 127,
    );
    for (const note of data.notes) note.end_sec = fmax(note.end_sec, note.start_sec + 1e-6);
    data.notes.sort(
        (a, b) =>
            totalCmp(a.start_sec, b.start_sec) || totalCmp(a.note, b.note) || a.channel - b.channel,
    );
    data.expression = data.expression.filter(
        (e) =>
            Number.isFinite(e.time_sec) &&
            e.time_sec >= 0 &&
            e.time_sec <= MIDI_TAKE_MAX_SEC &&
            expressionValid(e.kind),
    );
    data.expression.sort((a, b) => totalCmp(a.time_sec, b.time_sec));
    data.length_sec = midiEffectiveLengthSec(data);
    data.pitch_bend_ranges = data.pitch_bend_ranges.map((r) =>
        !Number.isFinite(r) || r <= 0 || r > 96 ? 2 : r,
    );
    if (!Number.isFinite(data.source_bpm) || data.source_bpm <= 0) data.source_bpm = 0;
    if (data.name.length === 0) data.name = "MIDI";
}

const utf8 = new TextEncoder();

/**
 * `refresh_hash`: BLAKE3 of the canonical JSON of the content (`serde_json::json!` of notes,
 * expression, length, tempo, time and key signatures; sorted keys, f32 widened to f64).
 */
export function midiRefreshHash(data: MidiTakeData): void {
    const list = (type: string, items: unknown[]) => items.map((item) => encode(type, item));
    const canonical = ser.map([
        ["notes", list("MidiNoteEvent", data.notes)],
        ["expression", list("MidiExpressionEvent", data.expression)],
        ["length_sec", ser.f64(data.length_sec)],
        ["source_bpm", ser.f64(data.source_bpm)],
        ["ticks_per_beat", ser.int(data.ticks_per_beat)],
        ["tempo_map", list("MidiTempoEvent", data.tempo_map)],
        ["time_signatures", list("MidiTimeSignatureEvent", data.time_signatures)],
        ["key_signatures", list("MidiKeySignatureEvent", data.key_signatures)],
    ]);
    data.content_hash = blake3Hex(utf8.encode(toJsonText(canonical, { asValue: true })));
}

/** `MidiTakeData::default`: an empty take named "MIDI", not a pitch source. */
export function defaultMidiTake(): MidiTakeData {
    return {
        pitch_source: { enabled: false, options: defaultPitchSourceOptions() },
        pitch_target: "Own",
        legacy_role: null,
        legacy_pitch_reference: null,
        notes: [],
        expression: [],
        length_sec: 0,
        source_bpm: 0,
        ticks_per_beat: 0,
        pitch_bend_ranges: defaultPitchBendRanges(),
        tempo_map: [],
        time_signatures: [],
        key_signatures: [],
        name: "MIDI",
        source_path: "",
        content_hash: "",
        preview: MANUAL_DEFAULTS.MidiPreviewSettings() as MidiPreviewSettings,
    };
}

/** Every time of the take: notes (start and end), expression, tempo, meter and key events. */
function eachTime(data: MidiTakeData, f: (t: number) => number): void {
    for (const note of data.notes) {
        note.start_sec = f(note.start_sec);
        note.end_sec = f(note.end_sec);
    }
    for (const list of [data.expression, data.tempo_map, data.time_signatures, data.key_signatures])
        for (const event of list) event.time_sec = f(event.time_sec);
}

/** `scale_time`: every time and the length times `factor` (finite and positive only). */
export function midiScaleTime(data: MidiTakeData, factor: number): void {
    if (!Number.isFinite(factor) || factor <= 0) return;
    eachTime(data, (t) => t * factor);
    data.length_sec *= factor;
    midiRefreshHash(data);
}

/** `trim_leading_silence`: everything moved back by the first note or expression time. */
export function midiTrimLeadingSilence(data: MidiTakeData): void {
    const first = [
        ...data.notes.map((n) => n.start_sec),
        ...data.expression.map((e) => e.time_sec),
    ].reduce((acc, t) => fmin(acc, t), Infinity);
    if (!Number.isFinite(first)) return;
    eachTime(data, (t) => fmax(t - first, 0));
    data.length_sec = fmax(data.length_sec - first, 0);
    midiRefreshHash(data);
}

/** `merge_from`: another take's notes and expression, shifted by `offsetSec`. */
export function midiMergeFrom(data: MidiTakeData, other: MidiTakeData, offsetSec: number): void {
    // Tempo map, signatures, PPQ and source BPM are file-global: the first track merged into an
    // empty take owns them, later tracks must not overwrite them.
    if (
        data.notes.length === 0 &&
        data.expression.length === 0 &&
        data.source_bpm <= 0 &&
        data.ticks_per_beat === 0 &&
        data.tempo_map.length === 0 &&
        data.time_signatures.length === 0 &&
        data.key_signatures.length === 0
    ) {
        data.source_bpm = other.source_bpm;
        data.ticks_per_beat = other.ticks_per_beat;
        data.pitch_bend_ranges = [...other.pitch_bend_ranges];
        data.tempo_map = structuredClone(other.tempo_map);
        data.time_signatures = structuredClone(other.time_signatures);
        data.key_signatures = structuredClone(other.key_signatures);
    }
    for (const note of other.notes)
        data.notes.push({
            ...note,
            start_sec: note.start_sec + offsetSec,
            end_sec: note.end_sec + offsetSec,
        });
    for (const event of other.expression)
        data.expression.push({ ...structuredClone(event), time_sec: event.time_sec + offsetSec });
    data.length_sec = fmax(data.length_sec, midiEffectiveLengthSec(other) + offsetSec);
    midiNormalize(data);
    midiRefreshHash(data);
}
