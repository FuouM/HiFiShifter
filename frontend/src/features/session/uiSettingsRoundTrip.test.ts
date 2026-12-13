/**
 * Round trip: UI settings saved by `persistUiSettings` load back unchanged.
 *
 * Fork-only safety net (refactor plan, Phase 0.3). Phase 6 moves the session
 * fields that `persistUiSettings` reads and `loadUiSettings` writes into new
 * slices; a field that one side forgets is lost silently on the next restart.
 *
 * Every persisted field is checked: `OVERRIDES` gives each listed field a valid,
 * non-default value, and the rest round-trip at their defaults, so fields added
 * upstream are still covered without editing this file.
 */
import { configureStore } from "@reduxjs/toolkit";
import { expect, test, vi } from "vitest";

import type * as ApiModule from "../../services/api";
import type { UiSettings } from "../../services/api/settings";

const saved = vi.hoisted(() => ({ payloads: [] as Record<string, unknown>[] }));

vi.mock("../../services/api", async (importOriginal) => {
    const actual = await importOriginal<typeof ApiModule>();
    return {
        ...actual,
        settingsApi: {
            ...actual.settingsApi,
            saveUiSettings: async (payload: Record<string, unknown>) => {
                saved.payloads.push(payload);
                return { ok: true };
            },
        },
    };
});

import { loadUiSettings, persistUiSettings } from "./thunks/runtimeThunks";
import { reduceSession, type SessionFixture, rootStateOf } from "../../test/sessionFixture";
import { appReducer } from "../../app/rootReducer";

/** Runs `persistUiSettings` on a store holding `session` and returns what it saved. */
async function persist(session?: SessionFixture): Promise<Record<string, unknown>> {
    const store = configureStore({
        reducer: appReducer,
        preloadedState: session ? rootStateOf(session) : undefined,
    });
    saved.payloads.length = 0;
    await store.dispatch(persistUiSettings());
    expect(saved.payloads).toHaveLength(1);
    return saved.payloads[0];
}

/** Valid non-default values. Nested objects are merged over their defaults. */
function overrides(d: Record<string, unknown>): Record<string, unknown> {
    const merge = (key: string, patch: Record<string, unknown>) => ({
        ...(d[key] as Record<string, unknown>),
        ...patch,
    });
    return {
        autoCrossfade: false,
        showAllTakes: false,
        syncEditsAcrossTakes: false,
        loopNewClips: false,
        splitTransitionEnabled: false,
        splitTransitionMode: "fade",
        splitTransitionDurationUnit: "percent",
        splitTransitionDurationSec: 0.25,
        splitTransitionDurationPercent: 12.5,
        splitTransitionCurve: "convexSlight",
        splitTransitionOverlapCrossfade: "always",
        // `snapEnabled` and `timelineSnap.enabled` are one setting on load.
        snapEnabled: false,
        timelineSnap: merge("timelineSnap", {
            enabled: false,
            gridVisible: false,
            snapDistancePx: 6,
        }),
        tempoMapVisible: false,
        primaryTimeUnit: "clock",
        secondaryTimeUnit: "none",
        rulerLabelSpacingPx: 150,
        playheadTimePlacement: "trackHeader",
        showPlayheadTimeInTrackHeader: true,
        paramEditorSyncTimeline: false,
        paramEditorTimelineClickSelectTrack: false,
        pitchSnap: true,
        pitchSnapUnit: "scale",
        pitchSnapScale: "Eb",
        pitchSnapToleranceCents: 25,
        paramBlockFollowPitch: true,
        alwaysShowParamBlocks: true,
        scaleHighlightMode: "always",
        ignoreGrouping: true,
        rippleEnabled: true,
        rippleMode: "all",
        playheadZoom: true,
        autoScroll: true,
        autoScrollMode: "page",
        paramEditorSeekPlayhead: false,
        showClipboardPreview: false,
        showParamValuePopup: false,
        showClipPitchOverlay: false,
        reaperAutoTakePitchWrite: true,
        lastProjectSaveFormat: "zip",
        lockParamLines: false,
        metronomeEnabled: true,
        metronomeGain: 0.75,
        metronomeMode: "bar",
        metronomeAccent: false,
        metronomeSound: "beep",
        silenceDetectOptions: merge("silenceDetectOptions", { method: "peak", thresholdDb: -40 }),
        search: merge("search", { translit: false, showMatchReason: true }),
        fileBrowser: merge("fileBrowser", { sortDescending: true, showHiddenFiles: true }),
        fileBrowserFavorites: ["/mock/a", "/mock/b"],
        folderImport: merge("folderImport", { recursive: true }),
        quickSearchAutoNormalize: true,
        saveUndoHistoryByDefault: true,
        visibleReferenceRootTrackIds: ["track-1"],
        defaultStretchAlgorithm: "soundtouch",
        defaultHifiganMelStretch: false,
        ortEp: "cpu",
        ortDeviceKey: "dml:0",
        autoBackgroundRender: false,
        renderCache: merge("renderCache", { maxSizeMb: 2048, verifyChecksum: false }),
        channelImportPolicy: merge("channelImportPolicy", { windowCount: 8 }),
        penInput: merge("penInput", { tiltEnabled: true }),
        selectDragDirection: "x-only",
        drawDragDirection: "x-only",
        lineVibratoDragDirection: "x-only",
        paramEditorTool: "select",
        paramEditorSelectionMode: "block",
        smoothnessPercent: 40,
        activeVibratoPresetId: "user.mine",
        vibratoBaseline: "holdStart",
        disabledVibratoPresetIds: ["builtin.natural"],
        builtinVibratoPresetOrder: ["builtin.natural"],
    };
}

test("every override names a persisted field and differs from its default", async () => {
    const d = await persist();
    const o = overrides(d);
    expect(Object.keys(o).filter((key) => !(key in d))).toEqual([]);
    expect(
        Object.keys(o).filter((key) => JSON.stringify(o[key]) === JSON.stringify(d[key])),
    ).toEqual([]);
});

test("persisted UI settings load back unchanged", async () => {
    const d = await persist();
    const input = { ...d, ...overrides(d) };

    // The backend hands back exactly what was saved, so the saved payload is the loaded one.
    const loaded = reduceSession(
        undefined,
        loadUiSettings.fulfilled(input as unknown as UiSettings, "req", undefined),
    );
    const output = await persist(loaded);

    expect(output).toEqual(input);
});
