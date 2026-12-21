/**
 * Port of `pitch_bridge.rs`: pure math between parameter lines and host envelopes (the take
 * envelope axis, envelope sampling, breakpoint simplification) and the export-side filling of
 * unvoiced pitch frames. The environment A/B overrides of the Rust policy are not ported: the
 * TS host has no process environment.
 */

import { f32, fmax } from "./numeric.ts";

/** Breakpoint simplification tolerances: pitch (semitones), volume (ratio), pan (-1..1). */
export const SIMPLIFY_TOLERANCE_PITCH = 0.02;
export const SIMPLIFY_TOLERANCE_VOLUME = 0.005;
export const SIMPLIFY_TOLERANCE_PAN = 0.005;

const takeRate = (rate: number) =>
    Number.isFinite(rate) && Math.abs(rate) > 1e-9 ? Math.abs(rate) : 1.0;

/** `offset_to_take_u`: offset from the item start to take time `u`. */
export function offsetToTakeU(offsetSec: number, rate: number): number {
    return offsetSec * takeRate(rate);
}

/** `take_u_to_offset`. */
export function takeUToOffset(u: number, rate: number): number {
    return u / takeRate(rate);
}

/** First index whose sample time is not below `t` (`partition_point(|s| s.0 < t)`). */
function partitionTime(samples: readonly (readonly [number, number])[], t: number): number {
    let lo = 0;
    let hi = samples.length;
    while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (samples[mid][0] < t) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

/** `simplify_breakpoints`: per-frame samples to breakpoints (see the Rust docs). */
export function simplifyBreakpoints(
    samples: readonly (readonly [number, number])[],
    rangeStart: number,
    rangeEnd: number,
    defaultValue: number,
    tolerance: number,
): [number, number][] {
    if (samples.length === 0 || rangeEnd <= rangeStart) return [];
    if (samples.every(([, v]) => Math.abs(v - defaultValue) <= tolerance)) return [];
    if (samples.length === 1) {
        const value = samples[0][1];
        const first = clampF64(samples[0][0], rangeStart, rangeEnd);
        return [
            [first, value],
            [rangeEnd, value],
        ];
    }
    {
        const [t0, v0] = samples[0];
        const [tn, vn] = samples[samples.length - 1];
        const span = tn - t0;
        const slope = span > 1e-12 ? (vn - v0) / span : 0.0;
        let flat = true;
        let linear = true;
        for (const [t, v] of samples) {
            if (Math.abs(v - v0) > tolerance) flat = false;
            if (Math.abs(v - (v0 + slope * (t - t0))) > tolerance) linear = false;
            if (!flat && !linear) break;
        }
        if (flat || linear) {
            const firstT = fmax(t0, rangeStart);
            const lastT = fmax(rangeEnd, firstT);
            return [
                [firstT, v0 + slope * (firstT - t0)],
                [lastT, v0 + slope * (lastT - t0)],
            ];
        }
    }

    const valueAt = (t: number): number => {
        const index = partitionTime(samples, t);
        if (index === 0) return samples[0][1];
        if (index >= samples.length) return samples[samples.length - 1][1];
        const [t0, v0] = samples[index - 1];
        const [t1, v1] = samples[index];
        if (Math.abs(t1 - t0) < 1e-12) return v0;
        const fraction = clampF64((t - t0) / (t1 - t0), 0.0, 1.0);
        return v0 + (v1 - v0) * fraction;
    };

    const out: [number, number][] = [];
    const pushPoint = (t: number, v: number) => {
        const last = out[out.length - 1];
        if (last !== undefined && Math.abs(last[0] - t) <= 1e-9) {
            last[1] = v;
            return;
        }
        out.push([t, v]);
    };

    const firstT = fmax(samples[0][0], rangeStart);
    pushPoint(firstT, valueAt(firstT));

    let anchor = 0;
    for (;;) {
        const [ta, va] = samples[anchor];
        let slopeLo = -Infinity;
        let slopeHi = Infinity;
        let farthest = anchor + 1;
        let f = anchor + 1;
        while (f < samples.length) {
            const [tf, vf] = samples[f];
            const span = tf - ta;
            let fits: boolean;
            if (span <= 1e-12) fits = Math.abs(vf - va) <= tolerance;
            else {
                const slope = (vf - va) / span;
                fits = slopeLo <= slope && slope <= slopeHi;
            }
            if (!fits) break;
            farthest = f;
            const mid = vf - va;
            if (span > 0.0) {
                slopeLo = fmax(slopeLo, (mid - tolerance) / span);
                slopeHi = fminF(slopeHi, (mid + tolerance) / span);
            } else if (span < 0.0) {
                slopeLo = fmax(slopeLo, (mid + tolerance) / span);
                slopeHi = fminF(slopeHi, (mid - tolerance) / span);
            }
            f++;
        }
        const [t, v] = samples[farthest];
        pushPoint(t, v);
        anchor = farthest;
        if (anchor + 1 >= samples.length) break;
    }

    const endV = valueAt(rangeEnd);
    const last = out[out.length - 1];
    if (last !== undefined) {
        if (Math.abs(last[1] - endV) <= tolerance) {
            last[0] = rangeEnd;
            last[1] = endV;
        } else pushPoint(rangeEnd, endV);
    } else pushPoint(rangeEnd, endV);
    return out;
}

/** `f64::clamp` (panics on `lo > hi` in Rust; inputs here never do that). */
function clampF64(v: number, lo: number, hi: number): number {
    if (Number.isNaN(v)) return v;
    return v < lo ? lo : v > hi ? hi : v;
}

function fminF(a: number, b: number): number {
    if (Number.isNaN(a)) return b;
    if (Number.isNaN(b)) return a;
    return Math.min(a, b);
}

// ── unvoiced frame filling ───────────────────────────────────────────────────────────────

/** `UnvoicedFill` by its canonical name. */
export type UnvoicedFill = "zero" | "hold" | "bridge" | "dry";

/** `UnvoicedFill::from_name`: lenient, invalid values fall back to `bridge`. */
export function unvoicedFillFromName(value: string): UnvoicedFill {
    const v = value.trim().replace(/[A-Z]/g, (c) => c.toLowerCase());
    return v === "zero" || v === "hold" || v === "dry" ? v : "bridge";
}

export const MAX_BRIDGE_MS = 30.0;
export const MAX_BRIDGE_SPAN_SEMITONES = 2.0;
export const SILENCE_PEAK = f32(0.003);

function bridgeFramesFor(maxBridgeMs: number, framePeriodMs: number): number {
    const fp = Number.isFinite(framePeriodMs) && framePeriodMs > 0.0 ? framePeriodMs : 5.0;
    if (!(Number.isFinite(maxBridgeMs) && maxBridgeMs > 0.0)) return 0;
    const r = Math.sign(maxBridgeMs / fp) * Math.round(Math.abs(maxBridgeMs / fp));
    return Math.max(r, 1);
}

export interface UnvoicedFillPolicy {
    frame_period_ms: number;
    max_bridge_frames: number;
    max_bridge_span_semitones: number;
    ramp_frames: number;
    silence_peak: number;
    fill: UnvoicedFill;
}

/** `UnvoicedFillPolicy::for_frame_period`. */
export function unvoicedFillPolicy(fill: UnvoicedFill, framePeriodMs: number): UnvoicedFillPolicy {
    const fp = Number.isFinite(framePeriodMs) && framePeriodMs > 0.0 ? framePeriodMs : 5.0;
    return {
        frame_period_ms: fp,
        max_bridge_frames: bridgeFramesFor(MAX_BRIDGE_MS, fp),
        max_bridge_span_semitones: MAX_BRIDGE_SPAN_SEMITONES,
        ramp_frames: 0,
        silence_peak: SILENCE_PEAK,
        fill,
    };
}

/** `fill_unvoiced_offsets`: fills unvoiced frames from their neighbours (f32 arithmetic). */
export function fillUnvoicedOffsets(
    offsets: readonly number[],
    voiced: readonly boolean[],
    energy: readonly number[] | null,
    policy: UnvoicedFillPolicy,
): number[] {
    if (policy.fill === "zero" || voiced.length === 0) return offsets.slice();
    const out = offsets.slice();
    const n = Math.min(out.length, voiced.length);
    let i = 0;
    while (i < n) {
        if (voiced[i]) {
            i++;
            continue;
        }
        const start = i;
        while (i < n && !voiced[i]) i++;
        const end = i;
        const left = start > 0 ? out[start - 1] : null;
        const right = end < n ? out[end] : null;
        if (left === null && right === null) continue;
        if (left === null || right === null) {
            out.fill((left ?? right) as number, start, end);
            continue;
        }
        const short = end - start <= policy.max_bridge_frames;
        const sameSign = f32(left * right) >= 0.0;
        const close = Math.abs(f32(right - left)) <= policy.max_bridge_span_semitones;
        if (short && sameSign && close) lerp(out, start, end, left, right);
        else if (energy !== null && runIsSilent(energy, start, end, policy.silence_peak))
            lerp(out, start, end, left, right);
        else {
            const from = policy.fill === "dry" ? 0.0 : left;
            holdThenRamp(out, start, end, from, right, policy.ramp_frames);
        }
    }
    return out;
}

function runIsSilent(energy: readonly number[], start: number, end: number, peak: number): boolean {
    if (end > energy.length) return false;
    const levels = energy.slice(start, end);
    return levels.length > 0 && levels.every((v) => Number.isFinite(v) && v < peak);
}

function lerp(out: number[], start: number, end: number, left: number, right: number): void {
    const len = end - start;
    for (let k = 0; k < len; k++) {
        const t = f32(f32(k + 1) / f32(len + 1));
        out[start + k] = f32(left + f32(f32(right - left) * t));
    }
}

function holdThenRamp(
    out: number[],
    start: number,
    end: number,
    from: number,
    to: number,
    rampFrames: number,
): void {
    const len = end - start;
    const ramp = Math.min(rampFrames, len);
    out.fill(from, start, end - ramp);
    for (let k = 0; k < ramp; k++) {
        const t = f32(f32(k + 1) / f32(ramp));
        out[end - ramp + k] = f32(from + f32(f32(to - from) * t));
    }
}
