/**
 * File search parity with the app (stage G4b): `tests/fixtures/ts-port/file-search.json`
 * (pinned by `backend/src-tauri/src/commands/file_browser/ts_port.rs`) holds
 * `search_files_recursive` results on a written tree. The TS search runs on the same tree in
 * memory; modification times are left out on both sides.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/file-search.json?raw";
import { memoryFs } from "../kernel/memoryFs.ts";
import { FIXTURES } from "../kernel/testing/parityTrace.ts";
import { searchFilesRecursive } from "./searchCommands.ts";
import { Session } from "./session.ts";

const fixture = JSON.parse(fixtureText) as {
    tree: string[];
    cases: Array<{ dir: string; query: string; options: unknown }>;
    results: unknown[];
};
const ROOT = `${FIXTURES}/ts-port/file-search/files`;

async function session(tree: readonly string[]): Promise<Session> {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    for (const entry of tree) {
        const path = `${ROOT}/${entry.replace(/\/$/, "")}`;
        if (entry.endsWith("/")) await fs.createDirAll?.(path);
        else fs.writeFile(path, new TextEncoder().encode(entry));
    }
    return new Session({ fs });
}

describe("search_files_recursive", () => {
    it("matches the app's searches", async () => {
        const s = await session(fixture.tree);
        expect(fixture.results).toHaveLength(fixture.cases.length);
        for (const [i, c] of fixture.cases.entries()) {
            const dir = c.dir.split("<files>").join(ROOT);
            let actual: unknown;
            try {
                const entries = await searchFilesRecursive(s, dir, c.query, c.options);
                actual = {
                    entries: entries.map(({ modifiedTime: _, ...rest }) => ({
                        ...rest,
                        path: rest.path.split(ROOT).join("<files>"),
                    })),
                };
            } catch (err) {
                actual = { error: (err as Error).message.split(ROOT).join("<files>") };
            }
            expect(actual, `case ${i} ${JSON.stringify(c)}`).toEqual(fixture.results[i]);
        }
    });

    it("clamps the cap to 1 and stops at the visit budget", async () => {
        const tree = Array.from(
            { length: 30 },
            (_, i) => `Flat/f${String(i).padStart(2, "0")}.wav`,
        );
        const s = await session(tree);
        const one = await searchFilesRecursive(s, `${ROOT}/Flat`, "", { maxResults: 0 });
        // Cap 1: the file channel stops at 4 hits; the best of those is kept.
        expect(one).toHaveLength(1);
        const many = await searchFilesRecursive(s, `${ROOT}/Flat`, "", { maxResults: 9999 });
        expect(many).toHaveLength(30);
        expect(many.map((e) => e.name).slice(0, 2)).toEqual(["f00.wav", "f01.wav"]);
    });
});
