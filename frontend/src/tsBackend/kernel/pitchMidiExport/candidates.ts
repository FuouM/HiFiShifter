/**
 * Port of `midi_export/candidates.rs`: note candidates of the pitch-curve export, their base
 * semitone, the track's pitch-bend range and the delta-timed events.
 *
 * Rust computes the curve maths in f32; every such step is rounded with `f32` here.
 */

import type { Ev } from "../midiExport.ts";
import { clamp, f32, roundHalfAway as round, totalCmp } from "../numeric.ts";
import type { TempoTickConverter } from "../tempoIntegration.ts";

const DEFAULT_VELOCITY = 100;
const LEGACY_PITCH_BEND_RANGE_SEMITONES = 2;
const MAX_PITCH_BEND_RANGE_SEMITONES = 24;
const GM_LEAD_1_SQUARE = 80;
const MAX_NOTE_SPAN_SEMITONES = 1;
const MIN_NOTE_DURATION_MS = 100;
const SMOOTH_WINDOW = 3;
const STABLE_CENTS_THRESHOLD = 10;
const STABILITY_FRAMES = 8;
const U28_MAX = 0x0fff_ffff;

/** `NoteCandidate`: `pitches` is smoothed within the candidate only; `end` is exclusive. */
export interface NoteCandidate {
    start: number;
    end: number;
    min: number;
    max: number;
    origin: "game" | "legacy";
    pitches: number[];
}

/** A midi channel event. */
export const midi = (nibble: number, channel: number, data: number[]): Ev => ({
    t: "midi",
    status: (nibble << 4) | (channel & 0x0f),
    data,
});

const voiced = (v: number) => Number.isFinite(v) && v > 0;
/** `|v - round(v)| * 100` in f32. */
const centsOff = (v: number) => f32(Math.abs(f32(v - round(v))) * 100);

/** `cents_to_bend_raw`. */
function centsToBendRaw(centsDiff: number, rangeCents: number): number {
    const ratio = f32(centsDiff / Math.max(rangeCents, 1));
    return clamp(round(f32(f32(ratio * 8192) + 8192)), 0, 16383);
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

/** `dominant_semitone`: the semitone sung longest; a tie goes to the one nearest the median. */
function dominantSemitone(pitches: readonly number[]): number | null {
    const positive = pitches.filter(voiced);
    if (positive.length === 0) return null;
    const counts = new Array<number>(128).fill(0);
    for (const p of positive) counts[clamp(round(p), 0, 127)] += 1;
    positive.sort(totalCmp);
    const median = positive[Math.floor(positive.length / 2)];
    const distance = (semitone: number) => Math.abs(f32(semitone - median));
    const top = Math.max(...counts);
    let best: number | null = null;
    for (const [semitone, count] of counts.entries()) {
        if (count !== top) continue;
        if (best === null || distance(semitone) < distance(best)) best = semitone;
    }
    return best;
}

/** `NoteCandidate::base_semitone`: the NoteOn key. */
export function baseSemitone(c: NoteCandidate): number {
    return dominantSemitone(c.pitches) ?? clamp(round(f32(f32(c.min + c.max) / 2)), 0, 127);
}

/** `candidate_for_range`: one candidate over `values[start..end]`, or `null` when unvoiced. */
export function candidateForRange(
    values: readonly number[],
    start: number,
    end: number,
    origin: NoteCandidate["origin"],
): NoteCandidate | null {
    if (start >= end || end > values.length) return null;
    const pitches = smoothCurve(values.slice(start, end), SMOOTH_WINDOW);
    let min = Infinity;
    let max = -Infinity;
    for (const p of pitches) {
        if (!voiced(p)) continue;
        min = Math.min(min, p);
        max = Math.max(max, p);
    }
    return Number.isFinite(min) ? { start, end, min, max, origin, pitches } : null;
}

/**
 * `collect_legacy_candidates_with_options`: the classic scan of a curve slice (span, stability
 * and duration rules). `startIndex` is the slice's position in the whole curve.
 */
export function collectLegacyCandidates(
    values: readonly number[],
    framePeriodMs: number,
    startIndex: number,
    slidesAsPitchBend: boolean,
): NoteCandidate[] {
    const fp = Math.max(framePeriodMs, 1e-6);
    const smoothed = smoothCurve(values, SMOOTH_WINDOW);
    const n = smoothed.length;
    const out: NoteCandidate[] = [];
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
            if (!slidesAsPitchBend && f32(newMax - newMin) > MAX_NOTE_SPAN_SEMITONES) break;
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
        if ((i - start) * fp >= MIN_NOTE_DURATION_MS)
            out.push({
                start: startIndex + start,
                end: startIndex + i,
                min,
                max,
                origin: "legacy",
                pitches: smoothed.slice(start, i),
            });
    }
    return out;
}

/** `pitch_bend_range_semitones`: the range a track's candidates need, and whether it is clamped. */
export function pitchBendRangeSemitones(
    candidates: readonly NoteCandidate[],
): [semitones: number, clamped: boolean] {
    const deviations: number[] = [];
    for (const c of candidates) {
        const base = baseSemitone(c);
        for (const p of c.pitches) {
            if (voiced(p)) deviations.push(f32(Math.abs(f32(p - base)) * 100));
        }
    }
    deviations.sort(totalCmp);
    // The 95th percentile: single-frame glitches must not push the range to its limit.
    const cents =
        deviations.length === 0
            ? 0
            : deviations[Math.floor(f32(f32(deviations.length - 1) * f32(0.95)))];
    const required = Math.ceil(f32(cents / 100));
    return [
        clamp(required, LEGACY_PITCH_BEND_RANGE_SEMITONES, MAX_PITCH_BEND_RANGE_SEMITONES),
        required > MAX_PITCH_BEND_RANGE_SEMITONES,
    ];
}

/** `emit_note_events`: program, bend-range RPN, notes and per-frame bends, delta-timed. */
export function emitNoteEvents(
    candidates: readonly NoteCandidate[],
    framePeriodMs: number,
    startSec: number,
    channel: number,
    converter: TempoTickConverter,
    emitPitchBend: boolean,
): [number, Ev][] {
    const fp = Math.max(framePeriodMs, 1e-6);
    const events: [number, Ev][] = [[0, midi(0xc, channel, [GM_LEAD_1_SQUARE])]];
    const hasBend =
        emitPitchBend &&
        candidates.some(
            (c) => f32(c.max - c.min) > 0.01 || c.pitches.some((p) => p > 0 && centsOff(p) > 0.5),
        );
    const [bendSemitones] = pitchBendRangeSemitones(candidates);
    const rangeCents = bendSemitones * 100;
    if (hasBend) {
        for (const [ctrl, value] of [
            [101, 0],
            [100, 0],
            [6, bendSemitones],
            [38, 0],
        ])
            events.push([0, midi(0xb, channel, [ctrl, value])]);
    }
    const tickAt = (frame: number) => converter.secToTicks(startSec + (frame * fp) / 1000);
    for (const c of candidates) {
        const base = baseSemitone(c);
        events.push([tickAt(c.start), midi(0x9, channel, [base, DEFAULT_VELOCITY])]);
        events.push([tickAt(c.end), midi(0x8, channel, [base, 0])]);
        if (!hasBend) continue;
        let last: number | null = null;
        for (const [offset, p] of c.pitches.entries()) {
            if (!voiced(p)) continue;
            const cents = clamp(f32(f32(p - base) * 100), -rangeCents, rangeCents);
            const raw = centsToBendRaw(cents, rangeCents);
            if (last === raw) continue;
            last = raw;
            events.push([
                tickAt(c.start + offset),
                midi(0xe, channel, [raw & 0x7f, (raw >> 7) & 0x7f]),
            ]);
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
