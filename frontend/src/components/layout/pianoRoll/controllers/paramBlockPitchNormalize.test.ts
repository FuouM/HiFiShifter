/**
 * "Normalize block pitch" curve preparation: which windows are read, which are written,
 * and which mode center the shift uses.
 */
import { expect, test, vi } from "vitest";

import { preparePitchNormalizeSegments } from "./paramBlockPitchNormalize";

test("shifts each range to the nearest semitone of the block center", async () => {
    const fetchCurve = vi.fn(async (startFrame: number) => ({
        startFrame,
        values: [60.3, 0, 60.5],
    }));
    const segments = await preparePitchNormalizeSegments({
        ranges: [{ startFrame: 10, frameCount: 3 }],
        modeCenter: 60.3,
        fetchCurve,
    });
    expect(fetchCurve).toHaveBeenCalledWith(10, 12);
    expect(segments).toHaveLength(1);
    expect(segments[0]?.startFrame).toBe(10);
    const [a, unvoiced, b] = segments[0]?.values ?? [];
    expect(a).toBeCloseTo(60, 9);
    expect(unvoiced).toBe(0);
    expect(b).toBeCloseTo(60.2, 9);
});

test("ranges that are already on a semitone are not rewritten", async () => {
    const segments = await preparePitchNormalizeSegments({
        ranges: [
            { startFrame: 0, frameCount: 2 },
            { startFrame: 5, frameCount: 2 },
        ],
        modeCenter: 62,
        fetchCurve: async (startFrame) => ({ startFrame, values: [62, 62] }),
    });
    expect(segments).toEqual([]);
});

test("without a block center, the first voiced frame read sets it for every range", async () => {
    const curves: Record<number, number[]> = { 0: [0, 61.2, 70], 8: [61.2] };
    const segments = await preparePitchNormalizeSegments({
        ranges: [
            { startFrame: 0, frameCount: 3 },
            { startFrame: 8, frameCount: 1 },
        ],
        modeCenter: null,
        fetchCurve: async (startFrame) => ({ startFrame, values: curves[startFrame] ?? [] }),
    });
    expect(segments.map((segment) => segment.startFrame)).toEqual([0, 8]);
    expect(segments[0]?.values[1]).toBeCloseTo(61, 9);
    expect(segments[0]?.values[2]).toBeCloseTo(69.8, 9);
    expect(segments[1]?.values[0]).toBeCloseTo(61, 9);
});

test("read windows are clamped to frame 0 and to at least one frame", async () => {
    const fetchCurve = vi.fn(async (startFrame: number) => ({ startFrame, values: [] }));
    await preparePitchNormalizeSegments({
        ranges: [
            { startFrame: -5, frameCount: 3 },
            { startFrame: 10, frameCount: 0 },
        ],
        modeCenter: 60,
        fetchCurve,
    });
    expect(fetchCurve.mock.calls).toEqual([
        [0, 0],
        [10, 10],
    ]);
});
