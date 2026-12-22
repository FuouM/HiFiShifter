/**
 * Constants and helpers shared by the REAPER import modules (top of `reaper/import.rs`), and the
 * frame accumulators of `import/items.rs` / `import/envelopes.rs`.
 */

import { clampGain } from "../../gain.ts";
import { f32 } from "../../numeric.ts";

/** Frame period (seconds). */
export const FRAME_PERIOD = 0.005;

/** Defensive bound (seconds) for corrupt POSITION / LENGTH / point positions: 24 h. */
export const MAX_IMPORT_ITEM_SEC = 86_400.0;
export const MAX_IMPORT_FRAME_IDX = usize(MAX_IMPORT_ITEM_SEC / FRAME_PERIOD);

/** `f64 as usize`: truncation, saturating (NaN and negatives give 0). */
export function usize(v: number): number {
    if (!(v > 0)) return 0;
    return Math.min(Math.trunc(v), Number.MAX_SAFE_INTEGER);
}

/** `f64 as i32`: truncation, saturating, NaN gives 0. */
export function i32(v: number): number {
    if (Number.isNaN(v)) return 0;
    return Math.max(-2147483648, Math.min(2147483647, Math.trunc(v)));
}

/** `f64::clamp` with NaN kept. */
export function clampF(v: number, lo: number, hi: number): number {
    if (Number.isNaN(v)) return v;
    return v < lo ? lo : v > hi ? hi : v;
}

export function clampImportPosition(v: number): number {
    return Number.isFinite(v) ? clampF(v, -MAX_IMPORT_ITEM_SEC, MAX_IMPORT_ITEM_SEC) : 0.0;
}

export function clampImportLength(v: number): number {
    return Number.isFinite(v) ? clampF(v, 0.0, MAX_IMPORT_ITEM_SEC) : 0.0;
}

/** Folds any finite seconds value into a safe frame index. */
export function clampImportFrame(sec: number): number {
    if (!Number.isFinite(sec)) return 0;
    return Math.min(usize(Math.max(Math.floor(sec / FRAME_PERIOD), 0.0)), MAX_IMPORT_FRAME_IDX);
}

/** The last frame of a span ending at `sec` (rounded up), clamped. */
export function ceilImportFrame(sec: number): number {
    const v = Math.ceil(sec / FRAME_PERIOD);
    return Math.min(usize(Number.isNaN(v) ? 0 : Math.max(v, 0.0)), MAX_IMPORT_FRAME_IDX);
}

/** REAPER linear volume to a gain (`|vol|`, clamped to the gain range). */
export function convertVolume(vol: number): number {
    return clampGain(f32(Math.abs(vol)));
}

/** Weighted frame sums (`PitchFrameAccumulator` / `CurveFrameAccumulator` vectors). */
export class FrameAccum {
    sum: number[] = [];
    weight: number[] = [];

    get length(): number {
        return this.sum.length;
    }

    /** `Vec::resize(len, default)` (grow only, as the callers use it). */
    grow(len: number): void {
        while (this.sum.length < len) {
            this.sum.push(0);
            this.weight.push(0);
        }
    }

    isEmpty(): boolean {
        return this.sum.length === 0;
    }
}

/** `CurveAccum`: curve key -> frame accumulator (a `BTreeMap` in Rust). */
export type CurveAccum = Map<string, FrameAccum>;

export function accumFor(accum: CurveAccum, key: string): FrameAccum {
    let entry = accum.get(key);
    if (entry === undefined) {
        entry = new FrameAccum();
        accum.set(key, entry);
    }
    return entry;
}

/** `build_pitch_frames`: semitone offsets per frame (weighted mean, f32). */
export function buildPitchFrames(accum: FrameAccum, totalFrames: number): number[] {
    const frames = new Array<number>(totalFrames).fill(0);
    for (let idx = 0; idx < accum.length && idx < totalFrames; idx++)
        if (accum.weight[idx] > 0.0) frames[idx] = f32(accum.sum[idx] / accum.weight[idx]);
    return frames;
}
