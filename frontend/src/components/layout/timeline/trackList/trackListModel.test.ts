import { describe, expect, it } from "vitest";

import type { TrackInfo } from "../../../../features/session/sessionTypes";
import {
    aggregateTrackMeters,
    computeDropSpec,
    formatPeakLabel,
    meterHeightPercent,
    meterZoneClass,
    resolveTrackMeterDisplay,
    siblingsOf,
    trackAtClientY,
    wouldCreateCycle,
} from "./trackListModel";

function track(id: string, parentId: string | null = null, depth = 0): TrackInfo {
    return { id, name: id, parentId, depth } as TrackInfo;
}

// a, a1 (child of a), b
const tracks = [track("a"), track("a1", "a", 1), track("b")];
const parentById = new Map(tracks.map((tr) => [tr.id, tr.parentId ?? null]));
const ROW = 40;
const list = { top: 100, left: 0, scrollTop: 0 };

describe("meter helpers", () => {
    it("maps peaks to height, label and zone", () => {
        expect(meterHeightPercent(0)).toBe(0);
        expect(meterHeightPercent(10 ** (3 / 20))).toBeCloseTo(100);
        expect(formatPeakLabel(0, false)).toBe("-inf");
        expect(formatPeakLabel(0.5, false)).toBe("-6.0");
        expect(formatPeakLabel(2, false)).toBe("+6.0");
        expect(meterZoneClass(1, false)).toBe("is-clip");
        expect(meterZoneClass(0.6, false)).toBe("is-hot");
        expect(meterZoneClass(0.2, false)).toBe("is-warn");
        expect(meterZoneClass(0.01, false)).toBe("");
    });
});

describe("aggregateTrackMeters / resolveTrackMeterDisplay", () => {
    it("lifts child peaks into parents and divides children by ancestor gain", () => {
        const aggregated = aggregateTrackMeters(tracks, {
            a: { peakLinear: 0.1, maxPeakLinear: 0.1, clipped: false },
            a1: { peakLinear: 0.5, maxPeakLinear: 0.8, clipped: true },
        });
        expect(aggregated.a).toEqual({ peakLinear: 0.5, maxPeakLinear: 0.8, clipped: true });
        expect(aggregated.b).toEqual({ peakLinear: 0, maxPeakLinear: 0, clipped: false });

        const display = resolveTrackMeterDisplay(tracks, aggregated, { a: 0.5 }, parentById);
        expect(display.a).toBe(aggregated.a);
        expect(display.a1).toEqual({ peakLinear: 1, maxPeakLinear: 1.6, clipped: true });
    });
});

describe("tree helpers", () => {
    it("lists siblings and detects nesting cycles", () => {
        expect(siblingsOf(tracks, null)).toEqual(["a", "b"]);
        expect(siblingsOf(tracks, "a")).toEqual(["a1"]);
        expect(wouldCreateCycle(parentById, "a", "a1")).toBe(true);
        expect(wouldCreateCycle(parentById, "b", "a1")).toBe(false);
    });

    it("resolves the row under a client y, clamping above the list to the first row", () => {
        expect(trackAtClientY(tracks, ROW, null, 0)).toEqual({ track: null, yInRow: 0, index: -1 });
        expect(trackAtClientY(tracks, ROW, list, 50)).toMatchObject({ index: 0, yInRow: 0 });
        expect(trackAtClientY(tracks, ROW, list, 150)).toMatchObject({ index: 1, yInRow: 10 });
        expect(trackAtClientY(tracks, ROW, list, 300).track).toBeNull();
    });
});

describe("computeDropSpec", () => {
    const base = { tracks, parentById, rowHeight: ROW, list };

    it("drops above the list at the top and below the rows at the root end", () => {
        expect(
            computeDropSpec({ ...base, draggingTrackId: "b", clientX: 10, clientY: 50 }),
        ).toEqual({ parentTrackId: null, targetIndex: 0, mode: "reorder" });
        expect(
            computeDropSpec({ ...base, draggingTrackId: "a", clientX: 10, clientY: 400 }),
        ).toEqual({ parentTrackId: null, targetIndex: 1, mode: "reorder" });
    });

    it("nests when the pointer is far right over another track", () => {
        expect(
            computeDropSpec({ ...base, draggingTrackId: "a", clientX: 200, clientY: 185 }),
        ).toEqual({ parentTrackId: "b", targetIndex: 0, mode: "nest" });
    });

    it("refuses to nest a track under its own descendant", () => {
        expect(
            computeDropSpec({ ...base, draggingTrackId: "a", clientX: 200, clientY: 145 }),
        ).toEqual({ parentTrackId: null, targetIndex: 1, mode: "reorder" });
    });

    it("inserts after the row in its lower edge zone; copy mode keeps the source", () => {
        expect(
            computeDropSpec({ ...base, draggingTrackId: "a", clientX: 10, clientY: 218 }),
        ).toEqual({ parentTrackId: null, targetIndex: 1, mode: "reorder" });
        expect(
            computeDropSpec({
                ...base,
                draggingTrackId: "a",
                clientX: 10,
                clientY: 218,
                copyMode: true,
            }),
        ).toEqual({ parentTrackId: null, targetIndex: 2, mode: "reorder" });
    });
});
