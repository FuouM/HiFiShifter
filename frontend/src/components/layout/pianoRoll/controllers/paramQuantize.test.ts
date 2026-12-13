/**
 * Quantize / mean-quantize value math: grid and pitch snapping, the tolerance band,
 * unvoiced pitch frames and the shift reported for edge extension.
 */
import { expect, test } from "vitest";

import {
    approachWithTolerance,
    meanQuantizePitch,
    meanQuantizeToGrid,
    quantizePitch,
    quantizeToGrid,
} from "./paramQuantize";

test("tolerance keeps near values and stops short of the target otherwise", () => {
    expect(approachWithTolerance(60.1, 60, 0.2)).toBe(60.1);
    expect(approachWithTolerance(60.5, 60, 0.2)).toBeCloseTo(60.2, 12);
    expect(approachWithTolerance(59.5, 60, 0.2)).toBeCloseTo(59.8, 12);
    expect(approachWithTolerance(59.5, 60, 0)).toBe(60);
});

test("grid quantization steps around the parameter default", () => {
    // Default 1, unit 0.5 → grid …, 0.5, 1, 1.5, …
    expect(quantizeToGrid([1.2, 0.7, 1.74], { defaultValue: 1, unit: 0.5, tolerance: 0 })).toEqual([
        1, 0.5, 1.5,
    ]);
    expect(quantizeToGrid([1.3], { defaultValue: 1, unit: 0.5, tolerance: 0.1 })[0]).toBeCloseTo(
        1.4,
        12,
    );
});

test("grid mean quantization shifts every frame by one delta", () => {
    const result = meanQuantizeToGrid([0.9, 1.1, 1.3], { defaultValue: 0, unit: 1, tolerance: 0 });
    expect(result.delta).toBeCloseTo(-0.1, 12);
    result.values.forEach((value, i) => expect(value).toBeCloseTo([0.8, 1, 1.2][i] ?? NaN, 12));
    // Nothing to measure: the caller keeps its previous delta.
    expect(meanQuantizeToGrid([], { defaultValue: 0, unit: 1, tolerance: 0 }).delta).toBeNull();
});

test("pitch quantization keeps unvoiced frames and snaps per frame scale", () => {
    expect(quantizePitch([60.4, 0, 61.6], "semitone", 0, () => "C")).toEqual([60, 0, 62]);
    const scales: string[] = [];
    // C major: 61 (C#) is not a degree, so it snaps to C or D.
    const out = quantizePitch([61.2, 0], "scale", 0, (i) => {
        scales.push(String(i));
        return "C";
    });
    expect([60, 62]).toContain(out[0]);
    expect(out[1]).toBe(0);
    expect(scales).toEqual(["0"]);
});

test("pitch mean quantization measures voiced frames only", () => {
    const result = meanQuantizePitch([0, 60.2, 60.4, 0], "semitone", 0, () => "C");
    expect(result.delta).toBeCloseTo(-0.3, 12);
    expect(result.values[0]).toBe(0);
    expect(result.values[1]).toBeCloseTo(59.9, 12);
    expect(result.values[2]).toBeCloseTo(60.1, 12);
    expect(result.values[3]).toBe(0);

    const unvoiced = [0, 0];
    const none = meanQuantizePitch(unvoiced, "scale", 0, () => {
        throw new Error("scale must not be read for an unvoiced range");
    });
    expect(none.delta).toBeNull();
    expect(none.values).toEqual([0, 0]);
    expect(none.values).not.toBe(unvoiced);
});
