import { describe, expect, it } from "vitest";

import type { TempoMap, TempoPoint } from "../../../../utils/tempoMap";
import {
    collectVisibleTempoFlags,
    isTempoFlagFullyOffscreen,
    previousTimeSignatureAt,
    resolveTempoBaseFallback,
    scaleLikeLabel,
} from "./tempoFlagText";

function point(id: string, positionSec: number, extra: Partial<TempoPoint> = {}): TempoPoint {
    return { id, positionSec, bpm: 120, timeSignature: null, scale: null, ...extra } as TempoPoint;
}

const map: TempoMap = {
    points: [
        point("a", 0, { timeSignature: { numerator: 3, denominator: 4 } }),
        point("b", 10, { bpm: 90, timeSignature: { numerator: 7, denominator: 8 } }),
        point("c", 20),
    ],
};

describe("scaleLikeLabel", () => {
    it("uses the name for custom note arrays and null for empty input", () => {
        expect(scaleLikeLabel(null)).toBeNull();
        expect(scaleLikeLabel([0, 2, 4], "Mine")).toBe("Mine");
        expect(scaleLikeLabel([0, 2, 4])).toBeNull();
    });
});

describe("resolveTempoBaseFallback", () => {
    const fallback = { bpm: 100, beatsPerBar: 4, denominator: 4 };
    it("takes the first point of an existing map, else the project fallback", () => {
        expect(resolveTempoBaseFallback(map, fallback)).toEqual({
            bpm: 120,
            beatsPerBar: 3,
            denominator: 4,
        });
        expect(resolveTempoBaseFallback(null, fallback)).toBe(fallback);
        expect(resolveTempoBaseFallback({ points: [] }, fallback)).toBe(fallback);
    });
});

describe("previousTimeSignatureAt", () => {
    it("returns the project record at time zero or without a map", () => {
        expect(previousTimeSignatureAt(map, 0, 5, 8)).toEqual({ numerator: 5, denominator: 8 });
        expect(previousTimeSignatureAt(null, 12, 6, undefined)).toEqual({
            numerator: 6,
            denominator: 4,
        });
    });

    it("returns the signature in effect before the position, including past the last point", () => {
        expect(previousTimeSignatureAt(map, 10, 4, 4)).toEqual({ numerator: 3, denominator: 4 });
        // Past the last point: the last point's effective signature (follows b's 7/8).
        expect(previousTimeSignatureAt(map, 30, 4, 4)).toEqual({ numerator: 7, denominator: 8 });
    });
});

describe("collectVisibleTempoFlags", () => {
    it("keeps flags within the viewport plus buffers and marks the first point", () => {
        const flags = collectVisibleTempoFlags(map, 0, 500, 10);
        expect(flags.map((f) => [f.point.id, f.left, f.isFirst, f.index])).toEqual([
            ["a", 0, true, 0],
            ["b", 100, false, 1],
            ["c", 200, false, 2],
        ]);
        // Viewport far to the right: only flags inside [scroll - buffer - 220, ...] remain.
        const far = collectVisibleTempoFlags(map, 2000, 500, 10);
        expect(far).toEqual([]);
    });
});

describe("isTempoFlagFullyOffscreen", () => {
    it("is true only when the whole label lies left of the scroll position", () => {
        const p = map.points[1];
        expect(isTempoFlagFullyOffscreen(p, 100, 100)).toBe(false);
        expect(isTempoFlagFullyOffscreen(p, 100, 10_000)).toBe(true);
    });
});
