/**
 * The metronome: where its clicks fall (grid lines and bar lines of the time ruler) and how they
 * sound. Port of `metronome.rs`.
 */

import type { TempoPointData } from "../serde/kernelSchema.gen.ts";

/** One click: a frame from project zero, and whether it falls on a bar line. */
export interface MetronomeClick {
    frame: number;
    accent: boolean;
}

export type MetronomeSound = "click" | "woodblock" | "beep";

interface Segment {
    startSec: number;
    endSec: number;
    secPerBeat: number;
    beatsPerBar: number;
}

const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), hi);
const MAX_CLICKS = 2_000_000;

/** `build_tempo_segments`: one segment per tempo point, or one for the whole project. */
export function tempoSegments(
    bpm: number,
    tempoMap: readonly TempoPointData[] | null,
    beatsPerBar: number,
    endSec: number,
): Segment[] {
    const end = Number.isFinite(endSec) && endSec > 0 ? endSec : 0;
    if (tempoMap === null) {
        if (end <= 0) return [];
        const secPerBeat = 60 / clamp(bpm, 10, 960);
        return [{ startSec: 0, endSec: end, secPerBeat, beatsPerBar: beatsPerBar || 4 }];
    }
    const points: TempoPointData[] = [];
    for (const p of [...tempoMap].sort((a, b) => a.position_sec - b.position_sec)) {
        const last = points.at(-1);
        if (last === undefined || Math.abs(p.position_sec - last.position_sec) >= 1e-6)
            points.push(p);
    }
    if (points.length === 0) return [];
    if (points[0].position_sec > 1e-9) {
        const meter = { numerator: 4, denominator: 4 };
        points.unshift({
            id: "",
            position_sec: 0,
            bpm: clamp(bpm, 10, 960),
            ...meter,
            scale: null,
        });
    }
    const out: Segment[] = [];
    let [numerator, denominator] = [4, 4];
    for (const [i, point] of points.entries()) {
        if (point.numerator !== null && point.denominator !== null)
            [numerator, denominator] = [clamp(point.numerator, 1, 32), point.denominator];
        const startSec = Math.max(point.position_sec, 0);
        if (startSec > end + 1e-9) break;
        const next = points[i + 1]?.position_sec ?? end;
        out.push({
            startSec,
            endSec: Math.max(Math.min(next, end), startSec),
            secPerBeat: 60 / (Number.isFinite(point.bpm) ? clamp(point.bpm, 10, 960) : 120),
            beatsPerBar: Math.max((numerator * 4) / Math.max(denominator, 1), 1),
        });
        if (startSec >= end) break;
    }
    return out;
}

const GRID_BASES: Record<string, number> = {
    "1/1": 4,
    "1/2": 2,
    "1/4": 1,
    "1/8": 0.5,
    "1/16": 0.25,
    "1/32": 0.125,
    "1/64": 0.0625,
};

/** `grid_step_beats`: a grid size in beats; `d` is dotted, `t` a triplet. */
export function gridStepBeats(grid: string): number | null {
    const [, name, suffix] = /^(.{2,}?)([dt].*)?$/.exec(grid) ?? [];
    if (name === undefined || !Object.hasOwn(GRID_BASES, name)) return null;
    return GRID_BASES[name] * (suffix === "d" ? 1.5 : suffix === "t" ? 2 / 3 : 1);
}

/**
 * `build_click_schedule`: a click on every grid line of `stepBeats` (0: none) and an accented one
 * on every bar line. Swing delays the odd grid lines that are not bar lines.
 */
export function clickSchedule(
    segments: readonly Segment[],
    stepBeats: number,
    sampleRate: number,
    durationSec: number,
    swingPercent: number,
): MetronomeClick[] {
    if (!Number.isFinite(durationSec) || durationSec <= 0 || sampleRate === 0) return [];
    const swing = clamp(swingPercent, 0, 100) / 100;
    /** Accent by frame: a line on the same frame as another merges with it. */
    const clicks = new Map<number, boolean>();
    const add = (sec: number, accent: boolean): boolean => {
        if (sec > durationSec + 1e-6 || clicks.size >= MAX_CLICKS) return false;
        const frame = Math.max(Math.round(sec * sampleRate), 0);
        clicks.set(frame, accent || clicks.get(frame) === true);
        return true;
    };
    for (const { startSec, endSec, secPerBeat, beatsPerBar } of segments) {
        const length = endSec - startSec;
        if (length <= 1e-9) continue;
        if (stepBeats > 1e-9) {
            const lineSec = stepBeats * secPerBeat;
            const lines = Math.floor(length / lineSec + 1e-9);
            for (let k = 0; k <= lines; k++) {
                const inBar = (k * stepBeats) % beatsPerBar;
                const accent = inBar < 1e-4 || beatsPerBar - inBar < 1e-4;
                const late = k % 2 === 1 && !accent ? swing * 0.5 * lineSec : 0;
                if (!add(startSec + k * lineSec + late, accent)) break;
            }
        }
        const barSec = beatsPerBar * secPerBeat;
        const bars = Math.floor(length / barSec + 1e-9);
        for (let k = 0; k <= bars; k++) if (!add(startSec + k * barSec, true)) break;
    }
    return [...clicks]
        .map(([frame, accent]) => ({ frame, accent }))
        .sort((a, b) => a.frame - b.frame);
}

/** `click_timbre`: [accented, plain] pitch in Hz, decay time in seconds, second harmonic. */
const TIMBRES: Record<MetronomeSound, { hz: [number, number]; tau: number; harm2: number }> = {
    click: { hz: [1800, 1200], tau: 0.012, harm2: 0 },
    woodblock: { hz: [1900, 1250], tau: 0.008, harm2: 0.35 },
    beep: { hz: [880, 660], tau: 0.06, harm2: 0.2 },
};
const CLICK_PEAK = 0.8;
const MAX_VOICES = 64;

/** What the mixer needs to sound the clicks. */
export interface MetronomeVoice {
    clicks: readonly MetronomeClick[];
    sound: MetronomeSound;
    gain: number;
    /** Off: every click has the plain sound. */
    accent: boolean;
}

/** The first click at or after `frame` (`partition_point`). */
function firstClickAt(clicks: readonly MetronomeClick[], frame: number): number {
    let [lo, hi] = [0, clicks.length];
    while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (clicks[mid].frame < frame) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

/**
 * `MetronomeVoices::mix`, without state: adds the clicks sounding in the block that starts at
 * `from`. Clicks before `since`, where playback began, do not sound.
 */
export function mixMetronome(
    channels: readonly Float32Array[],
    voice: MetronomeVoice,
    from: number,
    since: number,
    sampleRate: number,
): void {
    if (voice.gain <= 1e-4) return;
    const { hz, tau, harm2 } = TIMBRES[voice.sound];
    const tail = Math.ceil(clamp(tau * 9.21, 0.001, 0.6) * sampleRate);
    const to = from + channels[0].length;
    const last = firstClickAt(voice.clicks, to);
    const first = Math.max(
        firstClickAt(voice.clicks, Math.max(from - tail + 1, since)),
        last - MAX_VOICES,
    );
    for (let i = first; i < last; i++) {
        const { frame, accent } = voice.clicks[i];
        const w = 2 * Math.PI * hz[accent && voice.accent ? 0 : 1];
        const end = Math.min(frame + tail, to);
        for (let f = Math.max(frame, from); f < end; f++) {
            const t = (f - frame) / sampleRate;
            const tone = Math.sin(w * t) + harm2 * Math.sin(2 * w * t);
            const v = voice.gain * CLICK_PEAK * Math.exp(-t / tau) * tone;
            for (const channel of channels) channel[f - from] += v;
        }
    }
}
