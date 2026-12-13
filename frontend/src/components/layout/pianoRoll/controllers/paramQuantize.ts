/**
 * Value math of the "quantize" and "mean quantize" edit commands: per-frame snapping
 * (to a value grid, a semitone or a scale) and whole-selection shifts, both with a
 * tolerance band that keeps values close to the target untouched.
 */
import { snapToScale, snapToSemitone, type ScaleLike } from "../../../../utils/musicalScales";

/**
 * Pulls `value` toward `target`, stopping `tolerance` short of it. Values already within
 * `tolerance` of the target stay as they are.
 */
export function approachWithTolerance(value: number, target: number, tolerance: number): number {
    if (Math.abs(value - target) <= tolerance) return value;
    return target + (value - target > 0 ? 1 : -1) * tolerance;
}

/** Grid of a non-pitch parameter: steps of `unit` around the parameter's default value. */
export type ValueGrid = {
    readonly defaultValue: number;
    readonly unit: number;
    readonly tolerance: number;
};

function snapToGrid(value: number, grid: ValueGrid): number {
    const stepCount = Math.round((value - grid.defaultValue) / grid.unit);
    return grid.defaultValue + stepCount * grid.unit;
}

/** Quantizes every frame of a non-pitch parameter to its value grid. */
export function quantizeToGrid(values: readonly number[], grid: ValueGrid): number[] {
    return values.map((v) => approachWithTolerance(v, snapToGrid(v, grid), grid.tolerance));
}

/**
 * Result of a mean quantization. `delta` is the shift (also used to extend the edit past
 * the selection edges); `null` = nothing to measure, the caller keeps its previous shift.
 */
export type MeanQuantizeResult = { values: number[]; delta: number | null };

/** Shifts a non-pitch selection so its mean lands on the value grid. */
export function meanQuantizeToGrid(values: number[], grid: ValueGrid): MeanQuantizeResult {
    if (values.length === 0) return { values, delta: null };
    const avg = values.reduce((a, b) => a + b, 0) / values.length;
    const delta = snapToGrid(avg, grid) - avg;
    return {
        values: values.map((v) => approachWithTolerance(v, v + delta, grid.tolerance)),
        delta,
    };
}

/**
 * Quantizes every voiced pitch frame (`0` = unvoiced, kept). `unit` is `"semitone"` or a
 * scale snap; `scaleAt(i)` gives the scale in effect at frame `i` of the range.
 */
export function quantizePitch(
    values: readonly number[],
    unit: string,
    toleranceSemitone: number,
    scaleAt: (index: number) => ScaleLike,
): number[] {
    return values.map((v, i) => {
        if (v === 0) return 0;
        const snapped = unit === "semitone" ? snapToSemitone(v) : snapToScale(v, scaleAt(i));
        return approachWithTolerance(v, snapped, toleranceSemitone);
    });
}

/**
 * Shifts a pitch selection so the mean of its voiced frames lands on a semitone or on
 * `midScale()` (the scale at the selection's middle frame). Unvoiced frames stay `0`;
 * a fully unvoiced selection is returned as a copy with `delta = null`.
 */
export function meanQuantizePitch(
    values: readonly number[],
    unit: string,
    toleranceSemitone: number,
    midScale: () => ScaleLike,
): MeanQuantizeResult {
    const nonZero = values.filter((v) => v !== 0);
    if (nonZero.length === 0) return { values: values.slice(), delta: null };
    const avg = nonZero.reduce((a, b) => a + b, 0) / nonZero.length;
    const quantizedAvg = unit === "semitone" ? snapToSemitone(avg) : snapToScale(avg, midScale());
    const delta = quantizedAvg - avg;
    return {
        values: values.map((v) =>
            v === 0 ? 0 : approachWithTolerance(v, v + delta, toleranceSemitone),
        ),
        delta,
    };
}
