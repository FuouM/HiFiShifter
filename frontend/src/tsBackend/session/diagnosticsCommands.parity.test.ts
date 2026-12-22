/**
 * Stage-G6 exports. The bundle's `settings.json` is pinned by `tests/fixtures/ts-port/
 * diagnostics-settings.json` (`src-tauri/src/commands/diagnostics/ts_port.rs`: several
 * `app_config.json` texts, a missing and a broken one, no config directory). The rest is
 * unit-tested: the archive's entries (read back from the zip), the log size cap, the
 * benchmark's error entry, the JSON exports and the diagnostics path picker.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/diagnostics-settings.json?raw";
import { memoryFs } from "../kernel/memoryFs.ts";
import { crc32 } from "../kernel/zipWriter.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import type { DialogRequest } from "./dialogCommands.ts";
import {
    DIAGNOSTICS_LOG_SIZE_CAP,
    exportDiagnostics,
    settingsInfoText,
    type HostDiagnostics,
} from "./diagnosticsCommands.ts";
import { Session } from "./session.ts";

interface Case {
    config: string | null;
    frontend: unknown;
    settings: string;
}
const fixture = JSON.parse(fixtureText) as { cases: Case[] };

/** 2026-03-04 05:06:07.089 local time. */
const NOW = new Date(2026, 2, 4, 5, 6, 7, 89).getTime();

/** The stored entries of a zip, read through its central directory (checking each CRC). */
function readZip(bytes: Uint8Array): Map<string, string> {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const end = bytes.length - 22;
    expect(view.getUint32(end, true)).toBe(0x06054b50);
    const count = view.getUint16(end + 10, true);
    let at = view.getUint32(end + 16, true);
    const out = new Map<string, string>();
    const dec = new TextDecoder();
    for (let i = 0; i < count; i++) {
        expect(view.getUint32(at, true)).toBe(0x02014b50);
        const crc = view.getUint32(at + 16, true);
        const size = view.getUint32(at + 24, true);
        const nameLen = view.getUint16(at + 28, true);
        const local = view.getUint32(at + 42, true);
        const name = dec.decode(bytes.subarray(at + 46, at + 46 + nameLen));
        expect(view.getUint32(local, true)).toBe(0x04034b50);
        const localNameLen = view.getUint16(local + 26, true);
        const start = local + 30 + localNameLen + view.getUint16(local + 28, true);
        const data = bytes.subarray(start, start + size);
        expect(crc32(data), name).toBe(crc);
        out.set(name, dec.decode(data));
        at += 46 + nameLen + view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
    }
    return out;
}

function makeSession(
    options: {
        configDir?: string;
        savePath?: string | null;
        diagnostics?: HostDiagnostics;
        failWrite?: boolean;
    } = {},
) {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const requests: DialogRequest[] = [];
    const revealed: string[][] = [];
    if (options.failWrite) fs.writeFileAtomic = () => Promise.reject(new Error("disk full"));
    const session = new Session({
        fs,
        configDir: options.configDir,
        nowMs: () => NOW,
        diagnostics: options.diagnostics,
        dialogs: {
            saveFile: (req) => {
                requests.push(req);
                return Promise.resolve(options.savePath ?? null);
            },
        },
        files: {
            revealItems: (items) => {
                revealed.push(items);
                return Promise.resolve();
            },
        },
    });
    return { fs, session, requests, revealed };
}

describe("diagnostics settings snapshot", () => {
    it("matches the app's settings.json for each config", async () => {
        for (const [i, c] of fixture.cases.entries()) {
            const noDir = c.config === "<no config dir>";
            const { fs, session } = makeSession({ configDir: noDir ? undefined : `/cfg${i}` });
            if (!noDir && c.config !== null)
                fs.writeFile(`/cfg${i}/app_config.json`, new TextEncoder().encode(c.config));
            expect(await settingsInfoText(session, c.frontend), `case ${i}`).toBe(c.settings);
        }
    });
});

describe("export_diagnostics", () => {
    it("writes the bundle's entries, skipping oversized logs and recording the benchmark error", async () => {
        const { fs, session, revealed } = makeSession({
            configDir: "/cfg",
            diagnostics: {
                systemInfo: () => ({ app: { name: "HiFiShifter" }, generatedAt: "stale" }),
                logPolicy: () => ({ verbosity: "medium", fileEnabled: true }),
                policyChangesJsonl: () => '{"at":1,"from":"low","to":"medium"}',
                logFiles: () => Promise.resolve(["/logs/a.log", "/logs/big.log", "/logs/gone.log"]),
                benchmark: () => Promise.reject(new Error("no provider")),
            },
        });
        fs.writeFile("/logs/a.log", new TextEncoder().encode("line 1\nline 2\n"));
        fs.writeFile("/logs/big.log", new Uint8Array(DIAGNOSTICS_LOG_SIZE_CAP + 1));
        const reply = await exportDiagnostics(session, "/out/diag.zip", { theme: "dark" });
        expect(reply).toEqual({ ok: true, path: "/out/diag.zip" });
        expect(revealed).toEqual([["/out/diag.zip"]]);
        const entries = readZip((await fs.readRange("/out/diag.zip", 0, 1 << 20))!);
        expect([...entries.keys()]).toEqual([
            "system_info.json",
            "log_policy.json",
            "policy_changes.jsonl",
            "settings.json",
            "logs/a.log",
            "benchmark.json",
        ]);
        expect(JSON.parse(entries.get("system_info.json")!)).toEqual({
            app: { name: "HiFiShifter" },
            generatedAt: "2026-03-04 05:06:07.089",
        });
        expect(entries.get("log_policy.json")).toBe(
            '{\n  "fileEnabled": true,\n  "verbosity": "medium"\n}',
        );
        expect(entries.get("policy_changes.jsonl")).toBe('{"at":1,"from":"low","to":"medium"}');
        expect(entries.get("settings.json")).toBe(
            await settingsInfoText(session, { theme: "dark" }),
        );
        expect(entries.get("logs/a.log")).toBe("line 1\nline 2\n");
        expect(entries.get("benchmark.json")).toBe('{"error":"no provider"}');
    });

    it("says what is unavailable without host hooks, and reports a failed write", async () => {
        const { fs, session } = makeSession();
        expect(await exportDiagnostics(session, "/d.zip", null)).toEqual({
            ok: true,
            path: "/d.zip",
        });
        const entries = readZip((await fs.readRange("/d.zip", 0, 1 << 20))!);
        expect(JSON.parse(entries.get("system_info.json")!)).toMatchObject({ backend: "ts" });
        expect(entries.get("log_policy.json")).toBe("null");
        expect(entries.get("settings.json")).toBe('{\n  "backend": null,\n  "frontend": null\n}');
        expect(JSON.parse(entries.get("benchmark.json")!)).toHaveProperty("error");

        const failing = makeSession({ failWrite: true });
        expect(await exportDiagnostics(failing.session, "/d.zip", null)).toEqual({
            ok: false,
            error: "create zip failed: disk full",
        });
    });

    it("picks the output path with a time-stamped name", async () => {
        const { session, requests } = makeSession({ savePath: "/x/d.zip" });
        const pick = COMMAND_HANDLERS.pick_diagnostics_output_path;
        expect(await pick(session, { dialogTitle: "  Save  " })).toEqual({
            ok: true,
            path: "/x/d.zip",
        });
        expect(requests[0]).toEqual({
            filters: [{ name: "Diagnostics Archive", extensions: ["zip"] }],
            fileName: "HiFiShifter-diagnostics-20260304-050607.zip",
            title: "Save",
        });
        await pick(session, { dialogTitle: "   " });
        await pick(session, {});
        expect(requests.slice(1).map((r) => r.title)).toEqual([undefined, undefined]);
        const cancel = makeSession({ savePath: null });
        expect(await pick(cancel.session, {})).toEqual({ ok: false, canceled: true });
    });
});

describe("JSON exports", () => {
    it("writes the text where the user saves it and reveals it", async () => {
        const { fs, session, requests, revealed } = makeSession({ savePath: "/new/dir/t.json" });
        const reply = await COMMAND_HANDLERS.export_theme_json(session, {
            json: '{"a":1}',
            defaultFileName: "我的主题.json",
        });
        expect(reply).toEqual({ ok: true, path: "/new/dir/t.json" });
        expect(new TextDecoder().decode((await fs.readRange("/new/dir/t.json", 0, 99))!)).toBe(
            '{"a":1}',
        );
        expect(revealed).toEqual([["/new/dir/t.json"]]);
        expect(requests[0]).toEqual({
            filters: [{ name: "HiFiShifter Data", extensions: ["json"] }],
            title: "Export theme",
            fileName: "我的主题.json",
        });
    });

    it("falls back to the default names and answers a cancel", async () => {
        const { session, requests } = makeSession();
        const h = COMMAND_HANDLERS;
        const canceled = { ok: true, canceled: true };
        expect(await h.export_layout_json(session, { json: "{}" })).toEqual(canceled);
        expect(await h.export_theme_json(session, { json: "{}", defaultFileName: " " })).toEqual(
            canceled,
        );
        await h.export_vibrato_presets_json(session, { json: "{}", defaultFileName: "" });
        await h.export_vibrato_presets_json(session, { json: "{}", defaultFileName: " v.json " });
        expect(requests.map((r) => [r.title, r.fileName])).toEqual([
            ["Export layout", "hifishifter-layout.json"],
            ["Export theme", "hifishifter-theme.json"],
            ["Export vibrato preset", "hifishifter-vibrato-preset.json"],
            ["Export vibrato preset", " v.json "],
        ]);
    });

    it("reports a failed write", async () => {
        const { session, revealed } = makeSession({ savePath: "/t.json", failWrite: true });
        expect(await COMMAND_HANDLERS.export_layout_json(session, { json: "{}" })).toEqual({
            ok: false,
            error: "write failed: disk full",
        });
        expect(revealed).toEqual([]);
    });
});
