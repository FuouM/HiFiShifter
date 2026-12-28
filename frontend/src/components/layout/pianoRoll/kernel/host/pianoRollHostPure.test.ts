/**
 * Unit tests for the pure helpers extracted from the piano-roll kernel host:
 * block frame layout (hit rects + culling), axis text requests, scale-segment projection,
 * and the small state helpers.
 */
import { describe, expect, it } from "vitest";

import { createTimelineAxis } from "../../../renderKernel/timelineAxis";
import { PIANO_ROLL_VERTICAL_SCROLL_RANGE_PX } from "../scroll/verticalValueScroll";
import { resolveParamBlockLayout } from "./pianoRollHostBlockLayout";
import { buildAxisTextRequests } from "./pianoRollHostSceneGeometry";
import { resolveAxisWidthPx, shouldWrite, verticalExtraHeightPx } from "./pianoRollHostState";
import { projectScaleSegments } from "./pianoRollHostView";
import type { PianoRollGridSpec, PianoRollParamBlockSpec } from "./pianoRollKernelData";

const RGBA = [1, 1, 1, 1] as const;
const HEIGHT = 400;
/** value 0 → bottom, value 1 → top. */
const linearValueToY = (value: number, heightPx: number) => (1 - value) * heightPx;

function block(
    id: string,
    startSec: number,
    endSec: number,
    frameCenterValue: number,
): PianoRollParamBlockSpec["blocks"][number] {
    return { id, startSec, endSec, frameCenterValue, selected: false, grouped: false };
}

function blockSpec(blocks: PianoRollParamBlockSpec["blocks"]): PianoRollParamBlockSpec {
    return {
        valueMin: 0,
        valueMax: 1,
        param: "volume",
        valueToY: linearValueToY,
        blocks,
        seams: [],
        borderRgba: RGBA,
        selectedRgba: RGBA,
        groupedRgba: RGBA,
    };
}

describe("resolveParamBlockLayout", () => {
    const axis = createTimelineAxis({
        pxPerSec: 100,
        scrollLeftPx: 0,
        viewportWidthPx: 1000,
        dpr: 1,
    });

    function layout(blocks: PianoRollParamBlockSpec["blocks"]) {
        return resolveParamBlockLayout({
            spec: blockSpec(blocks),
            renderFrame: null,
            samples: null,
            liveView: { center: 0.5, span: 1 },
            axis,
            viewportHeightPx: HEIGHT,
            gridValueToY: undefined,
        });
    }

    it("skips blocks outside the visible time window", () => {
        const result = layout([block("in", 1, 2, 0.5), block("out", 20, 21, 0.5)]);
        expect(result.hitRects.map((rect) => rect.id)).toEqual(["in"]);
        expect(result.drawableBlocks.map((entry) => entry.id)).toEqual(["in"]);
    });

    it("keeps vertically off-screen blocks for hit tests but drops them from drawing", () => {
        const result = layout([block("visible", 1, 2, 0.5), block("above", 3, 4, 5)]);
        expect(result.hitRects.map((rect) => rect.id)).toEqual(["visible", "above"]);
        expect(result.drawableBlocks.map((entry) => entry.id)).toEqual(["visible"]);
    });

    it("projects the block center through the spec's valueToY", () => {
        const [rect] = layout([block("a", 1, 2, 0.25)]).hitRects;
        expect(rect.centerYPx).toBe(linearValueToY(0.25, HEIGHT));
        expect(rect.averageValue).toBe(0.25);
        expect(rect.centerYPx).toBeGreaterThanOrEqual(rect.topPx);
        expect(rect.centerYPx).toBeLessThanOrEqual(rect.topPx + rect.heightPx);
    });
});

function gridSpec(overrides: Partial<PianoRollGridSpec>): PianoRollGridSpec {
    return {
        kind: "pitch",
        view: { center: 60, span: 12 },
        absMin: 0,
        absMax: 127,
        valueToY: (value, heightPx) => heightPx - (value - 54) * (heightPx / 12),
        strongRgba: RGBA,
        weakRgba: RGBA,
        ...overrides,
    };
}

describe("buildAxisTextRequests", () => {
    it("emits one key label per visible semitone for pitch", () => {
        const requests = buildAxisTextRequests({
            spec: gridSpec({
                whiteKeyLabelRgba: RGBA,
                blackKeyLabelRgba: RGBA,
                cLabelRgba: RGBA,
            }),
            view: { center: 60, span: 12 },
            viewportHeightPx: 240,
            axisWidthPx: 56,
            dpr: 1,
        });
        expect(requests).toHaveLength(12);
        const c4 = requests.find((request) => request.fontKey.startsWith("bold"));
        expect(c4?.x).toBe(4);
    });

    it("returns nothing for pitch without label colors", () => {
        expect(
            buildAxisTextRequests({
                spec: gridSpec({}),
                view: { center: 60, span: 12 },
                viewportHeightPx: 240,
                axisWidthPx: 56,
                dpr: 1,
            }),
        ).toEqual([]);
    });

    it("omits key names when keys are shorter than 6px", () => {
        const requests = buildAxisTextRequests({
            spec: gridSpec({
                whiteKeyLabelRgba: RGBA,
                blackKeyLabelRgba: RGBA,
                cLabelRgba: RGBA,
            }),
            view: { center: 60, span: 12 },
            viewportHeightPx: 60,
            axisWidthPx: 56,
            dpr: 1,
        });
        expect(requests).toEqual([]);
    });
});

describe("projectScaleSegments", () => {
    it("projects seconds to viewport x and reads the axis only when segments exist", () => {
        let axisReads = 0;
        const getAxis = () => {
            axisReads += 1;
            return createTimelineAxis({
                pxPerSec: 10,
                scrollLeftPx: 5,
                viewportWidthPx: 500,
                dpr: 1,
            });
        };
        expect(projectScaleSegments(gridSpec({}), getAxis)).toEqual([]);
        expect(axisReads).toBe(0);
        const projected = projectScaleSegments(
            gridSpec({ scaleSegments: [{ startSec: 1, endSec: 2, notes: [0, 2] }] }),
            getAxis,
        );
        expect(axisReads).toBe(1);
        expect(projected).toEqual([{ x0: 5, x1: 15, notes: [0, 2] }]);
    });
});

describe("host state helpers", () => {
    it("shouldWrite treats NaN previous as needing a write", () => {
        expect(shouldWrite(0, Number.NaN)).toBe(true);
        expect(shouldWrite(1, 1.005)).toBe(false);
        expect(shouldWrite(300, 0, 256)).toBe(true);
    });

    it("resolveAxisWidthPx falls back to 56 for invalid input", () => {
        expect(resolveAxisWidthPx(undefined)).toBe(56);
        expect(resolveAxisWidthPx(0)).toBe(56);
        expect(resolveAxisWidthPx(Number.NaN)).toBe(56);
        expect(resolveAxisWidthPx(72)).toBe(72);
    });

    it("verticalExtraHeightPx keeps maxScrollTop at the fixed range", () => {
        expect(verticalExtraHeightPx(300) - 300).toBe(PIANO_ROLL_VERTICAL_SCROLL_RANGE_PX);
    });
});
