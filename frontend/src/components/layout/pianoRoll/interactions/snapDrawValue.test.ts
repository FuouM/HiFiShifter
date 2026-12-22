import { describe, expect, it } from "vitest";

import { CHILD_PITCH_OFFSET_CENTS_PREFIX } from "../childPitchOffsetParams";
import { snapDrawValue, type DrawValueSnapOptions } from "./snapDrawValue";

const base: DrawValueSnapOptions = {
    pitchSnapEnabled: true,
    pitchSnapUnit: "semitone",
    projectScale: undefined,
    scaleAtSec: undefined,
    pitchSnapToleranceCents: 0,
    midiSnapPitchAtSec: undefined,
    editParam: "pitch",
    paramView: null,
};

describe("snapDrawValue", () => {
    it("snaps pitch to the nearest semitone when snapping is on", () => {
        expect(snapDrawValue(60.4, false, undefined, base)).toBe(60);
        expect(snapDrawValue(60.6, false, undefined, base)).toBe(61);
    });

    it("treats the toggle modifier as XOR with the snap setting", () => {
        expect(snapDrawValue(60.4, true, undefined, base)).toBe(60.4);
        const off = { ...base, pitchSnapEnabled: false };
        expect(snapDrawValue(60.4, false, undefined, off)).toBe(60.4);
        expect(snapDrawValue(60.4, true, undefined, off)).toBe(60);
    });

    it("keeps values inside the tolerance and clamps the rest to its edge", () => {
        const tolerant = { ...base, pitchSnapToleranceCents: 20 };
        expect(snapDrawValue(60.15, false, undefined, tolerant)).toBe(60.15);
        expect(snapDrawValue(60.4, false, undefined, tolerant)).toBeCloseTo(60.2);
        expect(snapDrawValue(59.6, false, undefined, tolerant)).toBeCloseTo(59.8);
    });

    it("leaves non-pitch params alone and snaps child pitch offsets to whole semitones", () => {
        expect(snapDrawValue(0.37, false, undefined, { ...base, editParam: "dyn" })).toBe(0.37);
        const childParam = `${CHILD_PITCH_OFFSET_CENTS_PREFIX}child`;
        expect(snapDrawValue(160, false, undefined, { ...base, editParam: childParam })).toBe(200);
    });
});
