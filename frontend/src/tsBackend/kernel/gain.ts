/** Port of `gain.rs` (the parts the project model uses). */

import { f32 } from "./numeric.ts";

export const GAIN_MAX = 16;
/** `GAIN_FLOOR` (-150 dB as f32). */
export const GAIN_FLOOR = f32(3.1622777e-8);

/** `clamp_take_gain`: [-16, 16] keeping the sign; below the floor -> 0; NaN -> 1. */
export function clampTakeGain(value: number): number {
    if (Number.isNaN(value)) return 1;
    if (Math.abs(value) < GAIN_FLOOR) return 0;
    return value < -GAIN_MAX ? -GAIN_MAX : value > GAIN_MAX ? GAIN_MAX : value;
}

/** `clamp_gain`: a non-negative layer into [0, 16]; NaN -> 1. */
export function clampGain(value: number): number {
    if (Number.isNaN(value)) return 1;
    if (value <= 0 || value < GAIN_FLOOR) return 0;
    return Math.min(value, GAIN_MAX);
}
