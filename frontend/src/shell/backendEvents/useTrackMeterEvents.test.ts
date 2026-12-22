import { describe, expect, it } from "vitest";
import { parseTrackMeters, sameMeterContents } from "./useTrackMeterEvents";

describe("track meter payloads", () => {
    it("drops entries without an id and clamps invalid values to 0", () => {
        expect(
            parseTrackMeters({
                tracks: [
                    { trackId: "a", peakLinear: -1, maxPeakLinear: Number.NaN, clipped: true },
                    { peakLinear: 1 },
                    { trackId: "", peakLinear: 1 },
                ],
            }),
        ).toEqual({ a: { peakLinear: 0, maxPeakLinear: 0, clipped: true } });
    });

    it("compares contents independent of key order", () => {
        const a = { peakLinear: 0.5, maxPeakLinear: 0.7, clipped: false };
        const b = { peakLinear: 0.1, maxPeakLinear: 0.2, clipped: false };
        expect(sameMeterContents({ x: a, y: b }, { y: { ...b }, x: { ...a } })).toBe(true);
        expect(sameMeterContents({ x: a }, { x: { ...a, clipped: true } })).toBe(false);
        expect(sameMeterContents({ x: a }, { z: a })).toBe(false);
        expect(sameMeterContents({ x: a }, { x: a, y: b })).toBe(false);
    });
});
