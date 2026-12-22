import { describe, expect, it } from "vitest";

import { buildAdjacentRightLookup, prepareClip, type PrepareClipArgs } from "./prepareClip.js";
import type { TimelineCanvasClip } from "./types.js";

function clip(overrides: Partial<TimelineCanvasClip> = {}): TimelineCanvasClip {
    return {
        id: "c1",
        trackId: "t1",
        leftPx: 100,
        topPx: 0,
        widthPx: 200,
        heightPx: 60,
        headerHeightPx: 18,
        fadeInPx: 0,
        fadeOutPx: 0,
        fadeInShape: 0,
        fadeOutShape: 0,
        fadeInDir: 0,
        fadeOutDir: 0,
        selected: false,
        muted: false,
        gain: 1,
        playbackRate: 1,
        name: "clip",
        ...overrides,
    };
}

function args(overrides: Partial<PrepareClipArgs> = {}): PrepareClipArgs {
    return {
        fontFamily: "sans-serif",
        darkMode: false,
        seamColor: "#123456",
        hasAdjacentRight: () => false,
        ...overrides,
    };
}

describe("buildAdjacentRightLookup", () => {
    it("matches a same-track left edge within 0.5px only", () => {
        const lookup = buildAdjacentRightLookup([
            { trackId: "a", leftPx: 300 },
            { trackId: "a", leftPx: 100 },
            { trackId: "b", leftPx: 500 },
        ]);
        expect(lookup("a", 300.4)).toBe(true);
        expect(lookup("a", 299.6)).toBe(true);
        expect(lookup("a", 300.6)).toBe(false);
        expect(lookup("a", 500)).toBe(false);
        expect(lookup("b", 500)).toBe(true);
        expect(lookup("missing", 100)).toBe(false);
    });
});

describe("prepareClip", () => {
    it("adds a seam fill inside the clip rectangle when the right edge touches a neighbour", () => {
        const item = prepareClip(clip(), args({ hasAdjacentRight: (_, edge) => edge === 300 }));
        expect(item.hasSeam).toBe(true);
        const seam = item.fills.find((op) => op.style === "#123456");
        expect(seam).toMatchObject({ x: 299.5, w: 0.5, h: 60 });
    });

    it("marks overlapping and group-active clips as batch barriers", () => {
        expect(prepareClip(clip(), args()).barrier).toBe(false);
        expect(prepareClip(clip({ leadingOverlapPx: 20 }), args()).barrier).toBe(true);
        expect(
            prepareClip(clip({ groupId: "g" }), args({ activeGroupIds: new Set(["g"]) })).barrier,
        ).toBe(true);
    });

    it("keeps group-active clips off GL unless the outline-over-GL mode is on", () => {
        const glBodies = { render: () => {} } as unknown as PrepareClipArgs["glBodies"];
        const active = { activeGroupIds: new Set(["g"]), glBodies };
        expect(prepareClip(clip({ groupId: "g" }), args(active)).useGl).toBe(false);
        expect(
            prepareClip(clip({ groupId: "g" }), args({ ...active, groupOutlineOverGl: true }))
                .useGl,
        ).toBe(true);
        expect(prepareClip(clip(), args()).useGl).toBe(false);
    });
});
