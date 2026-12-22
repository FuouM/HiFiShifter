/**
 * Port of `midi_export.rs::build_midi_take_bytes` (a MIDI take as SMF bytes, as `midly` 0.5
 * writes them) and `midi_clipboard.rs` (`selection_to_smf`, `parse_smf_to_take`).
 *
 * The writer reproduces `midly`'s encoding byte for byte: an `MThd` chunk (format, track count,
 * metrical ticks per beat masked to 15 bits), then one `MTrk` chunk per track; MIDI channel
 * messages use running status, SysEx and meta events cancel it.
 */

import { typeDefault } from "../serde/codec.ts";
import type {
    MidiExpressionEvent,
    MidiNoteEvent,
    MidiTakeData,
} from "../serde/kernelSchema.gen.ts";
import { parseMidiBytes } from "./midiImport.ts";
import { midiNormalize } from "./midiTake.ts";
import { clamp, fmax, fmin, partialCmp } from "./numeric.ts";
import type { Result } from "./takes.ts";
import { TempoTickConverter } from "./tempoIntegration.ts";

/** One event of a track before delta encoding. */
export type Ev =
    | { t: "midi"; status: number; data: number[] }
    | { t: "sysex"; data: number[] }
    | { t: "meta"; kind: number; data: number[] };

/** `(tick, priority, event)`: sorted by tick then priority, stably. */
type Timed = [number, number, Ev];

const MAX_SYSEX = 64 * 1024;
/** `u64::MAX` as an f64: `.round() as u64` saturates there. */
const U64_MAX = 2 ** 64;
const utf8 = new TextEncoder();

/** Rust `f64::round`: half away from zero. */
const roundHalfAway = (v: number): number => Math.sign(v) * Math.round(Math.abs(v));

/** `tempo_us_per_beat`: BPM clamped to 10..960 (non-finite is 120), then to the u24 range. */
export function tempoUsPerBeat(bpm: number): number {
    const safe = Number.isFinite(bpm) ? clamp(bpm, 10, 960) : 120;
    return clamp(roundHalfAway(60_000_000 / safe), 1, 16_777_215);
}

/** `denominator_to_midi_pow2`. */
function denominatorPow2(denominator: number): number {
    switch (denominator) {
        case 1:
            return 0;
        case 2:
            return 1;
        case 8:
            return 3;
        case 16:
            return 4;
        case 32:
            return 5;
        default:
            return 2;
    }
}

const midi = (nibble: number, channel: number, data: number[]): Ev => ({
    t: "midi",
    status: (nibble << 4) | (channel & 0x0f),
    data,
});
const tempoMeta = (bpm: number): Ev => {
    const us = tempoUsPerBeat(bpm);
    return { t: "meta", kind: 0x51, data: [(us >> 16) & 0xff, (us >> 8) & 0xff, us & 0xff] };
};

function pushVarlen(out: number[], value: number): void {
    const groups = [21, 14, 7].filter((shift) => value >>> shift !== 0);
    for (const shift of groups) out.push(((value >>> shift) & 0x7f) | 0x80);
    out.push(value & 0x7f);
}

/** One delta-timed event list as `midly` encodes it (running status for channel messages). */
export function encodeTrack(events: readonly (readonly [number, Ev])[]): number[] {
    const out: number[] = [];
    let running: number | null = null;
    for (const [delta, ev] of events) {
        pushVarlen(out, delta);
        if (ev.t === "midi") {
            if (ev.status !== running) out.push(ev.status);
            running = ev.status;
            out.push(...ev.data);
            continue;
        }
        running = null;
        if (ev.t === "sysex") out.push(0xf0);
        else out.push(0xff, ev.kind);
        pushVarlen(out, ev.data.length);
        for (const b of ev.data) out.push(b);
    }
    return out;
}

/** An `Smf` as `midly` writes it: `MThd` (format, track count, ticks per beat), then `MTrk`s. */
export function smfBytes(
    format: number,
    ticksPerBeat: number,
    tracks: readonly number[][],
): Uint8Array {
    const tpb = ticksPerBeat & 0x7fff;
    const out: number[] = [0x4d, 0x54, 0x68, 0x64, 0, 0, 0, 6];
    out.push(
        0,
        format,
        (tracks.length >> 8) & 0xff,
        tracks.length & 0xff,
        (tpb >> 8) & 0xff,
        tpb & 0xff,
    );
    for (const track of tracks) {
        const n = track.length;
        out.push(0x4d, 0x54, 0x72, 0x6b, (n >>> 24) & 0xff, (n >> 16) & 0xff, (n >> 8) & 0xff);
        out.push(n & 0xff);
        for (const b of track) out.push(b);
    }
    return Uint8Array.from(out);
}

/** `build_track`: the track name first among tick-0 priority-1 events, then `EndOfTrack`. */
function buildTrack(name: string, events: Timed[]): number[] {
    events.push([0, 1, { t: "meta", kind: 0x03, data: Array.from(utf8.encode(name)) }]);
    events.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
    const timed: [number, Ev][] = [];
    let previous = 0;
    for (const [tick, , ev] of events) {
        // `saturating_sub`, then capped to a u28 delta.
        timed.push([tick <= previous ? 0 : Math.min(tick - previous, 0x0fff_ffff), ev]);
        previous = tick;
    }
    timed.push([0, { t: "meta", kind: 0x2f, data: [] }]);
    return encodeTrack(timed);
}

/** `build_midi_take_bytes`. */
export function buildMidiTakeBytes(data: MidiTakeData, fallbackBpm: number): Uint8Array {
    const bpm =
        Number.isFinite(data.source_bpm) && data.source_bpm > 0
            ? data.source_bpm
            : Number.isFinite(fallbackBpm) && fallbackBpm > 0
              ? fallbackBpm
              : 120;
    const ticksPerBeat = data.ticks_per_beat > 0 ? data.ticks_per_beat : 480;
    const converter = new TempoTickConverter(
        data.tempo_map
            .filter((p) => Number.isFinite(p.time_sec) && Number.isFinite(p.bpm) && p.bpm > 0)
            .map((p): [number, number] => [p.time_sec, p.bpm]),
        bpm,
        ticksPerBeat,
    );
    const ticks = (sec: number) => Math.min(converter.secToTicks(sec), U64_MAX);

    const conductor: Timed[] = [];
    const hasConductor =
        data.tempo_map.length > 0 ||
        data.time_signatures.length > 0 ||
        data.key_signatures.length > 0;
    if (data.tempo_map.length > 0) {
        for (const point of data.tempo_map) {
            if (!Number.isFinite(point.bpm) || point.bpm <= 0) continue;
            conductor.push([ticks(point.time_sec), 1, tempoMeta(point.bpm)]);
        }
    } else {
        conductor.push([0, 1, tempoMeta(bpm)]);
    }
    for (const sig of data.time_signatures) {
        const numerator = clamp(sig.numerator, 1, 32);
        const meta: Ev = {
            t: "meta",
            kind: 0x58,
            data: [numerator, denominatorPow2(sig.denominator), 24, 8],
        };
        conductor.push([ticks(sig.time_sec), 1, meta]);
    }
    for (const sig of data.key_signatures) {
        const sharps = clamp(sig.sharps_flats, -7, 7) & 0xff;
        const meta: Ev = { t: "meta", kind: 0x59, data: [sharps, sig.minor ? 1 : 0] };
        conductor.push([ticks(sig.time_sec), 1, meta]);
    }

    const music: Timed[] = [];
    for (const note of data.notes) {
        if (note.muted || note.end_sec <= note.start_sec) continue;
        const channel = Math.min(note.channel, 15);
        // `round().clamp(0, 127) as u8`: NaN casts to 0.
        const key = clamp(roundHalfAway(note.note), 0, 127) || 0;
        const vel = Math.min(note.velocity, 127);
        music.push([ticks(note.start_sec), 2, midi(0x9, channel, [key, vel])]);
        const release = Math.min(note.release_velocity, 127);
        music.push([ticks(note.end_sec), 0, midi(0x8, channel, [key, release])]);
    }
    for (const event of data.expression) {
        const tick = ticks(event.time_sec);
        const k = event.kind;
        const ch = "channel" in k ? Math.min(k.channel, 15) : 0;
        switch (k.variant) {
            case "ControlChange":
                music.push([tick, 2, midi(0xb, ch, [k.controller & 0x7f, k.value & 0x7f])]);
                break;
            case "PitchBend": {
                const raw = clamp(k.value + 8192, 0, 16383);
                music.push([tick, 2, midi(0xe, ch, [raw & 0x7f, raw >> 7])]);
                break;
            }
            case "ProgramChange":
                music.push([tick, 2, midi(0xc, ch, [k.program & 0x7f])]);
                break;
            case "ChannelAftertouch":
                music.push([tick, 2, midi(0xd, ch, [k.value & 0x7f])]);
                break;
            case "PolyAftertouch":
                music.push([tick, 2, midi(0xa, ch, [k.key & 0x7f, k.value & 0x7f])]);
                break;
            case "SysEx":
                if (k.data.length <= MAX_SYSEX)
                    music.push([tick, 2, { t: "sysex", data: k.data.slice() }]);
                break;
            case "Meta":
                if (k.data.length <= MAX_SYSEX)
                    music.push([tick, 2, { t: "meta", kind: k.kind, data: k.data.slice() }]);
                break;
            case "Raw":
                break;
        }
    }
    // Without a conductor track the default tempo goes into the only track.
    if (!hasConductor) music.push([0, 1, tempoMeta(bpm)]);

    const tracks: number[][] = [];
    if (hasConductor) tracks.push(buildTrack("Conductor", conductor));
    tracks.push(buildTrack(data.name.trim().length === 0 ? "MIDI" : data.name, music));

    return smfBytes(hasConductor ? 1 : 0, ticksPerBeat, tracks);
}

/** `selection_to_smf`: the selected notes (and expression in their span) moved to time 0. */
export function selectionToSmf(
    data: MidiTakeData,
    indices: number[],
    fallbackBpm: number,
): Result<Uint8Array> {
    const wanted = new Set(indices);
    const notes: MidiNoteEvent[] = data.notes
        .filter((_, index) => wanted.has(index))
        .map((n) => ({ ...n }));
    if (notes.length === 0) return { ok: false, error: "midi_selection_empty" };
    let minStart = notes.reduce((m, n) => fmin(m, n.start_sec), Infinity);
    if (!Number.isFinite(minStart)) minStart = 0;
    for (const note of notes) {
        note.start_sec = fmax(note.start_sec - minStart, 0);
        note.end_sec = fmax(note.end_sec - minStart, note.start_sec + 1e-4);
    }
    const maxEnd = notes.reduce((m, n) => fmax(m, n.end_sec), 0);
    const expression: MidiExpressionEvent[] = data.expression
        .filter((e) => e.time_sec >= minStart && e.time_sec <= minStart + maxEnd)
        .map((e) => ({ time_sec: fmax(e.time_sec - minStart, 0), kind: structuredClone(e.kind) }));
    const take: MidiTakeData = {
        pitch_source: typeDefault("PitchSourceState") as MidiTakeData["pitch_source"],
        pitch_target: typeDefault("PitchSourceTarget") as MidiTakeData["pitch_target"],
        preview: typeDefault("MidiPreviewSettings") as MidiTakeData["preview"],
        legacy_role: null,
        legacy_pitch_reference: null,
        notes,
        expression,
        length_sec: maxEnd,
        source_bpm: data.source_bpm,
        ticks_per_beat: data.ticks_per_beat,
        pitch_bend_ranges: data.pitch_bend_ranges.slice(),
        tempo_map: [],
        time_signatures: [],
        key_signatures: [],
        name: "",
        source_path: "",
        content_hash: "",
    };
    const fallback = data.source_bpm > 0 ? data.source_bpm : fallbackBpm;
    return { ok: true, value: buildMidiTakeBytes(take, fallback) };
}

/** `parse_smf_to_take`: every track's notes and expression merged into one take. */
export function parseSmfToTake(bytes: Uint8Array, fallbackBpm: number): Result<MidiTakeData> {
    const parsed = parseMidiBytes(bytes, fallbackBpm);
    if (!parsed.ok) return parsed;
    const notes: MidiNoteEvent[] = [];
    const expression: MidiExpressionEvent[] = [];
    for (const track of parsed.value.track_data) {
        notes.push(...track.notes);
        expression.push(...track.expression);
    }
    if (notes.length === 0 && expression.length === 0)
        return { ok: false, error: "midi_smf_empty" };
    notes.sort((a, b) => partialCmp(a.start_sec, b.start_sec) || partialCmp(a.note, b.note));
    const take: MidiTakeData = {
        pitch_source: typeDefault("PitchSourceState") as MidiTakeData["pitch_source"],
        pitch_target: typeDefault("PitchSourceTarget") as MidiTakeData["pitch_target"],
        preview: typeDefault("MidiPreviewSettings") as MidiTakeData["preview"],
        legacy_role: null,
        legacy_pitch_reference: null,
        notes,
        expression,
        length_sec: notes.reduce((m, n) => fmax(m, n.end_sec), 0),
        source_bpm: parsed.value.initial_bpm,
        ticks_per_beat: clamp(roundHalfAway(parsed.value.ticks_per_beat), 1, 65_535),
        pitch_bend_ranges: Array.from({ length: 16 }, () => 2),
        tempo_map: [],
        time_signatures: [],
        key_signatures: [],
        name: "",
        source_path: "",
        content_hash: "",
    };
    midiNormalize(take);
    return { ok: true, value: take };
}
