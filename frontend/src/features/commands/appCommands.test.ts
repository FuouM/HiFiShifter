// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { rootStateOf, type SessionFixture } from "../../test/sessionFixture";

// The fakes keep the real thunks' lifecycle creators (`.pending` / `.fulfilled` / ...):
// the reducers register cases for them when the test builds root state.
vi.mock("../session/thunks/transportThunks", async (importOriginal) => {
    const real = await importOriginal<typeof import("../session/thunks/transportThunks")>();
    return {
        ...real,
        playOriginal: Object.assign(() => ({ type: "test/playOriginal" }), real.playOriginal),
        stopAudioPlayback: Object.assign(
            (arg?: unknown) => ({ type: "test/stopAudioPlayback", arg }),
            real.stopAudioPlayback,
        ),
    };
});
vi.mock("../session/thunks/timelineThunks", async (importOriginal) => {
    const real = await importOriginal<typeof import("../session/thunks/timelineThunks")>();
    return {
        ...real,
        removeTrackRemote: Object.assign(
            (id: string) => ({ type: "test/removeTrack", id }),
            real.removeTrackRemote,
        ),
        duplicateTrackRemote: Object.assign(
            (id: string) => ({ type: "test/duplicateTrack", id }),
            real.duplicateTrackRemote,
        ),
    };
});
vi.mock("../session/thunks/trackThunks", async (importOriginal) => {
    const real = await importOriginal<typeof import("../session/thunks/trackThunks")>();
    return {
        ...real,
        setTrackStateRemote: Object.assign(
            (arg: unknown) => ({ type: "test/setTrackState", arg }),
            real.setTrackStateRemote,
        ),
    };
});
vi.mock("../session/thunks/toolModeThunks", () => ({
    setToolModePersistent: (mode: string) => ({ type: "test/setToolMode", mode }),
    setSelectToolModePersistent: (mode: string) => ({ type: "test/setSelectToolMode", mode }),
    toggleSelectToolModePersistent: () => ({ type: "test/toggleSelectToolMode" }),
}));

import type { AppDispatch, RootState } from "../../app/store";
import { SYNTHETIC_DISPATCH } from "../keybindings/dispatchContext";
import type { Action } from "@reduxjs/toolkit";
import { recordCommandPaletteRecent } from "../session/slices/appPrefsSlice";
import type { ActionId } from "../keybindings/types";
import { runAppCommand, type AppCommandDeps, type AppCommandUi } from "./appCommands";

const STROKE = { code: "KeyX", ctrl: false, shift: false, alt: false, meta: false };

interface FakeTrack {
    id: string;
    parentId?: string | null;
    muted?: boolean;
    solo?: boolean;
}

function makeDeps(session: Record<string, unknown> = {}, ui: Partial<AppCommandUi> = {}) {
    const dispatched: unknown[] = [];
    /** Recently used commands go to their own list: every command records one. */
    const recent: unknown[] = [];
    const dispatch = vi.fn((action: unknown) => {
        const isRecent = recordCommandPaletteRecent.match(action as Action);
        if (isRecent) recent.push((action as { payload: unknown }).payload);
        // The thunk that stores the recent list.
        else if (typeof action !== "function") dispatched.push(action);
        return action;
    }) as unknown as AppDispatch;
    const state = {
        ...rootStateOf({
            runtime: { isPlaying: false },
            tracks: [] as FakeTrack[],
            selectedTrackId: null,
            ...session,
        } as Partial<SessionFixture>),
        recording: { active: false, countdownRemaining: 0 },
        keybindings: {},
    } as unknown as RootState;
    const deps: AppCommandDeps = {
        dispatch,
        getState: () => state,
        ui: {
            showNotice: vi.fn(),
            t: (key) => key,
            newProject: vi.fn(),
            openProject: vi.fn(),
            importMidi: vi.fn(),
            importProject: vi.fn(async () => {}),
            openQuickSearch: vi.fn(),
            openCommandPalette: vi.fn(),
            getToolModes: () => ({ toolMode: "draw", drawToolMode: "line" }),
            paramShiftBusy: { current: false },
            processorParamCache: new Map(),
            ...ui,
        },
    };
    return { deps, dispatched, recent };
}

/** Synthetic dispatch: never arms hold-repeat, so no keybinding state is needed. */
function run(deps: AppCommandDeps, actionId: ActionId) {
    return runAppCommand(deps, actionId, STROKE, "timeline", SYNTHETIC_DISPATCH);
}

function captureWindowEvents(name: string): unknown[] {
    const details: unknown[] = [];
    const listener = (event: Event) => details.push((event as CustomEvent).detail);
    window.addEventListener(name, listener);
    cleanups.push(() => window.removeEventListener(name, listener));
    return details;
}

const cleanups: Array<() => void> = [];
afterEach(() => {
    for (const off of cleanups.splice(0)) off();
});

describe("playback commands", () => {
    it("Space starts playback when idle and pauses (no anchor restore) while playing", () => {
        const idle = makeDeps();
        run(idle.deps, "playback.toggle");
        expect(idle.dispatched).toEqual([{ type: "test/playOriginal" }]);

        const playing = makeDeps({ runtime: { isPlaying: true } });
        run(playing.deps, "playback.toggle");
        expect(playing.dispatched).toEqual([{ type: "test/stopAudioPlayback", arg: undefined }]);
    });

    it("Enter stops with anchor restore while playing", () => {
        const playing = makeDeps({ runtime: { isPlaying: true } });
        run(playing.deps, "playback.stop");
        expect(playing.dispatched).toEqual([
            { type: "test/stopAudioPlayback", arg: { restoreAnchor: true } },
        ]);
    });

    it("seek and zoom commands become window events", () => {
        const nudges = captureWindowEvents("hifi:nudgePlayhead");
        const zooms = captureWindowEvents("hifi:zoomTimelineFocus");
        const { deps } = makeDeps();
        run(deps, "playback.seekLeft");
        run(deps, "playback.seekRight");
        run(deps, "timeline.zoomIn");
        expect(nudges).toEqual([{ direction: -1 }, { direction: 1 }]);
        expect(zooms).toEqual([{ factor: 1.1 }]);
    });
});

describe("track commands", () => {
    it("refuses to delete the last root track", () => {
        const { deps, dispatched } = makeDeps({
            tracks: [{ id: "a", parentId: null }],
            selectedTrackId: "a",
        });
        run(deps, "track.delete");
        expect(dispatched).toEqual([]);
    });

    it("deletes a root track when another root remains", () => {
        const { deps, dispatched } = makeDeps({
            tracks: [
                { id: "a", parentId: null },
                { id: "b", parentId: null },
            ],
            selectedTrackId: "b",
        });
        run(deps, "track.delete");
        expect(dispatched).toEqual([{ type: "test/removeTrack", id: "b" }]);
    });

    it("toggles mute / solo of the selected track only", () => {
        const none = makeDeps({ tracks: [{ id: "a", muted: false }] });
        run(none.deps, "track.toggleMute");
        expect(none.dispatched).toEqual([]);

        const { deps, dispatched } = makeDeps({
            tracks: [{ id: "a", muted: true, solo: false }],
            selectedTrackId: "a",
        });
        run(deps, "track.toggleMute");
        run(deps, "track.toggleSolo");
        expect(dispatched).toEqual([
            { type: "test/setTrackState", arg: { trackId: "a", muted: false } },
            { type: "test/setTrackState", arg: { trackId: "a", solo: true } },
        ]);
    });

    it("clone needs a selected track", () => {
        const { deps, dispatched } = makeDeps();
        run(deps, "track.clone");
        expect(dispatched).toEqual([]);
    });
});

describe("workspace commands", () => {
    it("mode.toggle switches between select and the last draw-family tool", () => {
        const fromDraw = makeDeps();
        run(fromDraw.deps, "mode.toggle");
        expect(fromDraw.dispatched).toEqual([{ type: "test/setToolMode", mode: "select" }]);

        const fromSelect = makeDeps(
            {},
            { getToolModes: () => ({ toolMode: "select", drawToolMode: "vibrato" }) },
        );
        run(fromSelect.deps, "mode.toggle");
        expect(fromSelect.dispatched).toEqual([{ type: "test/setToolMode", mode: "vibrato" }]);
    });

    it("project and quick-search commands call back into the shell", () => {
        const { deps } = makeDeps();
        run(deps, "project.new");
        run(deps, "project.open");
        run(deps, "project.importMidi");
        run(deps, "project.importHifishifter");
        run(deps, "quickSearch.open");
        expect(deps.ui.newProject).toHaveBeenCalledTimes(1);
        expect(deps.ui.openProject).toHaveBeenCalledTimes(1);
        expect(deps.ui.importMidi).toHaveBeenCalledTimes(1);
        expect(deps.ui.importProject).toHaveBeenCalledTimes(1);
        expect(deps.ui.openQuickSearch).toHaveBeenCalledTimes(1);
    });

    it("export opens the export dialog through a window event", () => {
        const dialogs = captureWindowEvents("hifi:openEditDialog");
        const { deps } = makeDeps();
        run(deps, "project.export");
        expect(dialogs).toEqual([{ dialog: "exportAudio" }]);
    });
});

describe("recently used commands", () => {
    it("a command outside the palette is recorded, a palette command is not", () => {
        const { deps, recent } = makeDeps();
        run(deps, "mode.toggle");
        expect(recent).toEqual(["app.mode.toggle"]);
        // The palette records its own choice (it knows the exact entry).
        runAppCommand(deps, "mode.toggle", STROKE, "timeline", {
            source: "commandPalette",
            repeat: false,
        });
        expect(recent).toEqual(["app.mode.toggle"]);
    });
});
