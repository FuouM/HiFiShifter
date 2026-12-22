import { describe, expect, it } from "vitest";
import type { TempoMap } from "../../../utils/tempoMap/types";
import {
    canRemoveSelectedTrack,
    quantizeDefaultUnit,
    setToDefaultValue,
    tempoMapAffectsProjectScale,
    withCheck,
    type MenuBarSession,
} from "./menuModel";

type Tracks = MenuBarSession["tracks"];
const tracks = (list: Array<{ id: string; parentId?: string | null }>) => list as unknown as Tracks;

describe("canRemoveSelectedTrack", () => {
    it("needs a selected track", () => {
        expect(
            canRemoveSelectedTrack({ selectedTrackId: null, tracks: tracks([{ id: "a" }]) }),
        ).toBe(false);
    });

    it("never removes the last root track", () => {
        const list = tracks([{ id: "a" }, { id: "child", parentId: "a" }]);
        expect(canRemoveSelectedTrack({ selectedTrackId: "a", tracks: list })).toBe(false);
        // A child of the last root is fine.
        expect(canRemoveSelectedTrack({ selectedTrackId: "child", tracks: list })).toBe(true);
    });

    it("removes a root track while another root remains", () => {
        const list = tracks([{ id: "a" }, { id: "b" }]);
        expect(canRemoveSelectedTrack({ selectedTrackId: "b", tracks: list })).toBe(true);
    });
});

describe("parameter dialog defaults", () => {
    it("set-to-value starts at a sensible value per parameter", () => {
        expect(setToDefaultValue("pitch")).toBe(60);
        expect(setToDefaultValue("volume")).toBe(1);
        expect(setToDefaultValue("breathiness")).toBe(0);
    });

    it("quantize unit follows the parameter's scale", () => {
        expect(quantizeDefaultUnit("pitch")).toBe(1);
        expect(quantizeDefaultUnit("volume")).toBe(0.05);
        expect(quantizeDefaultUnit("formant_shift_cents")).toBe(100);
        expect(quantizeDefaultUnit("pan")).toBe(0.1);
        expect(quantizeDefaultUnit("breathiness")).toBe(250);
    });
});

describe("withCheck", () => {
    it("marks the active entry", () => {
        expect(withCheck(true, "A")).toBe("● A");
        expect(withCheck(false, "A")).toBe("○ A");
    });
});

describe("tempoMapAffectsProjectScale", () => {
    const project = {
        useCustomScale: false,
        customScale: null,
        baseScale: "C",
    } as unknown as MenuBarSession["project"];

    it("is false without a tempo map", () => {
        expect(tempoMapAffectsProjectScale({ tempoMap: null, projectSec: 10, project }, null)).toBe(
            false,
        );
    });

    const mapWith = (points: Array<{ positionSec: number; scale: { key: string } | null }>) =>
        ({
            points: points.map((p, i) => ({
                id: `p${i}`,
                bpm: 120,
                timeSignature: { numerator: 4, denominator: 4 },
                ...p,
            })),
        }) as unknown as TempoMap;

    it("is false when every scale change equals the project scale", () => {
        const tempoMap = mapWith([
            { positionSec: 0, scale: null },
            { positionSec: 1, scale: { key: "C" } },
        ]);
        expect(tempoMapAffectsProjectScale({ tempoMap, projectSec: 10, project }, null)).toBe(
            false,
        );
    });

    it("is true when the range crosses a different scale", () => {
        const tempoMap = mapWith([
            { positionSec: 0, scale: null },
            { positionSec: 1, scale: { key: "G" } },
        ]);
        expect(tempoMapAffectsProjectScale({ tempoMap, projectSec: 10, project }, null)).toBe(true);
    });

    it("only looks at the selected frame range", () => {
        const tempoMap = mapWith([
            { positionSec: 0, scale: null },
            { positionSec: 5, scale: { key: "G" } },
        ]);
        // Frames 0..100 at 10 ms = 0..1 s: before the G change.
        const selection = { startFrame: 0, frameCount: 100, framePeriodMs: 10 };
        expect(tempoMapAffectsProjectScale({ tempoMap, projectSec: 10, project }, selection)).toBe(
            false,
        );
    });
});
