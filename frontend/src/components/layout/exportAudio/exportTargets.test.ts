import { describe, expect, test } from "vitest";
import type { TrackInfo } from "../../../features/session/sessionTypes";
import { buildTargetGroups, collectExportPaths, parentDirOfPath } from "./exportTargets";
import { composeExportRequest, exportErrorMessage } from "./exportRequest";

function track(id: string, name: string, extra: Partial<TrackInfo> = {}): TrackInfo {
    return { id, name, muted: false, parentId: null, ...extra } as TrackInfo;
}

describe("export targets", () => {
    test("parentDirOfPath handles both separators and bare names", () => {
        expect(parentDirOfPath("\\mock\\out\\mix.wav")).toBe("\\mock\\out");
        expect(parentDirOfPath("/mock/out/mix.wav/")).toBe("/mock/out");
        expect(parentDirOfPath("mix.wav")).toBe("");
    });

    test("collectExportPaths skips failed tracks and de-duplicates the project path", () => {
        expect(
            collectExportPaths({
                path: "/mock/a.wav",
                tracks: [{ path: "/mock/a.wav" }, { path: "/mock/b.wav", ok: false }],
            }),
        ).toEqual(["/mock/a.wav"]);
    });

    test("group roots get main/sub options; muted or empty tracks are excluded by rule", () => {
        const groups = buildTargetGroups(
            [track("r", "Root"), track("c", "Child", { parentId: "r" }), track("m", "Muted")],
            [
                { trackId: "c", muted: false },
                { trackId: "m", muted: false },
            ],
            "(main)",
            "(sub)",
        );
        expect(groups.map((group) => [group.title, group.isGroup])).toEqual([
            ["[1] Root", true],
            ["[3] Muted", false],
        ]);
        expect(
            groups[0].options.map((option) => [option.id, option.label, option.excludedByRule]),
        ).toEqual([
            ["root:r", "[1] Root (main)", false],
            ["sub:r", "[1] Root (sub)", true],
            ["sub:c", "[2] Child (sub)", false],
        ]);
        expect(groups[1].options[0].excludedByRule).toBe(false);
    });
});

describe("export request", () => {
    const base = {
        rangeKind: "all" as const,
        customStartSec: 0,
        customEndSec: 0,
        sampleRate: "48000",
        mode: "project" as const,
        projectOutputDir: " /mock/out ",
        projectFileName: "song.wav",
        separatedOutputDir: "",
        separatedNamePattern: "",
        selectedTargetIds: [],
        allTargets: [],
        format: "wav" as const,
        buildEncoderSpec: () => ({}) as never,
    };

    test("rejects an empty or inverted custom range", () => {
        expect(
            composeExportRequest({
                ...base,
                rangeKind: "custom",
                customStartSec: 5,
                customEndSec: 5,
            }),
        ).toBeNull();
    });

    test("trims the project output folder", () => {
        expect(composeExportRequest(base)).toMatchObject({
            mode: "project",
            projectOutputDir: "/mock/out",
            sampleRate: 48000,
        });
    });

    test("cancellation maps to an empty message; unknown codes pass through", () => {
        const tf = (key: string) => `t:${key}`;
        expect(exportErrorMessage("export_cancelled", tf)).toBe("");
        expect(exportErrorMessage("disk_full", tf)).toBe("disk_full");
        expect(exportErrorMessage(undefined, tf)).toBe("t:status_export_failed");
    });
});
