import { describe, expect, it } from "vitest";

import { DYN_FOLLOW_ORIG } from "../paramRanges";
import { buildUploadSegments } from "./commitBaseSource";

describe("buildUploadSegments", () => {
    const pieces = [{ startFrame: 10, endFrame: 12, values: [0.5, 0.6, 0.7] }];

    it("uploads the edited values unchanged for non-dyn params", () => {
        // A frame the sentinel map marks is uploaded as absent, whatever the param.
        expect(buildUploadSegments("pitch", pieces, () => true)).toEqual([
            { startFrame: 10, values: [0.5, 0.6, 0.7], present: [false, false, false] },
        ]);
    });

    it("uploads dyn values unchanged when no sentinel map is known", () => {
        expect(buildUploadSegments("dyn", pieces)).toEqual([
            { startFrame: 10, values: [0.5, 0.6, 0.7], present: [true, true, true] },
        ]);
    });

    it("restores never-drawn dyn frames to the follow-original sentinel without touching the local piece", () => {
        const segments = buildUploadSegments("dyn", pieces, (frame) => frame === 11);
        expect(segments).toEqual([
            { startFrame: 10, values: [0.5, DYN_FOLLOW_ORIG, 0.7], present: [true, false, true] },
        ]);
        expect(pieces[0].values).toEqual([0.5, 0.6, 0.7]);
    });
});
