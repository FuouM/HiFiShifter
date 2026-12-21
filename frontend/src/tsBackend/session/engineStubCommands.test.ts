/**
 * Stage-G commands that only reach the engine. `set_metronome` (`commands/playback.rs`)
 * clamps the gain to 0..1, maps unknown modes and sounds to `grid` / `click`, keeps the
 * result in the session's settings (the app's in-process cache, not the stored settings)
 * and hands it to the engine hook; `cancel_clip_syllable_analysis` asks the host to stop
 * its analysis.
 */
import { describe, expect, it } from "vitest";

import { memoryFs } from "../kernel/memoryFs.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import { DEFAULT_METRONOME_SETTINGS, Session, type MetronomeSettings } from "./session.ts";

describe("set_metronome", () => {
    it("normalizes, caches and hands the settings to the engine", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        const seen: MetronomeSettings[] = [];
        const session = new Session({
            fs,
            configDir: "/cfg",
            onMetronomeChanged: (m) => seen.push(m),
        });
        expect(session.settings.metronome).toEqual(DEFAULT_METRONOME_SETTINGS);
        const set = (
            enabled: boolean,
            gain: number,
            mode: string,
            accent: boolean,
            sound: string,
        ) => COMMAND_HANDLERS.set_metronome(session, { enabled, gain, mode, accent, sound });

        expect(await set(true, 1.5, "bar", false, "beep")).toEqual({ ok: true });
        expect(session.settings.metronome).toEqual({
            enabled: true,
            gain: 1,
            mode: "bar",
            accent: false,
            sound: "beep",
        });
        await set(false, -0.25, "triplet", true, "cowbell");
        expect(seen[1]).toEqual({
            enabled: false,
            gain: 0,
            mode: "grid",
            accent: true,
            sound: "click",
        });
        await set(true, 0.3, "beat", true, "woodblock");
        expect(seen[2]).toMatchObject({ gain: 0.3, mode: "beat", sound: "woodblock" });
        // Nothing stored: the saved settings still read the defaults.
        expect(await fs.exists("/cfg/app_config.json")).toBe(false);
        await COMMAND_HANDLERS.get_ui_settings(session, {});
        expect(session.settings.metronome).toEqual(DEFAULT_METRONOME_SETTINGS);
        expect(() => COMMAND_HANDLERS.set_metronome(session, { enabled: true })).toThrow();
    });
});

describe("cancel_clip_syllable_analysis", () => {
    it("asks the host to cancel and answers ok", async () => {
        let cancelled = 0;
        const session = new Session({
            fs: memoryFs({ flavor: "posix", cwd: "/" }),
            cancelSyllableAnalysis: () => void cancelled++,
        });
        expect(await COMMAND_HANDLERS.cancel_clip_syllable_analysis(session, {})).toEqual({
            ok: true,
        });
        expect(cancelled).toBe(1);
    });
});
