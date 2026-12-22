/**
 * Port of `midi_export.rs::export_pitch_to_midi`: the timeline's pitch curves as an SMF, one
 * track per request entry after a conductor track (tempo map, or the request's fallbacks).
 * Curves split into notes by span and by stable semitones, with per-frame pitch bends.
 *
 * Rust computes the curve maths in f32; every such step is rounded with `f32` here. An audio
 * clip's analysed curve (`compute_clip_pitch_midi` + trim + reverse) is stage F, handed in as
 * `analyse`; without it, or when it fails, the entry falls back to the track's curve.
 */

import type {
    Clip,
    MidiNoteEvent,
    TempoPointData,
    TimelineState,
} from "../serde/kernelSchema.gen.ts";
import { clipSourceMediaDurationSec } from "./clip.ts";
import { encodeTrack, smfBytes, tempoUsPerBeat, type Ev } from "./midiExport.ts";
import { clamp, f32, partialCmp } from "./numeric.ts";
import { ScaleCursor, scaleSegments, transposeMidiByScaleSteps } from "./pitchExport.ts";
import {
    clipLoopCycleSpanSec,
    clipPitchSourceNotes,
    placeNoteOccurrenceFrames,
    writeRanges,
} from "./pitchReference.ts";
import { PROJECT_TICKS_PER_BEAT, TempoTickConverter } from "./tempoIntegration.ts";

/** `MidiExportTrackEntry`. */
export interface MidiExportTrackEntry {
    trackId: string;
    rootTrackId: string;
    name: string;
    startSec: number;
    endSec: number;
    clipId: string | null;
}

/** `MidiExportRequest` (without the output path). */
export interface MidiExportRequest {
    tracks: MidiExportTrackEntry[];
    bpm: number;
    beatsPerBar: number;
    baseScale: string;
}

/** An audio clip's pitch over its timeline span at `framePeriodMs` (stage F). */
export type ClipPitchAnalysis = (clip: Clip, framePeriodMs: number) => Promise<number[] | null>;

const DEFAULT_VELOCITY = 100;
const PITCH_BEND_RANGE_CENTS = 200;
const GM_LEAD_1_SQUARE = 80;
const CHILD_CENTS_PREFIX = "child_pitch_offset_cents@";
const CHILD_DEGREES_PREFIX = "child_pitch_offset_degrees@";
const MAX_NOTE_SPAN_SEMITONES = 1;
const MIN_NOTE_DURATION_MS = 100;
const SMOOTH_WINDOW = 3;
const STABLE_CENTS_THRESHOLD = 10;
const STABILITY_FRAMES = 8;
const EXPORT_FRAME_PERIOD_MS = 5;
const U28_MAX = 0x0fff_ffff;

/** Rust `round` (half away from zero). */
const round = (v: number) => Math.sign(v) * Math.round(Math.abs(v));
/** `as usize` of a float: truncated, saturating at 0, NaN to 0. */
const usize = (v: number) => (Number.isNaN(v) ? 0 : Math.max(Math.trunc(v), 0));

const KEY_SIGNATURES: Record<string, [number, boolean]> = {
    C: [0, false], G: [1, false], D: [2, false], A: [3, false], E: [4, false], B: [5, false],
    "F#": [6, false], "C#": [7, false], F: [-1, false], Bb: [-2, false], Eb: [-3, false],
    Ab: [-4, false], Db: [-5, false], Gb: [-6, false], Cb: [-7, false],
    Am: [0, true], Em: [1, true], Bm: [2, true], "F#m": [3, true], "C#m": [4, true],
    "G#m": [5, true], "D#m": [6, true], "A#m": [7, true], Dm: [-1, true], Gm: [-2, true],
    Cm: [-3, true], Fm: [-4, true], Bbm: [-5, true], Ebm: [-6, true], Abm: [-7, true],
}; // prettier-ignore

/** `scale_to_key_signature`: (sharps or flats, minor); unknown keys are C major. */
export function scaleToKeySignature(baseScale: string): [number, boolean] {
    return Object.hasOwn(KEY_SIGNATURES, baseScale) ? KEY_SIGNATURES[baseScale] : [0, false];
}

const meta = (kind: number, data: number[]): Ev => ({ t: "meta", kind, data });
const midi = (nibble: number, channel: number, data: number[]): Ev => ({
    t: "midi",
    status: (nibble << 4) | (channel & 0x0f),
    data,
});
const tempo = (bpm: number) => {
    const us = tempoUsPerBeat(bpm);
    return meta(0x51, [(us >> 16) & 0xff, (us >> 8) & 0xff, us & 0xff]);
};
const timeSignature = (num: number, pow2: number) => meta(0x58, [clamp(num, 1, 32), pow2, 24, 8]);
const keySignature = ([sf, minor]: [number, boolean]) => meta(0x59, [sf & 0xff, minor ? 1 : 0]);
const trackName = (name: string) => meta(0x03, Array.from(new TextEncoder().encode(name)));
const END_OF_TRACK = meta(0x2f, []);

/** `denominator_to_midi_pow2`. */
function denominatorPow2(denominator: number): number {
    const pow = [1, 2, 4, 8, 16, 32].indexOf(denominator);
    return pow < 0 ? 2 : pow;
}

/** `cents_to_bend_raw`. */
function centsToBendRaw(centsDiff: number): number {
    const raw = round(f32(f32(f32(centsDiff / PITCH_BEND_RANGE_CENTS) * 8192) + 8192));
    return clamp(raw, 0, 16383);
}

/** `smooth_curve`: a moving average of the voiced neighbours; unvoiced frames kept. */
export function smoothCurve(values: readonly number[], window: number): number[] {
    if (values.length === 0 || window <= 1) return values.slice();
    const half = Math.floor(window / 2);
    const n = values.length;
    const out = new Array<number>(n).fill(0);
    for (let i = 0; i < n; i++) {
        let sum = 0;
        let count = 0;
        for (let j = Math.max(i - half, 0); j < Math.min(i + half + 1, n); j++) {
            const v = values[j];
            if (Number.isFinite(v) && v > 0) {
                sum = f32(sum + v);
                count += 1;
            }
        }
        out[i] = values[i] > 0 && count > 0 ? f32(sum / count) : values[i];
    }
    return out;
}

interface Candidate {
    start: number;
    end: number;
    min: number;
    max: number;
}

const voiced = (v: number) => Number.isFinite(v) && v > 0;
/** `|v - round(v)| * 100` in f32. */
const centsOff = (v: number) => f32(Math.abs(f32(v - round(v))) * 100);

/** The candidate notes of a smoothed curve (span, stability and duration rules). */
function noteCandidates(smoothed: readonly number[], fp: number): Candidate[] {
    const n = smoothed.length;
    const out: Candidate[] = [];
    let i = 0;
    while (i < n) {
        const p = smoothed[i];
        if (!voiced(p)) {
            i += 1;
            continue;
        }
        const start = i;
        let min = p;
        let max = p;
        let stableCount = 0;
        let stableSemi: number | null = null;
        i += 1;
        while (i < n) {
            const cur = smoothed[i];
            if (!voiced(cur)) break;
            const newMin = Math.min(min, cur);
            const newMax = Math.max(max, cur);
            if (f32(newMax - newMin) > MAX_NOTE_SPAN_SEMITONES) break;
            const curSemi = round(cur);
            if (centsOff(cur) < STABLE_CENTS_THRESHOLD) {
                const semi = clamp(curSemi, 0, 127);
                if (stableSemi === semi) {
                    stableCount += 1;
                    if (stableCount >= STABILITY_FRAMES) {
                        const base = round(f32(f32(min + max) / 2));
                        if (Math.abs(f32(curSemi - base)) >= 1) {
                            // Stable at a new semitone: back to where it became stable.
                            i = Math.max(i - Math.max(stableCount - 1, 0), 0);
                            break;
                        }
                    }
                } else {
                    stableSemi = semi;
                    stableCount = 1;
                }
            } else {
                stableCount = 0;
                stableSemi = null;
            }
            min = newMin;
            max = newMax;
            i += 1;
        }
        if ((i - start) * fp >= MIN_NOTE_DURATION_MS) out.push({ start, end: i, min, max });
    }
    return out;
}

/** `pitch_curve_to_track_events`: delta-timed events of one curve. */
export function pitchCurveToTrackEvents(
    pitch: readonly number[],
    framePeriodMs: number,
    startSec: number,
    channel: number,
    converter: TempoTickConverter,
): [number, Ev][] {
    if (pitch.length === 0) return [];
    const fp = Math.max(framePeriodMs, 1e-6);
    const smoothed = smoothCurve(pitch, SMOOTH_WINDOW);
    const candidates = noteCandidates(smoothed, fp);

    const events: [number, Ev][] = [[0, midi(0xc, channel, [GM_LEAD_1_SQUARE])]];
    const hasBend = candidates.some(
        (c) =>
            f32(c.max - c.min) > 0.01 ||
            smoothed.slice(c.start, c.end).some((p) => p > 0 && centsOff(p) > 0.5),
    );
    if (hasBend) {
        for (const [ctrl, value] of [
            [101, 0],
            [100, 0],
            [6, 2],
            [38, 0],
        ])
            events.push([0, midi(0xb, channel, [ctrl, value])]);
    }
    const tickAt = (frame: number) => converter.secToTicks(startSec + (frame * fp) / 1000);
    for (const c of candidates) {
        const base = clamp(round(f32(f32(c.min + c.max) / 2)), 0, 127);
        events.push([tickAt(c.start), midi(0x9, channel, [base, DEFAULT_VELOCITY])]);
        events.push([tickAt(c.end), midi(0x8, channel, [base, 0])]);
        if (!hasBend) continue;
        let last: number | null = null;
        for (let fi = c.start; fi < c.end; fi++) {
            const p = smoothed[fi];
            if (!voiced(p)) continue;
            const cents = clamp(
                f32(f32(p - base) * 100),
                -PITCH_BEND_RANGE_CENTS,
                PITCH_BEND_RANGE_CENTS,
            );
            const raw = centsToBendRaw(cents);
            if (last === raw) continue;
            last = raw;
            events.push([tickAt(fi), midi(0xe, channel, [raw & 0x7f, (raw >> 7) & 0x7f])]);
        }
    }
    events.sort((a, b) => a[0] - b[0]);
    let previous = 0;
    return events.map(([tick, ev]) => {
        const delta = Math.min(Math.max(tick - previous, 0), U28_MAX);
        previous = tick;
        return [delta, ev];
    });
}

/** `TimelineState::effective_time_signature_at`: the signature carried up to `index`. */
export function effectiveTimeSignatureAt(
    points: readonly TempoPointData[],
    index: number,
): [number, number] {
    let carry: [number, number] = [4, 4];
    for (const [i, point] of points.entries()) {
        if (point.numerator !== null && point.denominator !== null)
            carry = [clamp(point.numerator, 1, 32), point.denominator];
        if (i >= index) break;
    }
    return carry;
}

/** `make_conductor_track`: tempo, meter and key changes as meta events. */
function conductorTrack(
    tl: TimelineState,
    bpm: number,
    beatsPerBar: number,
    baseScale: string,
): [number, Ev][] {
    const converter = TempoTickConverter.forTimeline(tl, bpm);
    const events: [number, Ev][] = [[0, trackName("Conductor")]];
    let lastTick = 0;
    const push = (tick: number, ev: Ev) => {
        events.push([Math.min(Math.max(tick - lastTick, 0), U28_MAX), ev]);
        lastTick = tick;
    };
    const map = tl.tempo_map;
    if (map === null) {
        push(0, tempo(clamp(bpm, 10, 960)));
        push(0, timeSignature(beatsPerBar, 2));
        push(0, keySignature(scaleToKeySignature(baseScale)));
        events.push([0, END_OF_TRACK]);
        return events;
    }
    // `map[0]` on an empty map panics in Rust.
    if (map.length === 0) throw new Error("index out of bounds: the len is 0 but the index is 0");
    const first = map[0];
    let [prevNum, prevDen] = effectiveTimeSignatureAt(map, 0);
    push(0, tempo(first.bpm));
    push(0, timeSignature(prevNum, denominatorPow2(prevDen)));
    let prevScale: string | null = first.scale?.key ?? null;
    push(0, keySignature(scaleToKeySignature(prevScale ?? baseScale)));
    let prevBpm = first.bpm;
    for (let index = 1; index < map.length; index++) {
        const point = map[index];
        const tick = converter.secToTicks(point.position_sec);
        if (Math.abs(point.bpm - prevBpm) > 1e-9) {
            push(tick, tempo(point.bpm));
            prevBpm = point.bpm;
        }
        const [num, den] = effectiveTimeSignatureAt(map, index);
        if (num !== prevNum || den !== prevDen) {
            push(tick, timeSignature(num, denominatorPow2(den)));
            prevNum = num;
            prevDen = den;
        }
        const key = point.scale?.key ?? null;
        if (key !== prevScale) {
            if (key !== null) push(tick, keySignature(scaleToKeySignature(key)));
            prevScale = key;
        }
    }
    events.push([0, END_OF_TRACK]);
    return events;
}

type PitchRead = { ok: true; pitch: number[]; fp: number } | { ok: false; error: string };

/** `read_pitch_for_track`: the root's line over the entry (sub-tracks with their offsets). */
function readPitchForTrack(tl: TimelineState, entry: MidiExportTrackEntry): PitchRead {
    const params = tl.params_by_root_track[entry.rootTrackId];
    if (params === undefined)
        return { ok: false, error: `no_params_for_root: ${entry.rootTrackId}` };
    const fp = Math.max(params.frame_period_ms, 1e-6);
    const startFrame = usize(Math.floor((entry.startSec * 1000) / fp));
    const endFrame = usize(Math.ceil((entry.endSec * 1000) / fp));
    const frameCount = Math.max(endFrame - startFrame, 0);
    if (frameCount === 0) return { ok: false, error: "empty_range" };
    const pitch: number[] = [];
    for (let i = 0; i < frameCount; i++) {
        const o = params.pitch_orig[startFrame + i] ?? 0;
        const e = params.pitch_edit[startFrame + i] ?? 0;
        pitch.push(e === 0 && o !== 0 ? o : e);
    }
    if (entry.trackId !== entry.rootTrackId) {
        const cents = params.extra_curves[`${CHILD_CENTS_PREFIX}${entry.trackId}`];
        const degrees = params.extra_curves[`${CHILD_DEGREES_PREFIX}${entry.trackId}`];
        const cursor = new ScaleCursor(scaleSegments(tl));
        for (let i = 0; i < frameCount; i++) {
            const frame = startFrame + i;
            const centsOffset = cents?.[frame] ?? 0;
            const degreeOffset = degrees?.[frame] ?? 0;
            if (Math.abs(centsOffset) > 1e-9 || Math.abs(degreeOffset) > 1e-9) {
                const v = pitch[i] + centsOffset / 100;
                const notes = cursor.notesAt((frame * fp) / 1000);
                pitch[i] = f32(transposeMidiByScaleSteps(v, degreeOffset, notes));
            }
        }
    }
    return { ok: true, pitch, fp };
}

/** `place_note_occurrence_in_loop`: the loop placement of a note, or `null`. */
function placeInLoop(clip: Clip, note: MidiNoteEvent, fp: number) {
    const cycle = clipLoopCycleSpanSec(clip);
    if (cycle === null) return null;
    const d = clipSourceMediaDurationSec(clip);
    const revEnd = d !== null && d > 1e-9 ? Math.min(clip.source_end_sec, d) : clip.source_end_sec;
    return placeNoteOccurrenceFrames(
        clip.reversed,
        clip.playback_rate,
        fp,
        clip.source_start_sec,
        revEnd,
        cycle,
        note.start_sec,
        note.end_sec,
    );
}

/** The clip's notes over its timeline span (the MIDI branch of `read_pitch_for_clip`). */
function notesCurve(clip: Clip, notes: readonly MidiNoteEvent[], fp: number): number[] {
    const clipLen = Math.max(clip.length_sec, 0);
    const target = usize(Math.max(round((clipLen * 1000) / fp), 1));
    const curve = new Array<number>(target).fill(0);
    const write = (from: number, to: number, value: number) => {
        for (let f = from; f < to; f++) if (value > curve[f] || curve[f] <= 0) curve[f] = value;
    };
    const pr =
        Number.isFinite(clip.playback_rate) && clip.playback_rate > 0 ? clip.playback_rate : 1;
    let srcEnd = clip.source_end_sec;
    if (!(srcEnd > 0)) {
        const ends = notes.map((n) => n.end_sec);
        const maxEnd =
            ends.length === 0 ? clipLen : ends.reduce((a, b) => (partialCmp(b, a) >= 0 ? b : a));
        srcEnd = Math.max(maxEnd, clipLen);
    }
    const srcStart =
        !clip.loop_enabled && clip.reversed ? srcEnd - clipLen * pr : clip.source_start_sec;
    const srcTotal = srcEnd - srcStart;
    for (const note of notes) {
        const placement = placeInLoop(clip, note, fp);
        if (placement !== null) {
            for (const [s, e] of writeRanges(placement, target)) write(s, e, note.note);
            continue;
        }
        if (note.end_sec <= srcStart || note.start_sec >= srcEnd) continue;
        const relStart = Math.max(note.start_sec - srcStart, 0);
        const relEnd = Math.min(note.end_sec - srcStart, srcTotal);
        if (relEnd <= relStart) continue;
        const [effStart, effEnd] = clip.reversed
            ? [Math.max(srcTotal - relEnd, 0), Math.min(srcTotal - relStart, srcTotal)]
            : [relStart, relEnd];
        if (effEnd <= effStart) continue;
        const from = usize(round(((effStart / pr) * 1000) / fp));
        const to = Math.min(usize(round(((effEnd / pr) * 1000) / fp)), target);
        if (from < to) write(from, to, note.note);
    }
    if (clip.midi_fill_gaps && target > 0) {
        const first = curve.findIndex((v) => v > 0);
        let last = curve.length - 1;
        while (last >= 0 && !(curve[last] > 0)) last--;
        if (first >= 0 && first < last) {
            let lastPitch = 0;
            for (let i = first; i <= last; i++) {
                if (curve[i] > 0) lastPitch = curve[i];
                else if (lastPitch > 0) curve[i] = lastPitch;
            }
        }
    }
    return curve;
}

/** `read_pitch_for_clip`: a pitch-reference clip's notes, else its analysed curve. */
async function readPitchForClip(
    tl: TimelineState,
    entry: MidiExportTrackEntry,
    analyse: ClipPitchAnalysis | undefined,
): Promise<PitchRead> {
    if (entry.clipId === null) return { ok: false, error: "no_clip_id_for_fallback" };
    const clip = tl.clips.find((c) => c.id === entry.clipId);
    if (clip === undefined) return { ok: false, error: `clip_not_found: ${entry.clipId}` };
    const fp = EXPORT_FRAME_PERIOD_MS;
    const notes = clipPitchSourceNotes(clip);
    if (notes !== null) return { ok: true, pitch: notesCurve(clip, notes, fp), fp };
    const curve = analyse === undefined ? null : await analyse(clip, fp);
    if (curve === null) return { ok: false, error: `fcpe_failed_for_clip: ${entry.clipId}` };
    return { ok: true, pitch: curve, fp };
}

const anyPositive = (values: readonly number[]) => values.some((v) => v > 0);

/** `read_pitch_for_export`: the clip's curve off Compose (or without track pitch), else the track's. */
async function readPitchForExport(
    tl: TimelineState,
    entry: MidiExportTrackEntry,
    analyse: ClipPitchAnalysis | undefined,
): Promise<PitchRead> {
    const compose = tl.tracks.find((t) => t.id === entry.rootTrackId)?.compose_enabled ?? false;
    const params = tl.params_by_root_track[entry.rootTrackId];
    const trackHasPitch =
        params !== undefined && (anyPositive(params.pitch_orig) || anyPositive(params.pitch_edit));
    if (entry.clipId !== null && (!compose || !trackHasPitch)) {
        const read = await readPitchForClip(tl, entry, analyse);
        if (read.ok) return read;
    }
    return readPitchForTrack(tl, entry);
}

const MELODIC_CHANNELS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15];

/**
 * `export_pitch_to_midi` without the file write: the SMF bytes, or the `no_pitch_data`
 * refusal when no entry (and no entry's root) has any pitch.
 */
export async function buildPitchMidi(
    tl: TimelineState,
    request: MidiExportRequest,
    analyse?: ClipPitchAnalysis,
): Promise<{ ok: true; bytes: Uint8Array } | { ok: false; error: string }> {
    const tracks: number[][] = [
        encodeTrack(conductorTrack(tl, request.bpm, request.beatsPerBar, request.baseScale)),
    ];
    const converter = TempoTickConverter.forTimeline(tl, request.bpm);
    let anyPitch = false;
    for (const [idx, entry] of request.tracks.entries()) {
        const channel = MELODIC_CHANNELS[idx % MELODIC_CHANNELS.length];
        const read = await readPitchForExport(tl, entry, analyse);
        const events: [number, Ev][] = [[0, trackName(entry.name)]];
        if (read.ok) {
            const hasPitch = anyPositive(read.pitch);
            anyPitch ||= hasPitch;
            if (hasPitch)
                events.push(
                    ...pitchCurveToTrackEvents(
                        read.pitch,
                        read.fp,
                        entry.startSec,
                        channel,
                        converter,
                    ),
                );
        }
        events.push([0, END_OF_TRACK]);
        tracks.push(encodeTrack(events));
    }
    if (!anyPitch) {
        const allNoPitch = request.tracks.every((entry) => {
            const p = tl.params_by_root_track[entry.rootTrackId];
            return p === undefined || (!anyPositive(p.pitch_edit) && !anyPositive(p.pitch_orig));
        });
        if (allNoPitch) return { ok: false, error: "no_pitch_data" };
    }
    return { ok: true, bytes: smfBytes(1, PROJECT_TICKS_PER_BEAT, tracks) };
}
