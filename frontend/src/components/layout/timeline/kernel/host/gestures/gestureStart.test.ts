/**
 * Pure gesture decisions of the timeline kernel host: how a pending press upgrades
 * into each drag gesture, the shared drag thresholds, and preview de-duplication.
 */
import { describe, expect, it } from "vitest";

import { beginBoxSelectGesture, sameClipIdList } from "./boxSelect";
import { beginCrossfadeGripGesture } from "./crossfade";
import { beginFadeGesture } from "./fade";
import { beginGainGesture } from "./gain";
import type { PendingSelectGesture } from "./gestureTypes";
import { beginMoveGesture } from "./move";
import { beginSnapOffsetGesture, isSnapOffsetBelowStartThreshold } from "./snapOffset";
import {
    DRAG_THRESHOLD_PX,
    OVERLAP_DRAG_THRESHOLD_PX,
    isWithinDragThreshold,
    pendingDragThresholdPx,
} from "./thresholds";
import { beginTrimGesture } from "./trim";

function pending(overrides: Partial<PendingSelectGesture> = {}): PendingSelectGesture {
    return {
        kind: "pending-select",
        startClientX: 100,
        startClientY: 50,
        clipId: "b",
        region: "body",
        startPointerSec: 3,
        startPxPerSec: 40,
        startContentY: 70,
        originStartSec: 2,
        originTrackId: "track-1",
        lengthSec: 5,
        originFadeSec: 0.75,
        originSnapOffsetSec: 1.25,
        inactiveTakeId: null,
        pressSec: 3,
        selectionMods: {
            multiSelectToggleActive: false,
            rangeSelectActive: false,
            shouldPrimeSelection: true,
            altKeyDown: false,
            multiSelectToggleRaw: false,
            rangeSelectRaw: false,
        },
        headerControl: null,
        ...overrides,
    };
}

describe("pending press upgrades", () => {
    it("trims the pressed edge and starts from the original geometry", () => {
        const left = beginTrimGesture(pending({ region: "left-edge" }));
        expect(left).toMatchObject({
            kind: "clip-trim",
            edge: "left",
            originStartSec: 2,
            originLengthSec: 5,
            lastStartSec: 2,
            lastLengthSec: 5,
            startPxPerSec: 40,
        });
        expect(Number.isNaN(left.lastDeltaSec)).toBe(true);
        expect(beginTrimGesture(pending({ region: "right-edge" })).edge).toBe("right");
    });

    it("drags the pressed fade side starting from the effective fade length", () => {
        const fadeIn = beginFadeGesture(pending({ region: "fade-in-corner" }));
        expect(fadeIn).toMatchObject({ kind: "clip-fade", side: "in", lastFadeSec: 0.75 });
        expect(beginFadeGesture(pending({ region: "fade-out-corner" })).side).toBe("out");
    });

    it("moves the crossfade grip with the overlap partner as the earlier clip", () => {
        const grip = beginCrossfadeGripGesture(
            pending({ region: "crossfade-grip", clipId: "later", partnerClipId: "earlier" }),
        );
        expect(grip).toMatchObject({
            kind: "crossfade-grip",
            earlierClipId: "earlier",
            laterClipId: "later",
        });
        expect(beginCrossfadeGripGesture(pending({ region: "crossfade-grip" }))).toBeNull();
    });

    it("moves the snap offset from the pressed offset and has not moved yet", () => {
        const snap = beginSnapOffsetGesture(pending({ region: "snap-offset-handle" }));
        expect(snap).toMatchObject({ kind: "snap-offset-drag", originOffsetSec: 1.25 });
        expect(Number.isNaN(snap.lastOffsetSec)).toBe(true);
    });

    it("moves the clip starting on its origin track with zero delta", () => {
        expect(beginMoveGesture(pending())).toMatchObject({
            kind: "clip-drag",
            originTrackId: "track-1",
            lastTargetTrackId: "track-1",
            lastDeltaSec: 0,
            lastRawDeltaSec: 0,
            startClientX: 100,
        });
    });

    it("starts the gain knob drag inactive at the press point", () => {
        expect(beginGainGesture("c", 10, 20)).toEqual({
            kind: "gain-drag",
            clipId: "c",
            startClientX: 10,
            startClientY: 20,
            lastDeltaY: 0,
            started: false,
        });
    });

    it("starts a box selection inactive with an empty clip set", () => {
        expect(
            beginBoxSelectGesture({
                startClientX: 1,
                startClientY: 2,
                startPointerSec: 3,
                startContentY: 4,
                additive: true,
                toParamSelection: false,
            }),
        ).toEqual({
            kind: "box-select",
            startClientX: 1,
            startClientY: 2,
            startPointerSec: 3,
            startContentY: 4,
            additive: true,
            active: false,
            lastClipIds: [],
            mode: "normal",
            toParamSelection: false,
        });
    });
});

describe("drag thresholds", () => {
    it("treats a move exactly on the threshold radius as a drag", () => {
        expect(isWithinDragThreshold(3, 0, 4)).toBe(true);
        expect(isWithinDragThreshold(4, 0, 4)).toBe(false);
        expect(isWithinDragThreshold(3, 3, 4)).toBe(false);
    });

    it("uses the larger threshold for presses resolved inside an overlap", () => {
        expect(pendingDragThresholdPx(true)).toBe(OVERLAP_DRAG_THRESHOLD_PX);
        expect(pendingDragThresholdPx(false)).toBe(DRAG_THRESHOLD_PX);
        expect(pendingDragThresholdPx(undefined)).toBe(DRAG_THRESHOLD_PX);
    });

    it("starts the snap offset drag on horizontal movement only", () => {
        const snap = beginSnapOffsetGesture(pending({ region: "snap-offset-handle" }));
        expect(isSnapOffsetBelowStartThreshold(snap, 101)).toBe(true);
        expect(isSnapOffsetBelowStartThreshold(snap, 102)).toBe(false);
        expect(isSnapOffsetBelowStartThreshold({ ...snap, lastOffsetSec: 1 }, 100)).toBe(false);
    });
});

describe("box selection de-duplication", () => {
    it("re-reports only when the ordered clip set changes", () => {
        expect(sameClipIdList(["a", "b"], ["a", "b"])).toBe(true);
        expect(sameClipIdList(["b", "a"], ["a", "b"])).toBe(false);
        expect(sameClipIdList(["a"], ["a", "b"])).toBe(false);
        expect(sameClipIdList([], [])).toBe(true);
    });
});
