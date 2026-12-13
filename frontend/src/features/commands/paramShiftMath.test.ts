import { describe, expect, it } from "vitest";
import { applyParamShift, planParamShiftWindow } from "./paramShiftMath";

describe("planParamShiftWindow", () => {
    it("reads exactly the selection when smoothing is off", () => {
        const plan = planParamShiftWindow(0.1, 0.2, 0);
        expect(plan).toMatchObject({
            startFrame: 20,
            frameCount: 20,
            extStart: 20,
            extCount: 20,
            selOffset: 0,
            transitionFrames: 0,
        });
    });

    it("widens the read window by half the transition on both sides", () => {
        const plan = planParamShiftWindow(0.1, 0.2, 50);
        expect(plan).toMatchObject({
            transitionFrames: 5,
            halfSpan: 2.5,
            extStart: 17,
            extCount: 26,
            selOffset: 3,
        });
    });

    it("clamps the window at frame 0 and the smoothness to 100", () => {
        const plan = planParamShiftWindow(0, 0.1, 400);
        expect(plan.smoothness).toBe(100);
        expect(plan.extStart).toBe(0);
        expect(plan.selOffset).toBe(0);
    });
});

describe("applyParamShift", () => {
    it("offsets only the selected frames when smoothing is off", () => {
        const plan = { ...planParamShiftWindow(0.1, 0.2, 0), frameCount: 3, selOffset: 1 };
        expect(applyParamShift([1, 1, 1, 1, 1], plan, 2, false)).toEqual([1, 3, 3, 3, 1]);
    });

    it("returns null when the backend returned no or too few frames", () => {
        const plan = { ...planParamShiftWindow(0.1, 0.2, 0), selOffset: 4 };
        expect(applyParamShift([], plan, 1, false)).toBeNull();
        expect(applyParamShift([0, 0, 0], plan, 1, false)).toBeNull();
    });

    it("blends the edges into the untouched neighbours", () => {
        const plan = planParamShiftWindow(0.1, 0.2, 50);
        const before = new Array<number>(plan.extCount).fill(0);
        const after = applyParamShift(before, plan, 10, false);
        expect(after).not.toBeNull();
        const edited = after as number[];
        // Frame just outside the selection moves part of the way, not all of it.
        const outside = edited[plan.selOffset - 1];
        expect(outside).toBeGreaterThan(0);
        expect(outside).toBeLessThan(10);
        // Middle of the selection gets the full offset.
        expect(edited[plan.selOffset + Math.floor(plan.frameCount / 2)]).toBeCloseTo(10, 6);
    });

    it("ignores unvoiced pitch frames when measuring the change", () => {
        const plan = planParamShiftWindow(0.1, 0.2, 50);
        // Every selected pitch frame is unvoiced (0): no measurable mean change,
        // so the edges are not blended at all.
        const before = new Array<number>(plan.extCount).fill(0);
        const after = applyParamShift(before, plan, 10, true) as number[];
        expect(after[plan.selOffset - 1]).toBe(0);
        expect(after[plan.selOffset]).toBe(10);
    });
});
