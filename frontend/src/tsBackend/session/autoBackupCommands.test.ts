/**
 * Stage-G5b `run_timed_auto_backup`: the template resolution (`<ProjectFolder>` /
 * `<ProjectName>`, local-time specifiers, the fallback, relative paths, the default template,
 * the added `.hshp`) and the snapshot, which is byte for byte what a save to that path writes
 * but leaves the project's path and dirty flag alone. The strftime part is pinned against the
 * app by `kernel/strftime.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import { memoryFs } from "../kernel/memoryFs.ts";
import { seed } from "../kernel/testing/parityTrace.ts";
import { resolveTimedBackupOutputPath, runTimedAutoBackup } from "./autoBackupCommands.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import { Session } from "./session.ts";

const NOW = {
    year: 2026,
    month: 3,
    day: 4,
    hour: 5,
    minute: 6,
    second: 7,
    nanosecond: 0,
    offsetSec: 0,
};

async function makeSession(documentsDir?: string) {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const session = new Session({ fs, documentsDir, nowMs: () => Date.UTC(2026, 2, 4, 5, 6, 7) });
    session.timeline = await seed();
    return { fs, session };
}

describe("run_timed_auto_backup", () => {
    it("resolves the template against the project and the clock", async () => {
        const { session } = await makeSession("/docs");
        const resolve = (t: string) => resolveTimedBackupOutputPath(session, t, NOW);
        expect(resolve("")).toEqual({
            ok: true,
            path: "/docs/HiFiShifter Backup/Untitled_2026-03-04-05-06-07.hshp",
            fallback: false,
        });
        session.project.name = " My:Song ";
        expect(resolve("bak/<ProjectName>_%Q_%H")).toEqual({
            ok: true,
            path: "/docs/bak/My_Song_%Q_05",
            fallback: true,
        });
        session.project.path = "/work/Take*1.hshp";
        expect(resolve("<ProjectFolder>/<ProjectName>-%y%j.json")).toEqual({
            ok: true,
            path: "/work/Take_1-26063.json",
            fallback: false,
        });
        expect(resolve("   %n  ")).toEqual({
            ok: false,
            error: "timed_backup_path_resolves_to_empty",
        });
        expect(resolve("%#z").ok).toBe(false);
        const unsaved = await makeSession();
        expect(resolveTimedBackupOutputPath(unsaved.session, "b", NOW)).toEqual({
            ok: true,
            path: "./b",
            fallback: false,
        });
    });

    it("writes what a save writes, and leaves the project as it was", async () => {
        const { fs, session } = await makeSession("/docs");
        session.project.dirty = true;
        const reply = (await runTimedAutoBackup(session, "/bk/<ProjectName>")) as {
            ok: boolean;
            path: string;
        };
        expect(reply).toEqual({
            ok: true,
            path: "/bk/Untitled.hshp",
            formatFallbackApplied: false,
        });
        expect(session.project.path).toBeNull();
        expect(session.project.dirty).toBe(true);
        const backup = await fs.readRange(reply.path, 0, 1 << 24);

        await COMMAND_HANDLERS.save_project_to_path(session, { projectPath: reply.path });
        expect(await fs.readRange(reply.path, 0, 1 << 24)).toEqual(backup);
    });
});
