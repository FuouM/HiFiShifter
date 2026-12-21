/**
 * Port of the `midi_import.rs` helpers the MIDI-as-clip import uses: the tempo map built from a
 * file's tempo, meter and key events (`build_tempo_map_points_from_midi`), the split of a track's
 * notes into non-overlapping groups, and `Clip::set_pitch_reference_notes`.
 */

import type { Clip, MidiNoteEvent, TempoPointData } from "../serde/kernelSchema.gen.ts";
import { syncTakeFromFlat } from "./clip.ts";
import { setTakeMidiTake } from "./midiEdit.ts";
import { tickToSec, type MidiParseResult } from "./midiImport.ts";
import { midiTakeFromLegacyNotes } from "./midiTake.ts";
import { clamp, fmax, partialCmp } from "./numeric.ts";
import { applyTakeToClip } from "./take.ts";

const KEYS_BY_SHARPS: Record<number, string> = {
    0: "C",
    1: "G",
    2: "D",
    3: "A",
    4: "E",
    5: "B",
    6: "Gb",
    7: "Db",
    [-1]: "F",
    [-2]: "Bb",
    [-3]: "Eb",
    [-4]: "Ab",
    [-5]: "Db",
    [-6]: "Gb",
    [-7]: "B",
};

/** `key_signature_to_scale_key`: sharps (positive) or flats (negative) to a scale key. */
export function keySignatureToScaleKey(sf: number): string | null {
    return KEYS_BY_SHARPS[sf] ?? null;
}

/** A denominator the timeline accepts (a power of two up to 32), else 4. */
const validDenominator = (den: number) => ([1, 2, 4, 8, 16, 32].includes(den) ? den : 4);

interface TempoEvent {
    sec: number;
    bpm: number | null;
    numerator: number | null;
    denominator: number | null;
    scaleKey: string | null;
}

/**
 * `build_tempo_map_points_from_midi`: the chosen event kinds as change points in seconds,
 * merged when within 1 µs, each inheriting what it does not set, starting with a point at 0
 * (the fallbacks when the file has none). `null` when the file has none of the chosen events.
 */
export function buildTempoMapPointsFromMidi(
    result: MidiParseResult,
    importTempo: boolean,
    importTimeSignature: boolean,
    importKeySignature: boolean,
    fallbackBpm: number,
    fallbackBeatsPerBar: number,
    fallbackDenominator: number,
): TempoPointData[] | null {
    const toSec = (tick: number) =>
        tickToSec(tick, result.ticks_per_beat, result.tempo_events, result.is_smpte);
    const blank = { bpm: null, numerator: null, denominator: null, scaleKey: null };
    const events: TempoEvent[] = [];
    if (importTempo)
        for (const [tick, us] of result.tempo_events)
            if (us > 0 && Number.isFinite(us))
                events.push({ ...blank, sec: toSec(tick), bpm: clamp(60_000_000 / us, 10, 960) });
    if (importTimeSignature)
        for (const [tick, num, den] of result.time_signature_events)
            events.push({
                ...blank,
                sec: toSec(tick),
                numerator: clamp(num, 1, 32),
                denominator: validDenominator(den),
            });
    if (importKeySignature)
        for (const [tick, sf] of result.key_signature_events) {
            const key = keySignatureToScaleKey(sf);
            if (key !== null) events.push({ ...blank, sec: toSec(tick), scaleKey: key });
        }
    events.sort((a, b) => partialCmp(a.sec, b.sec));

    const merged: TempoEvent[] = [];
    for (const event of events) {
        const sec = fmax(event.sec, 0);
        const last = merged.at(-1);
        if (last !== undefined && Math.abs(last.sec - sec) < 1e-6) {
            last.bpm = event.bpm ?? last.bpm;
            last.numerator = event.numerator ?? last.numerator;
            last.denominator = event.denominator ?? last.denominator;
            last.scaleKey = event.scaleKey ?? last.scaleKey;
            continue;
        }
        // Rust pushes the event as sorted (its time unclamped); only merging compares `sec`.
        merged.push({ ...event });
    }
    if (merged.length === 0) return null;

    const baseBpm = clamp(fallbackBpm, 10, 960);
    const baseNum = clamp(fallbackBeatsPerBar, 1, 32);
    const baseDen = validDenominator(fallbackDenominator);
    let bpm = baseBpm;
    let num = baseNum;
    let den = baseDen;
    const points: TempoPointData[] = merged.map((event, index) => {
        if (event.bpm !== null) bpm = clamp(event.bpm, 10, 960);
        if (event.numerator !== null) num = event.numerator;
        if (event.denominator !== null) den = event.denominator;
        return {
            id: `midi_tp_${index}`,
            position_sec: event.sec,
            bpm,
            numerator: num,
            denominator: den,
            scale:
                event.scaleKey === null ? null : { key: event.scaleKey, name: null, notes: null },
        };
    });
    if (points[0].position_sec > 1e-9)
        points.unshift({
            id: "midi_tp_0",
            position_sec: 0,
            bpm: baseBpm,
            numerator: baseNum,
            denominator: baseDen,
            scale: null,
        });
    return points;
}

/**
 * `split_notes_into_non_overlapping_groups`: by start (higher notes first on a tie), each note
 * into the first group it does not overlap, else a new group.
 */
export function splitNotesIntoNonOverlappingGroups(notes: MidiNoteEvent[]): MidiNoteEvent[][] {
    const sorted = [...notes].sort(
        (a, b) => partialCmp(a.start_sec, b.start_sec) || partialCmp(b.note, a.note),
    );
    const groups: MidiNoteEvent[][] = [];
    const ends: number[] = [];
    for (const note of sorted) {
        const gi = ends.findIndex((end) => note.start_sec >= end - 1e-9);
        if (gi >= 0) {
            groups[gi].push({ ...note });
            ends[gi] = fmax(ends[gi], note.end_sec);
        } else {
            groups.push([{ ...note }]);
            ends.push(note.end_sec);
        }
    }
    return groups;
}

/**
 * `Clip::set_pitch_reference_notes`: the notes as a legacy pitch-reference take (named after
 * the take) in the active or first take, projected onto the clip.
 */
export function setClipPitchReferenceNotes(
    clip: Clip,
    notes: MidiNoteEvent[],
    fillGaps: boolean,
): void {
    if (clip.takes.length === 0) syncTakeFromFlat(clip);
    const takeId = clip.active_take_id ?? clip.takes[0]?.id ?? null;
    const take = clip.takes.find((t) => t.id === takeId);
    if (take === undefined) return;
    setTakeMidiTake(take, midiTakeFromLegacyNotes(notes, fillGaps, take.name));
    applyTakeToClip(structuredClone(take), clip);
}
