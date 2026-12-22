/**
 * Settings parity with the kernel (stage G1): `tests/fixtures/ts-port/app-config-trace.json`
 * holds `get_ui_settings` / `save_ui_settings`, the frontend-prefs KV commands and the
 * auto-backup and recording settings commands run against a config dir (pinned by
 * `backend/hifishifter-kernel/tests/ts_port_app_config.rs`). The TS session replays them on an
 * in-memory config dir and must give the same replies, the same session settings and the same
 * `app_config.json` text, byte for byte.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/app-config-trace.json?raw";
import { memoryFs } from "../kernel/memoryFs.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    applied: unknown;
    file: string | null;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const DIR = "/config";

const COMMANDS: Record<string, [string, string | null]> = {
    get_ui: ["get_ui_settings", null],
    save_ui: ["save_ui_settings", "patch"],
    kv_dump: ["ui_kv_dump", null],
    kv_put: ["ui_kv_put", "patch"],
    kv_delete: ["ui_kv_delete", "keys"],
    get_backup: ["get_auto_backup_settings", null],
    save_backup: ["save_auto_backup_settings", "settings"],
    get_rec: ["get_recording_settings", null],
    save_rec: ["save_recording_settings", "settings"],
};
/** The named argument each command reads its op field into. */
const ARG: Record<string, string> = {
    save_ui_settings: "settings",
    ui_kv_put: "patch",
    ui_kv_delete: "keys",
    save_auto_backup_settings: "settings",
    save_recording_settings: "settings",
};

function applied(session: Session): unknown {
    const s = session.settings;
    return {
        saveUndoHistoryByDefault: s.saveUndoHistoryByDefault,
        defaultStretchAlgorithm: toIpcValue("UserStretchAlgorithm", s.defaultStretchAlgorithm),
        defaultHifiganMelStretch: s.defaultHifiganMelStretch,
        loopNewClipsDefault: s.loopNewClipsDefault,
        rippleMode: s.rippleMode,
        lockParamLines: s.lockParamLines,
        syncEditsAcrossTakes: s.syncEditsAcrossTakes,
        splitTransition: s.splitTransition,
        reaperMidiImportPitchSource: s.reaperMidiImportPitchSource,
        unvoicedPitchPolicy: s.unvoicedPitchPolicy,
        channelImportPolicy: s.channelImportPolicy,
    };
}

describe("settings commands parity", () => {
    it("replays the kernel's app_config trace", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        const text = new TextEncoder();
        const session = new Session({ fs, configDir: DIR });
        for (const [i, op] of fixture.script.entries()) {
            const step = fixture.trace[i];
            let result: unknown = null;
            let appliedNow: unknown = null;
            if (op.op === "write") {
                fs.writeFile(`${DIR}/${op.name as string}`, text.encode(op.text as string));
            } else if (op.op === "rm") {
                fs.removeFile(`${DIR}/${op.name as string}`);
            } else {
                const [command, field] = COMMANDS[op.op];
                const args = field === null ? {} : { [ARG[command]]: op[field] };
                result = await COMMAND_HANDLERS[command](session, args);
                if (op.op === "get_ui" || op.op === "save_ui") appliedNow = applied(session);
            }
            const bytes = await fs.readRange(`${DIR}/app_config.json`, 0, 1 << 24);
            const file = bytes === null ? null : new TextDecoder().decode(bytes);
            expect({ step: i, result, applied: appliedNow, file }).toEqual({ step: i, ...step });
        }
    });

    it("works without a config dir, persisting nothing", async () => {
        const session = new Session({ fs: memoryFs({ flavor: "posix", cwd: "/" }) });
        await COMMAND_HANDLERS.save_ui_settings(session, { settings: { loopNewClips: false } });
        expect(session.settings.loopNewClipsDefault).toBe(false);
        expect(await COMMAND_HANDLERS.ui_kv_put(session, { patch: { a: "1" } })).toEqual({});
        expect(await COMMAND_HANDLERS.ui_kv_dump(session, {})).toEqual({});
        const reply = (await COMMAND_HANDLERS.save_recording_settings(session, {
            settings: { channels: 5 },
        })) as { settings: { channels: number } };
        expect(reply.settings.channels).toBe(2);
    });

    it("rejects mistyped KV arguments", async () => {
        const session = new Session({ fs: memoryFs({ flavor: "posix", cwd: "/" }) });
        await expect(
            Promise.resolve().then(() => COMMAND_HANDLERS.ui_kv_put(session, { patch: { a: 1 } })),
        ).rejects.toThrow(/invalid args/);
        await expect(
            Promise.resolve().then(() =>
                COMMAND_HANDLERS.save_recording_settings(session, { settings: 3 }),
            ),
        ).rejects.toThrow(/invalid args/);
    });
});
