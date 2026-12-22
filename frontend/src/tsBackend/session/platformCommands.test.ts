/**
 * The app-side core and platform command rules (src-tauri `core.rs`, `platform/mod.rs`,
 * `log_settings.rs`, `diagnostics.rs`), which have no kernel fixture: the expectations follow
 * the Rust code and its tests.
 */
import { describe, expect, it } from "vitest";

import type { LogVerbosity } from "../kernel/logPolicy.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import {
    getLogSettings,
    getRuntimeInfo,
    logFrontendError,
    openLogFolder,
    setLogSettings,
    setTransport,
    setUiLocale,
    surfaceProfile,
    type HostLogging,
    type HostPlatform,
} from "./platformCommands.ts";
import { Session } from "./session.ts";

function fakeLogger(
    verbosity: LogVerbosity,
    source: "default" | "persisted" | "env" = "persisted",
) {
    const lines: Array<[string, string]> = [];
    let current = verbosity;
    const logging: HostLogging = {
        current: () => ({ verbosity: current, source }),
        persistedVerbosity: () => current,
        apply: (level) => {
            current = level;
            return true;
        },
        status: () => ({
            logDir: "/logs",
            logFile: "/logs/app.log",
            files: [{ name: "app.log", bytes: 12, modifiedAt: 1 }],
            totalBytes: 12,
            loggingHealthy: true,
            hostLoggerOwned: false,
            lastError: null,
            overrideHint: null,
            sessionId: "abcd1234",
            recentChanges: [],
        }),
        write: (level, line) => lines.push([level, line]),
    };
    return { logging, lines };
}

function session(platform?: HostPlatform): Session {
    return new Session({ fs: memoryFs({ flavor: "posix", cwd: "/" }), platform });
}

describe("core commands", () => {
    it("answers ping", async () => {
        expect(await COMMAND_HANDLERS.ping(session(), undefined)).toEqual({
            ok: true,
            message: "pong",
        });
    });

    it("normalizes the UI locale to one of four", () => {
        const s = session();
        const cases: Array<[string, string]> = [
            ["zh-CN", "zh-CN"],
            ["zh_cn", "zh-CN"],
            [" zh-TW ", "zh-CN"],
            ["JA", "ja-JP"],
            ["ko_KR", "ko-KR"],
            ["fr-FR", "en-US"],
            ["", "en-US"],
        ];
        for (const [input, expected] of cases) {
            expect(setUiLocale(s, { locale: input })).toEqual({ ok: true, locale: expected });
            expect(s.uiLocale).toBe(expected);
        }
    });

    it("reports nothing loaded without an engine", () => {
        const info = getRuntimeInfo(session());
        expect(info).toMatchObject({
            ok: true,
            device: "tauri",
            model_loaded: false,
            is_playing: false,
        });
        expect(info.build).toMatchObject({ host: "" });
    });

    it("seeks only on an explicit finite playhead and clamps BPM into the tempo map", () => {
        const seeks: number[] = [];
        let metronome = 0;
        const s = session({
            os: "linux",
            seekSec: (sec) => seeks.push(sec),
            refreshMetronome: () => metronome++,
        });
        s.timeline.tempo_map = [{ time_sec: 0, bpm: 120 } as never];
        const before = s.history.records.length;
        expect(setTransport(s, { bpm: 2000 })).toMatchObject({ bpm: 960 });
        expect(s.timeline.tempo_map?.[0].bpm).toBe(960);
        expect(seeks).toEqual([]);
        expect(metronome).toBe(1);
        const afterFirst = s.history.records.length;
        expect(afterFirst).toBeGreaterThan(before);
        setTransport(s, { playheadSec: -3 });
        setTransport(s, { playheadSec: Number.NaN });
        expect(seeks).toEqual([0]);
        expect(setTransport(s, { bpm: 960 })).toMatchObject({ bpm: 960 });
        expect(metronome).toBe(1);
        const afterSecond = s.history.records.length;
        setTransport(s, { bpm: -5 });
        expect(s.history.records.length).toBe(afterSecond);
    });
});

describe("surface profile", () => {
    const insets = { top: 24, right: 0, bottom: 16, left: 0 };

    it("gives the desktop table", () => {
        const p = surfaceProfile("windows", insets) as Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any
        expect(p.form).toBe("desktop");
        expect(p.input.primary).toBe("pointer");
        expect(p.capabilities["input.hover"]).toEqual({ allowed: true, reason: null });
        expect(p.capabilities["audio.background"]).toEqual({
            allowed: false,
            reason: "surface_reason_not_on_this_surface",
        });
        expect(Object.keys(p.capabilities)).toEqual([...Object.keys(p.capabilities)].sort());
    });

    it("gives the mobile table", () => {
        const p = surfaceProfile("android", insets) as Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any
        expect(p.form).toBe("mobile");
        expect(p.viewport).toEqual({
            safe_area: true,
            insets,
            resizable: false,
            multi_window: false,
        });
        expect(p.capabilities["fs.pathAccess"]).toEqual({
            allowed: false,
            reason: "surface_reason_no_path_access",
        });
        expect(p.storage.import_copies).toBe(true);
    });
});

describe("log commands", () => {
    it("reports a structured failure for an invalid level", () => {
        const { logging } = fakeLogger("low");
        const s = session({ os: "linux", logging });
        const view = setLogSettings(s, { verbosity: "loud" });
        expect(view).toMatchObject({
            ok: false,
            error: "invalid log verbosity: loud",
            verbosity: "low",
        });
    });

    it("refuses a change under a startup override", () => {
        const { logging } = fakeLogger("high", "env");
        const view = setLogSettings(session({ os: "linux", logging }), { verbosity: "off" });
        expect(view).toMatchObject({ ok: false, overridden: true, verbosity: "high" });
    });

    it("switches the level and broadcasts the view", () => {
        const { logging } = fakeLogger("low");
        const s = session({ os: "linux", logging });
        const events: unknown[] = [];
        s.listen("hs:log-settings-changed", (p) => events.push(p));
        const view = setLogSettings(s, { verbosity: " HIGH " });
        expect(view).toMatchObject({
            ok: true,
            verbosity: "high",
            maxFiles: 5,
            fileWritable: true,
        });
        expect(events).toEqual([view]);
        expect(getLogSettings(s)).toEqual(view);
    });

    it("writes accepted frontend lines once, escaped and without our prefix", () => {
        const { logging, lines } = fakeLogger("low");
        const s = session({ os: "linux", logging });
        expect(logFrontendError(s, { message: "x", level: "warn" })).toEqual({
            ok: true,
            suppressed: true,
        });
        expect(
            logFrontendError(s, {
                message: "[2026-12-21 10:11:12.345] [ERROR] ui: boom\nforged",
                detail: "  stack\tframe  ",
            }),
        ).toEqual({ ok: true });
        expect(lines).toEqual([["error", "[frontend] boom\\nforged | detail: stack\\tframe"]]);
    });

    it("suppresses everything at off", () => {
        const { logging, lines } = fakeLogger("off");
        expect(logFrontendError(session({ os: "linux", logging }), { message: "x" })).toEqual({
            ok: true,
            suppressed: true,
        });
        expect(lines).toEqual([]);
    });

    it("keeps a replay budget of 500 lines with periodic summaries", () => {
        const { logging, lines } = fakeLogger("low");
        const s = session({ os: "linux", logging });
        for (let i = 0; i < 1001; i++) logFrontendError(s, { message: `e${i}` });
        expect(lines.filter(([, l]) => l.startsWith("[frontend] e")).length).toBe(500);
        expect(lines.filter(([, l]) => l.includes("suppressed")).map(([, l]) => l)).toEqual([
            "[frontend] 1 line(s) suppressed (replay budget 500 per session)",
            "[frontend] 500 line(s) suppressed (replay budget 500 per session)",
        ]);
    });

    it("opens the log folder on desktop and reports it on mobile", async () => {
        const { logging } = fakeLogger("low");
        const opened: string[] = [];
        const desktop = session({
            os: "macos",
            logging,
            openPath: async (p) => {
                opened.push(p);
                return { ok: true };
            },
        });
        expect(await openLogFolder(desktop)).toEqual({ ok: true, path: "/logs" });
        expect(opened).toEqual(["/logs"]);
        const mobile = session({ os: "ios", logging });
        expect(await openLogFolder(mobile)).toMatchObject({
            ok: true,
            opened: false,
            file: "/logs/app.log",
        });
        expect(await openLogFolder(session())).toEqual({
            ok: false,
            error: "log directory unavailable",
        });
    });
});
