import { describe, expect, it } from "vitest";

import type { ParamViewSegment } from "../types";
import { buildMorphDenseValues, buildMorphOverlays } from "./morphOverlay";

function view(edit: number[], startFrame = 100, stride = 1): ParamViewSegment {
    return {
        key: "k",
        framePeriodMs: 5,
        startFrame,
        stride,
        referenceKind: "source_curve",
        orig: edit.slice(),
        edit,
    };
}

describe("buildMorphOverlays", () => {
    it("returns null without a selection or curve data", () => {
        expect(buildMorphOverlays(null, view([60, 61]), "pitch")).toBeNull();
        expect(buildMorphOverlays([], view([60, 61]), "pitch")).toBeNull();
        expect(buildMorphOverlays([{ startFrame: 100, frameCount: 2 }], null, "pitch")).toBeNull();
    });

    it("builds one overlay per non-empty range, with control points at the thirds", () => {
        const pv = view([60, 0, 62, 64, 70, 70, 70]);
        const overlays = buildMorphOverlays(
            [
                { startFrame: 100, frameCount: 4 },
                { startFrame: 104, frameCount: 0 },
                { startFrame: 104, frameCount: 3 },
            ],
            pv,
            "pitch",
        );
        expect(overlays).toHaveLength(2);
        const [first] = overlays!;
        expect(first.selectionStartFrame).toBe(100);
        expect(first.selectionEndFrame).toBe(103);
        expect(first.baselineValues).toEqual([60, 0, 62, 64]);
        // Unvoiced pitch frames (0) do not pull the mean down.
        expect(first.meanValue).toBe(62);
        expect(first.points.map((p) => [p.kind, p.frame])).toEqual([
            ["left", 100],
            ["mid1", 101],
            ["mid2", 102],
            ["right", 103],
        ]);
        expect(first.points.every((p) => p.value === 62)).toBe(true);
    });

    it("uses the geometric mean as the dyn pivot", () => {
        const [overlay] = buildMorphOverlays(
            [{ startFrame: 100, frameCount: 2 }],
            view([1, 4]),
            "dyn",
        )!;
        expect(overlay.meanValue).toBeCloseTo(2);
    });
});

describe("buildMorphDenseValues", () => {
    it("is the identity while every control point sits on the mean", () => {
        const [overlay] = buildMorphOverlays(
            [{ startFrame: 100, frameCount: 4 }],
            view([60, 0, 62, 64]),
            "pitch",
        )!;
        const packed = buildMorphDenseValues(overlay, 1, "pitch");
        expect(packed).toEqual({ startFrame: 100, endFrame: 103, dense: [60, 0, 62, 64] });
    });

    it("shifts pitch additively but keeps unvoiced frames at 0", () => {
        const [overlay] = buildMorphOverlays(
            [{ startFrame: 100, frameCount: 4 }],
            view([60, 0, 62, 64]),
            "pitch",
        )!;
        const raised = { ...overlay, points: overlay.points.map((p) => ({ ...p, value: 65 })) };
        expect(buildMorphDenseValues(raised, 1, "pitch").dense).toEqual([63, 0, 65, 67]);
    });

    it("scales dyn multiplicatively and leaves silent frames silent", () => {
        const [overlay] = buildMorphOverlays(
            [{ startFrame: 100, frameCount: 3 }],
            view([1, 0, 4]),
            "dyn",
        )!;
        const doubled = {
            ...overlay,
            meanValue: 2,
            points: overlay.points.map((p) => ({ ...p, value: 4 })),
        };
        expect(buildMorphDenseValues(doubled, 1, "dyn").dense).toEqual([2, 0, 8]);
    });
});
