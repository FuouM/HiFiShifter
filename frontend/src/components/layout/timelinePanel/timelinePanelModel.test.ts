import { describe, expect, it } from "vitest";

import { NEW_TRACK_SENTINEL } from "../timeline/constants";
import { defaultFadeDirFor, FADE_PRESETS } from "../timeline/reaperFade";
import { buildLoopToggleUpdates } from "./clipContextActions";
import { cycledFadePatch } from "./fadeShapeCycle";
import {
    buildKernelDropPreviewProp,
    buildKernelGhostProp,
    buildNewTrackDropProp,
} from "./kernelOverlayProps";

describe("buildLoopToggleUpdates", () => {
    const clips = [
        { id: "a", playbackRate: 2, sourceStartSec: 1, lengthSec: 3 },
        { id: "r", reversed: true, playbackRate: 2, sourceStartSec: 1, lengthSec: 3 },
        { id: "z", playbackRate: 0, lengthSec: 4 },
    ];

    it("re-derives the source end only when turning loop off on forward clips", () => {
        expect(buildLoopToggleUpdates(clips, ["a", "r", "z", "missing"], false)).toEqual([
            { clipId: "a", loopEnabled: false, sourceEndSec: 7 },
            { clipId: "r", loopEnabled: false },
            { clipId: "z", loopEnabled: false, sourceEndSec: 4 },
            { clipId: "missing", loopEnabled: false },
        ]);
        expect(buildLoopToggleUpdates(clips, ["a"], true)).toEqual([
            { clipId: "a", loopEnabled: true },
        ]);
    });
});

describe("cycledFadePatch", () => {
    it("moves one side to the next preset with its default curvature, wrapping at the end", () => {
        const first = FADE_PRESETS[0].shape;
        const second = FADE_PRESETS[1].shape;
        expect(cycledFadePatch({ fadeInShape: first }, "in")).toEqual({
            fadeInShape: second,
            fadeInDir: defaultFadeDirFor(second, false),
        });
        const last = FADE_PRESETS[FADE_PRESETS.length - 1].shape;
        expect(cycledFadePatch({ fadeOutShape: last }, "out")).toEqual({
            fadeOutShape: first,
            fadeOutDir: defaultFadeDirFor(first, true),
        });
    });
});

describe("kernel overlay props", () => {
    it("tints ghost items by their track colour and falls back to the clip background", () => {
        const ghost = buildKernelGhostProp(
            [
                { key: "1", leftPx: 0, widthPx: 10, trackId: "colored" },
                { key: "2", leftPx: 5, widthPx: 10, trackId: "plain" },
            ],
            [{ id: "colored", color: "#4a8fd1" }, { id: "plain" }],
            false,
            800,
            300,
        );
        expect(ghost?.contentWidth).toBe(800);
        expect(ghost?.items[0].headerBackground).toContain("color-mix(in oklab");
        expect(ghost?.items[1].headerBackground).toBe("var(--qt-clip-bg)");
        expect(buildKernelGhostProp(null, [], false, 1, 1)).toBeUndefined();
    });

    it("previews a drop at one second when the duration is unknown", () => {
        expect(
            buildKernelDropPreviewProp(
                { trackId: null, fileName: "a.wav", startSec: 2, durationSec: 0 },
                50,
                900,
                200,
            ),
        ).toEqual({
            leftPx: 100,
            widthPx: 50,
            trackId: null,
            fileName: "a.wav",
            contentWidth: 900,
            contentHeight: 200,
        });
        expect(buildKernelDropPreviewProp(null, 50, 900, 200)).toBeUndefined();
    });

    it("lists only clips parked on the new-track sentinel", () => {
        const clips = [
            { id: "x", trackId: NEW_TRACK_SENTINEL, startSec: 1, lengthSec: 2 },
            { id: "y", trackId: "t1", startSec: 1, lengthSec: 2 },
        ];
        expect(buildNewTrackDropProp(true, clips, 10, 500)).toEqual({
            items: [{ key: "x", leftPx: 10, widthPx: 20 }],
            contentWidth: 500,
        });
        expect(buildNewTrackDropProp(false, clips, 10, 500)).toBeUndefined();
    });
});
