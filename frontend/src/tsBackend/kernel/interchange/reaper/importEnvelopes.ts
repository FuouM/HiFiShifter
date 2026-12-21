/**
 * Port of `interchange/reaper/import/envelopes.rs`: envelope matching and sampling, and the
 * frame accumulators that promote take and ENVSEG envelopes into track curves.
 */

import { clampGain } from "../../gain.ts";
import { f32, totalCmp } from "../../numeric.ts";
import { type ReaperEnvelope, itemTimeToTakeEnvU } from "./model.ts";
import { reaperPanToHifi } from "./pan.ts";
import {
    type CurveAccum,
    FRAME_PERIOD,
    type FrameAccum,
    accumFor,
    ceilImportFrame,
    clampImportFrame,
    i32,
} from "./importShared.ts";

export const PITCH_ENV_TYPES = ["PITCHENV"];
export const VOL_ENV_TYPES = ["VOLENV", "VOLENV2"];
export const PAN_ENV_TYPES = ["PANENV", "PANENV2"];
export const MUTE_ENV_TYPES = ["MUTEENV", "MUTEENV2"];

/** Internal curve key of the mute gate (multiplied into volume at build time). */
export const MUTE_GATE_KEY = "@mute_gate";

/** (position, value, shape) */
export type EnvPoint = [number, number, number];

const asciiUpper = (s: string) => s.replace(/[a-z]/g, (c) => c.toUpperCase());

export function envTypeMatches(envType: string, kinds: readonly string[]): boolean {
    const upper = asciiUpper(envType);
    return kinds.some((k) => k.length === envType.length && asciiUpper(k) === upper);
}

/** `ACT` first value (default 1 = active). */
export function envelopeIsActive(env: ReaperEnvelope): boolean {
    return (env.act[0] ?? 1) !== 0;
}

/** The first envelope of a matching type that is active and has points. */
export function findActiveEnvelope(
    envs: readonly ReaperEnvelope[],
    kinds: readonly string[],
): ReaperEnvelope | null {
    return (
        envs.find(
            (env) =>
                envTypeMatches(env.env_type, kinds) &&
                envelopeIsActive(env) &&
                env.points.length > 0,
        ) ?? null
    );
}

/** PT lines as (position, value, shape), sorted by position. */
export function reaperEnvPoints(env: ReaperEnvelope): EnvPoint[] {
    const points: EnvPoint[] = env.points
        .filter((pt) => pt.length >= 2 && Number.isFinite(pt[0]) && Number.isFinite(pt[1]))
        .map((pt) => [pt[0], pt[1], i32(pt[2] ?? 0.0)]);
    return points.sort((a, b) => totalCmp(a[0], b[0]));
}

/** Pan points with the sign flipped at the REAPER boundary. */
export function reaperPanEnvPoints(env: ReaperEnvelope): EnvPoint[] {
    return reaperEnvPoints(env).map(([t, v, s]) => [t, reaperPanToHifi(v), s]);
}

/** Index of the first point with `position > t` (`partition_point(|p| p.0 <= t)`). */
function partitionPoint(points: readonly EnvPoint[], t: number): number {
    let lo = 0;
    let hi = points.length;
    while (lo < hi) {
        const mid = (lo + hi) >>> 1;
        if (points[mid][0] <= t) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

/**
 * REAPER envelope sampling: shape 1 holds as steps, other shapes are linear; the first / last
 * value holds outside the points; a t exactly on a point takes its value.
 */
export function sampleReaperEnvelope(points: readonly EnvPoint[], t: number): number | null {
    if (points.length === 0) return null;
    const idx = partitionPoint(points, t);
    if (idx === 0) return points[0][1];
    if (idx === points.length) return points[points.length - 1][1];
    const [t0, v0, shape0] = points[idx - 1];
    const [t1, v1] = points[idx];
    if (shape0 === 1 || Math.abs(t1 - t0) < 1e-12) return v0;
    const raw = (t - t0) / (t1 - t0);
    const frac = Number.isNaN(raw) ? raw : Math.min(Math.max(raw, 0.0), 1.0);
    return v0 + (v1 - v0) * frac;
}

/**
 * Overwrites the frames in [start, end] with envelope samples (weight 1): track envelopes and
 * ENVSEG segments take priority over take promotion data.
 */
export function overwriteAccumSpan(
    accum: CurveAccum,
    key: string,
    points: readonly EnvPoint[],
    spanStartSec: number,
    spanEndSec: number,
    envTimeOrigin: number,
): void {
    if (points.length === 0 || spanEndSec <= spanStartSec) return;
    const startFrame = clampImportFrame(spanStartSec);
    const endFrame = ceilImportFrame(spanEndSec);
    const entry = accumFor(accum, key);
    for (let frameIdx = startFrame; frameIdx <= endFrame; frameIdx++) {
        const t = frameIdx * FRAME_PERIOD;
        if (t < spanStartSec || t > spanEndSec) continue;
        const value = sampleReaperEnvelope(points, t - envTimeOrigin);
        if (value === null || !Number.isFinite(value)) continue;
        if (frameIdx >= entry.length) entry.grow(frameIdx + 1);
        entry.sum[frameIdx] = value;
        entry.weight[frameIdx] = 1.0;
    }
}

/**
 * Writes the active take's envelopes into the accumulators: pitch offset (static semitones +
 * PITCHENV) and volume / pan / mute gate, with u = (t - item start) x take rate.
 */
export function writeTakeEnvelopeFrames(
    pitchAccum: FrameAccum,
    curvesAccum: CurveAccum,
    itemStartTl: number,
    itemLengthTl: number,
    takeRate: number,
    staticPitchSemitones: number,
    pitchEnv: ReaperEnvelope | null,
    volEnv: ReaperEnvelope | null,
    panEnv: ReaperEnvelope | null,
    muteEnv: ReaperEnvelope | null,
): void {
    const lengthNonneg = Math.max(itemLengthTl, 0.0);
    const itemEndTl = itemStartTl + lengthNonneg;
    const hasPitchShift = Math.abs(staticPitchSemitones) > 1e-6;
    const pitchPoints = pitchEnv === null ? null : reaperEnvPoints(pitchEnv);
    const hasPitchEnv = pitchPoints !== null && pitchPoints.length > 0;

    if (hasPitchShift || hasPitchEnv) {
        const startFrame = clampImportFrame(itemStartTl);
        const endFrame = Math.max(ceilImportFrame(itemEndTl), startFrame);
        if (endFrame >= pitchAccum.length) pitchAccum.grow(endFrame + 1);
        for (let frameIdx = startFrame; frameIdx <= endFrame; frameIdx++) {
            const t = frameIdx * FRAME_PERIOD;
            const timeInItem = t - itemStartTl;
            if (timeInItem < 0.0 || timeInItem > lengthNonneg) continue;
            const u = itemTimeToTakeEnvU(timeInItem, takeRate);
            let offset = staticPitchSemitones;
            if (pitchPoints !== null) {
                const v = sampleReaperEnvelope(pitchPoints, u);
                if (v !== null) offset += v;
            }
            pitchAccum.sum[frameIdx] += offset;
            pitchAccum.weight[frameIdx] += 1.0;
        }
    }

    const volPoints = volEnv === null ? null : reaperEnvPoints(volEnv);
    const panPoints = panEnv === null ? null : reaperPanEnvPoints(panEnv);
    const gatePoints = muteEnv === null ? null : reaperEnvPoints(muteEnv);
    const promote = (key: string, points: EnvPoint[] | null) => {
        if (points === null || points.length === 0) return;
        accumulateTakeEnv(accumFor(curvesAccum, key), points, itemStartTl, itemEndTl, takeRate);
    };
    promote("volume", volPoints);
    promote("pan", panPoints);
    promote(MUTE_GATE_KEY, gatePoints);
}

/** Accumulates a take envelope into frames by the u-t mapping. */
export function accumulateTakeEnv(
    entry: FrameAccum,
    points: readonly EnvPoint[],
    itemStartTl: number,
    itemEndTl: number,
    takeRate: number,
): void {
    const startFrame = clampImportFrame(itemStartTl);
    const endFrame = ceilImportFrame(itemEndTl);
    for (let frameIdx = startFrame; frameIdx <= endFrame; frameIdx++) {
        const t = frameIdx * FRAME_PERIOD;
        const timeInItem = t - itemStartTl;
        if (timeInItem < 0.0 || (itemEndTl > itemStartTl && timeInItem > itemEndTl - itemStartTl))
            continue;
        const u = itemTimeToTakeEnvU(timeInItem, takeRate);
        const value = sampleReaperEnvelope(points, u);
        if (value === null || !Number.isFinite(value)) continue;
        if (frameIdx >= entry.length) entry.grow(frameIdx + 1);
        entry.sum[frameIdx] += value;
        entry.weight[frameIdx] += 1.0;
    }
}

const F32_EPS6 = f32(1e-6);

/** `build_extra_curves_from_accum`: volume (mute gate multiplied in) and pan, defaults pruned. */
export function buildExtraCurvesFromAccum(
    curvesAccum: CurveAccum,
    totalFrames: number,
): Map<string, number[]> {
    const out = new Map<string, number[]>();
    const vol = curvesAccum.get("volume");
    const gate = curvesAccum.get(MUTE_GATE_KEY);
    const hasVol = vol !== undefined && vol.weight.some((w) => w > 0.0);
    const hasGate = gate !== undefined && gate.weight.some((w) => w > 0.0);
    if (hasVol || hasGate) {
        const curve: number[] = [];
        let nonDefault = false;
        for (let idx = 0; idx < totalFrames; idx++) {
            let value = 1.0;
            if (hasVol && idx < vol.length && vol.weight[idx] > 0.0)
                value = vol.sum[idx] / vol.weight[idx];
            if (hasGate && idx < gate.length && gate.weight[idx] > 0.0) {
                const g = gate.sum[idx] / gate.weight[idx];
                value *= Number.isNaN(g) ? g : Math.min(Math.max(g, 0.0), 1.0);
            }
            const v = clampGain(f32(value));
            if (f32(Math.abs(f32(v - 1.0))) > F32_EPS6) nonDefault = true;
            curve.push(v);
        }
        if (nonDefault) out.set("volume", curve);
    }
    const pan = curvesAccum.get("pan");
    if (pan !== undefined && pan.weight.some((w) => w > 0.0)) {
        const curve: number[] = [];
        let nonDefault = false;
        for (let idx = 0; idx < totalFrames; idx++) {
            let v =
                idx < pan.length && pan.weight[idx] > 0.0
                    ? f32(pan.sum[idx] / pan.weight[idx])
                    : 0.0;
            if (!Number.isNaN(v)) v = Math.min(Math.max(v, -1.0), 1.0);
            if (f32(Math.abs(v)) > F32_EPS6) nonDefault = true;
            curve.push(v);
        }
        if (nonDefault) out.set("pan", curve);
    }
    return out;
}
