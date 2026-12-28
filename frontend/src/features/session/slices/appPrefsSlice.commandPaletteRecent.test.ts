import { configureStore } from "@reduxjs/toolkit";
import { describe, expect, test } from "vitest";

import { appReducer } from "../../../app/rootReducer";
import { loadUiSettings } from "../thunks/runtimeThunks";
import { recordCommandPaletteRecent } from "./appPrefsSlice";

function store() {
    return configureStore({ reducer: appReducer });
}

describe("application command palette recents", () => {
    test("records most recent first, de-duplicates and truncates", () => {
        const s = store();
        for (let i = 0; i < 10; i += 1) s.dispatch(recordCommandPaletteRecent("cmd" + i));
        s.dispatch(recordCommandPaletteRecent("cmd5"));
        expect(s.getState().appPrefs.commandPaletteRecent[0]).toBe("cmd5");
        expect(s.getState().appPrefs.commandPaletteRecent).toHaveLength(8);
        expect(new Set(s.getState().appPrefs.commandPaletteRecent).size).toBe(8);
    });

    test("hydrates app recents from UiSettings and rejects malformed entries", () => {
        const s = store();
        s.dispatch(
            loadUiSettings.fulfilled(
                { commandPaletteRecent: ["a", "a", 3, "", "b"] } as never,
                "req",
                undefined,
            ),
        );
        expect(s.getState().appPrefs.commandPaletteRecent).toEqual(["a", "b"]);
    });

    test("migrates the old MIDI-local paletteRecent names to namespaced command ids", () => {
        const s = store();
        s.dispatch(
            loadUiSettings.fulfilled(
                { midiEditor: { paletteRecent: ["quantize", "cut"] } } as never,
                "req",
                undefined,
            ),
        );
        expect(s.getState().appPrefs.commandPaletteRecent).toEqual(["midi.quantize", "midi.cut"]);
    });
});
