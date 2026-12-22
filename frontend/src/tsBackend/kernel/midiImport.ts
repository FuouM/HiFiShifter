/**
 * Port of `midi_import.rs` `parse_midi_data`: a standard MIDI file into per-track info, legacy
 * pitch notes (bend baked in, split on every bend) and full MIDI take data (nominal notes plus
 * expression events). The SMF reading itself is `smf.ts`.
 */

import { typeDefault } from "../serde/codec.ts";
import type {
    MidiExpressionEvent,
    MidiKeySignatureEvent,
    MidiNoteEvent,
    MidiTakeData,
    MidiTempoEvent,
    MidiTimeSignatureEvent,
} from "../serde/kernelSchema.gen.ts";
import { rustTrim, utf8Lossy } from "./interchange/rustText.ts";
import { midiEffectiveLengthSec, midiNormalize, midiRefreshHash } from "./midiTake.ts";
import { clamp, f32, fmax, partialCmp, totalCmp } from "./numeric.ts";
import { isMidiError, parseSmf, type MetaMessage, type Smf } from "./smf.ts";
import type { Result } from "./takes.ts";

const MAX_MIDI_BYTES = 64 * 1024 * 1024;
const MAX_TRACKS = 256;
const MAX_EVENTS = 1_000_000;
const MAX_NOTES_PER_TRACK = 200_000;

/** `MidiTrackInfo`. */
export interface MidiTrackInfo {
    index: number;
    name: string;
    note_count: number;
    min_note: number;
    max_note: number;
    channel_mask: number;
    has_pitch_bend: boolean;
    has_cc: boolean;
    has_sysex: boolean;
    program: number | null;
    length_sec: number;
    tempo_event_count: number;
    time_signature_count: number;
    key_signature_count: number;
}

/** `MidiParseResult`. */
export interface MidiParseResult {
    tracks: MidiTrackInfo[];
    track_notes: MidiNoteEvent[][];
    track_data: MidiTakeData[];
    initial_bpm: number;
    has_tempo: boolean;
    /** `(abs_tick, microseconds per beat)`. */
    tempo_events: [number, number][];
    /** `(abs_tick, numerator, denominator)`. */
    time_signature_events: [number, number, number][];
    /** `(abs_tick, sharps / flats, minor)`. */
    key_signature_events: [number, number, boolean][];
    ticks_per_beat: number;
    is_smpte: boolean;
}

/** `tick_to_sec`. */
export function tickToSec(
    tick: number,
    tpb: number,
    tempo: readonly [number, number][],
    smpte: boolean,
): number {
    if (smpte) return tick / tpb;
    let sec = 0;
    let lastTick = 0;
    let current = 500_000;
    for (const [tempoTick, us] of tempo) {
        if (tempoTick >= tick) break;
        sec += (Math.max(0, tempoTick - lastTick) / tpb) * (current / 1_000_000);
        lastTick = tempoTick;
        current = us;
    }
    return sec + (Math.max(0, tick - lastTick) / tpb) * (current / 1_000_000);
}

const pbSemitones = (raw: number, range: number) => f32(f32(f32(raw - 8192) / 8192) * range);
/** `f32::clamp(0, 127)` of the bent note, as `u8` casts read it later. */
const bent = (key: number, pb: number, range: number) =>
    clamp(f32(key + pbSemitones(pb, range)), 0, 127);

const note = (
    start_sec: number,
    end_sec: number,
    n: number,
    velocity: number,
    channel: number,
    release_velocity = 0,
): MidiNoteEvent => ({
    start_sec,
    end_sec,
    note: n,
    velocity,
    channel,
    muted: false,
    release_velocity,
});

/** The legacy pitch notes of one track, and its name and end (the first pass of `parse_midi_data`). */
function legacyTrack(
    smf: Smf,
    index: number,
    toSec: (tick: number) => number,
): { name: string; notes: MidiNoteEvent[]; endSec: number } {
    let name = "";
    const notes: MidiNoteEvent[] = [];
    const active: ([number, number, number] | null)[] = Array(128).fill(null);
    const pb = Array<number>(16).fill(8192);
    const range = Array<number>(16).fill(2);
    const rpnMsb = Array<number>(16).fill(0x7f);
    const rpnLsb = Array<number>(16).fill(0x7f);
    const pendingCents: (number | null)[] = Array(16).fill(null);
    let tick = 0;
    const close = (key: number, end: number) => {
        const open = active[key];
        active[key] = null;
        if (open === null) return;
        const [start, vel, ch] = open;
        notes.push(note(start, end, bent(key, pb[ch], range[ch]), vel, ch));
    };
    for (const event of smf.tracks[index]) {
        tick += event.delta;
        const kind = event.kind;
        if (kind.type === "Meta") {
            if (kind.meta.type === "TrackName" && name.length === 0)
                name = utf8Lossy(kind.meta.data);
            continue;
        }
        if (kind.type !== "Midi") continue;
        const ch = kind.channel;
        const m = kind.message;
        if (m.type === "NoteOn") {
            const now = toSec(tick);
            close(m.key, now);
            if (m.vel !== 0) active[m.key] = [now, m.vel, ch];
        } else if (m.type === "NoteOff") {
            if (active[m.key] !== null) close(m.key, toSec(tick));
        } else if (m.type === "PitchBend") {
            const now = toSec(tick);
            // `split_active_notes_on_channel`: close every sounding note of the channel.
            for (let key = 0; key < 128; key++) {
                const open = active[key];
                if (open === null || open[2] !== ch || !(open[0] < now)) continue;
                notes.push(note(open[0], now, bent(key, pb[ch], range[ch]), open[1], open[2]));
                active[key] = [now, open[1], open[2]];
            }
            pb[ch] = m.bend;
        } else if (m.type === "Controller") {
            const val = m.value;
            if (m.controller === 101) rpnMsb[ch] = val;
            else if (m.controller === 100) rpnLsb[ch] = val;
            else if (m.controller === 6) {
                if (rpnMsb[ch] === 0 && rpnLsb[ch] === 0) {
                    range[ch] = fmax(f32(val + f32((pendingCents[ch] ?? 0) / 100)), 0);
                    pendingCents[ch] = null;
                }
            } else if (m.controller === 38 && rpnMsb[ch] === 0 && rpnLsb[ch] === 0) {
                pendingCents[ch] = val;
                range[ch] = fmax(f32(Math.trunc(range[ch]) + f32(val / 100)), 0);
            }
        }
    }
    const endSec = toSec(tick);
    for (let key = 0; key < 128; key++) {
        const open = active[key];
        if (open !== null)
            notes.push(
                note(open[0], endSec, bent(key, pb[open[2]], range[open[2]]), open[1], open[2]),
            );
    }
    notes.sort((a, b) => partialCmp(a.start_sec, b.start_sec));
    return { name, notes, endSec };
}

/** `meta_to_expression`. */
function metaToExpression(meta: MetaMessage): [number, number[]] | null {
    const codes: Partial<Record<MetaMessage["type"], number>> = {
        Text: 0x01,
        Copyright: 0x02,
        InstrumentName: 0x04,
        Lyric: 0x05,
        Marker: 0x06,
        CuePoint: 0x07,
        ProgramName: 0x08,
        DeviceName: 0x09,
        SequencerSpecific: 0x7f,
    };
    if (meta.type === "MidiChannel") return [0x20, [meta.value]];
    if (meta.type === "MidiPort") return [0x21, [meta.value]];
    if (meta.type === "Unknown") return [meta.kind, [...meta.data]];
    const code = codes[meta.type];
    return code !== undefined && "data" in meta ? [code, [...meta.data]] : null;
}

/** `build_track_data` for one track. */
function trackData(
    smf: Smf,
    index: number,
    toSec: (tick: number) => number,
    shared: Pick<
        MidiTakeData,
        "tempo_map" | "time_signatures" | "key_signatures" | "source_bpm" | "ticks_per_beat"
    >,
): MidiTakeData {
    let name = `MIDI ${index + 1}`;
    const notes: MidiNoteEvent[] = [];
    // One stack per (channel, key): on overlap, NoteOff closes the earliest note.
    const active: [number, number][][] = Array.from({ length: 16 * 128 }, () => []);
    const expression: MidiExpressionEvent[] = [];
    const ranges = Array<number>(16).fill(2);
    const rpnMsb = Array<number>(16).fill(0x7f);
    const rpnLsb = Array<number>(16).fill(0x7f);
    const pendingCents = Array<number>(16).fill(0);
    let tick = 0;
    let lastTick = 0;
    for (const event of smf.tracks[index]) {
        tick += event.delta;
        lastTick = Math.max(lastTick, tick);
        const now = toSec(tick);
        const kind = event.kind;
        if (kind.type === "Meta") {
            const meta = kind.meta;
            if (meta.type === "TrackName") {
                const decoded = rustTrim(utf8Lossy(meta.data));
                if (decoded.length > 0) name = decoded;
            } else if (
                !["Tempo", "TimeSignature", "KeySignature", "EndOfTrack"].includes(meta.type)
            ) {
                const exp = metaToExpression(meta);
                if (exp !== null)
                    expression.push({
                        time_sec: now,
                        kind: { variant: "Meta", kind: exp[0], data: exp[1] },
                    });
            }
            continue;
        }
        if (kind.type === "SysEx") {
            expression.push({ time_sec: now, kind: { variant: "SysEx", data: [...kind.data] } });
            continue;
        }
        if (kind.type === "Escape") {
            expression.push({
                time_sec: now,
                kind: { variant: "SysEx", data: [0xf7, ...kind.data] },
            });
            continue;
        }
        const ch = kind.channel;
        const m = kind.message;
        const push = (k: MidiExpressionEvent["kind"]) =>
            expression.push({ time_sec: now, kind: k });
        switch (m.type) {
            case "NoteOn":
            case "NoteOff": {
                const slot = active[ch * 128 + m.key];
                if (m.type === "NoteOn" && m.vel !== 0) {
                    slot.push([now, m.vel]);
                    break;
                }
                const open = slot.shift();
                if (open !== undefined)
                    notes.push(
                        note(open[0], now, m.key, open[1], ch, m.type === "NoteOff" ? m.vel : 0),
                    );
                break;
            }
            case "PitchBend":
                push({
                    variant: "PitchBend",
                    channel: ch,
                    value: clamp(m.bend - 8192, -8192, 8191),
                });
                break;
            case "Controller": {
                const val = m.value;
                push({
                    variant: "ControlChange",
                    channel: ch,
                    controller: m.controller,
                    value: val,
                });
                if (m.controller === 101) rpnMsb[ch] = val;
                else if (m.controller === 100) rpnLsb[ch] = val;
                else if (m.controller === 6 && rpnMsb[ch] === 0 && rpnLsb[ch] === 0) {
                    ranges[ch] = clamp(f32(val + pendingCents[ch]), 0, 96);
                    pendingCents[ch] = 0;
                } else if (m.controller === 38 && rpnMsb[ch] === 0 && rpnLsb[ch] === 0)
                    pendingCents[ch] = f32(val / 100);
                break;
            }
            case "ProgramChange":
                push({ variant: "ProgramChange", channel: ch, program: m.program });
                break;
            case "ChannelAftertouch":
                push({ variant: "ChannelAftertouch", channel: ch, value: m.vel });
                break;
            case "Aftertouch":
                push({ variant: "PolyAftertouch", channel: ch, key: m.key, value: m.vel });
                break;
        }
    }
    const endSec = toSec(lastTick);
    active.forEach((stack, slot) => {
        for (const [start, vel] of stack)
            notes.push(note(start, fmax(endSec, start), slot % 128, vel, Math.floor(slot / 128)));
    });
    notes.sort((a, b) => totalCmp(a.start_sec, b.start_sec));
    const data: MidiTakeData = {
        pitch_source: typeDefault("PitchSourceState") as MidiTakeData["pitch_source"],
        pitch_target: typeDefault("PitchSourceTarget") as MidiTakeData["pitch_target"],
        preview: typeDefault("MidiPreviewSettings") as MidiTakeData["preview"],
        legacy_role: null,
        legacy_pitch_reference: null,
        notes,
        expression,
        length_sec: fmax(endSec, 0),
        pitch_bend_ranges: ranges,
        tempo_map: shared.tempo_map.map((e) => ({ ...e })),
        time_signatures: shared.time_signatures.map((e) => ({ ...e })),
        key_signatures: shared.key_signatures.map((e) => ({ ...e })),
        source_bpm: shared.source_bpm,
        ticks_per_beat: shared.ticks_per_beat,
        name,
        source_path: "",
        content_hash: "",
    };
    midiNormalize(data);
    midiRefreshHash(data);
    return data;
}

/** `parse_midi_bytes` / `parse_midi_data`. `fallbackBpm` is used when the file has no tempo. */
export function parseMidiBytes(
    bytes: Uint8Array,
    fallbackBpm: number | null,
): Result<MidiParseResult> {
    if (bytes.length > MAX_MIDI_BYTES) return { ok: false, error: "midi_too_large" };
    let smf: Smf;
    try {
        smf = parseSmf(bytes);
    } catch (e) {
        if (!isMidiError(e)) throw e;
        return { ok: false, error: `midi_parse_error: ${e.message}` };
    }
    if (smf.tracks.length > MAX_TRACKS) return { ok: false, error: "midi_track_budget_exceeded" };
    if (smf.tracks.reduce((n, t) => n + t.length, 0) > MAX_EVENTS)
        return { ok: false, error: "midi_event_budget_exceeded" };

    const isSmpte = smf.timing.type === "Timecode";
    const tpb =
        smf.timing.type === "Metrical"
            ? smf.timing.ticksPerBeat
            : (smf.timing.fps === 29 ? 29.97 : smf.timing.fps) * smf.timing.subframe;

    const tempo: [number, number][] = [];
    const timeSigs: [number, number, number][] = [];
    const keySigs: [number, number, boolean][] = [];
    for (const track of smf.tracks) {
        let tick = 0;
        for (const event of track) {
            tick += event.delta;
            if (event.kind.type === "Meta" && event.kind.meta.type === "Tempo")
                tempo.push([tick, event.kind.meta.microsPerBeat]);
        }
    }
    for (const track of smf.tracks) {
        let tick = 0;
        for (const event of track) {
            tick += event.delta;
            if (event.kind.type !== "Meta") continue;
            const meta = event.kind.meta;
            if (meta.type === "TimeSignature") {
                const pow = meta.denominatorPow2;
                const den = pow <= 5 ? 2 ** pow : 4;
                timeSigs.push([tick, meta.numerator, den]);
            } else if (meta.type === "KeySignature")
                keySigs.push([tick, meta.sharpsFlats, meta.minor]);
        }
    }
    timeSigs.sort((a, b) => a[0] - b[0]);
    keySigs.sort((a, b) => a[0] - b[0]);
    const hasTempo = tempo.length > 0;
    if (!hasTempo) {
        const us =
            fallbackBpm !== null && fallbackBpm > 0 && Number.isFinite(fallbackBpm)
                ? 60_000_000 / fallbackBpm
                : 500_000;
        tempo.push([0, us]);
    }
    tempo.sort((a, b) => a[0] - b[0]);
    const firstUs = tempo[0][1];
    const initialBpm = firstUs > 0 && Number.isFinite(firstUs) ? 60_000_000 / firstUs : 120;
    const toSec = (tick: number) => tickToSec(tick, tpb, tempo, isSmpte);

    const tracks: MidiTrackInfo[] = [];
    const trackNotes: MidiNoteEvent[][] = [];
    for (let i = 0; i < smf.tracks.length; i++) {
        const { name, notes, endSec } = legacyTrack(smf, i, toSec);
        if (notes.length > MAX_NOTES_PER_TRACK)
            return { ok: false, error: "midi_note_budget_exceeded" };
        let [min, max] = notes.length === 0 ? [0, 0] : [127, 0];
        for (const n of notes) [min, max] = [Math.min(min, n.note), Math.max(max, n.note)];
        tracks.push({
            index: i,
            name,
            note_count: notes.length,
            min_note: Math.trunc(min),
            max_note: Math.trunc(max),
            channel_mask: 0,
            has_pitch_bend: false,
            has_cc: false,
            has_sysex: false,
            program: null,
            length_sec: fmax(endSec, 0),
            tempo_event_count: 0,
            time_signature_count: 0,
            key_signature_count: 0,
        });
        trackNotes.push(notes);
    }

    const shared = {
        tempo_map: tempo
            .filter(([, us]) => us > 0 && Number.isFinite(us))
            .map(([tick, us]): MidiTempoEvent => ({
                time_sec: toSec(tick),
                bpm: clamp(60_000_000 / us, 10, 960),
            })),
        time_signatures: timeSigs.map(([tick, numerator, denominator]): MidiTimeSignatureEvent => ({
            time_sec: toSec(tick),
            numerator,
            denominator,
        })),
        key_signatures: keySigs.map(([tick, sharps_flats, minor]): MidiKeySignatureEvent => ({
            time_sec: toSec(tick),
            sharps_flats,
            minor,
        })),
        source_bpm: initialBpm,
        ticks_per_beat: isSmpte ? 0 : Math.min(65535, Math.round(tpb)),
    };
    const trackData_ = smf.tracks.map((_, i) => trackData(smf, i, toSec, shared));
    tracks.forEach((info, i) => {
        const data = trackData_[i];
        info.channel_mask = data.notes.reduce(
            (mask, n) => mask | (1 << Math.min(n.channel, 15)),
            0,
        );
        info.has_pitch_bend = data.expression.some((e) => e.kind.variant === "PitchBend");
        info.has_cc = data.expression.some((e) => e.kind.variant === "ControlChange");
        info.has_sysex = data.expression.some((e) => e.kind.variant === "SysEx");
        const program = data.expression.find((e) => e.kind.variant === "ProgramChange");
        info.program =
            program !== undefined && program.kind.variant === "ProgramChange"
                ? program.kind.program
                : null;
        info.length_sec = midiEffectiveLengthSec(data);
        info.tempo_event_count = data.tempo_map.length;
        info.time_signature_count = data.time_signatures.length;
        info.key_signature_count = data.key_signatures.length;
    });
    return {
        ok: true,
        value: {
            tracks,
            track_notes: trackNotes,
            track_data: trackData_,
            initial_bpm: initialBpm,
            has_tempo: hasTempo,
            tempo_events: tempo,
            time_signature_events: timeSigs,
            key_signature_events: keySigs,
            ticks_per_beat: tpb,
            is_smpte: isSmpte,
        },
    };
}
