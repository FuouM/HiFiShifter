/**
 * "Import folder" parity with the kernel (stage G4a): `tests/fixtures/ts-port/folder-scan.json`
 * (pinned by `backend/hifishifter-kernel/tests/ts_port_folder_scan.rs`) holds
 * `collect_folder_media` results on a written tree. The TS scan runs on the same tree in
 * memory and must give the same groups (paths sorted; counts only for capped scans), totals,
 * truncation and rejections.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/folder-scan.json?raw";
import { collectFolderMedia, type CollectFolderMediaOptions } from "./folderScan.ts";
import { memoryFs } from "./memoryFs.ts";
import { FIXTURES } from "./testing/parityTrace.ts";

interface Case {
    dirs: string[];
    options: CollectFolderMediaOptions | null;
    counts: boolean;
}
const fixture = JSON.parse(fixtureText) as { tree: string[]; cases: Case[]; results: unknown[] };
const ROOT = `${FIXTURES}/ts-port/folder-scan/files`;
const scrub = (s: string) => s.split(FIXTURES).join("<fixtures>");

describe("collect_folder_media", () => {
    it("matches the kernel's scans", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        for (const entry of fixture.tree) {
            const path = `${ROOT}/${entry.replace(/\/$/, "")}`;
            if (entry.endsWith("/")) await fs.createDirAll?.(path);
            else fs.writeFile(path, new Uint8Array([120]));
        }
        expect(fixture.results).toHaveLength(fixture.cases.length);
        for (const [i, c] of fixture.cases.entries()) {
            const dirs = c.dirs.map((d) => d.split("<files>").join(ROOT));
            const scan = await collectFolderMedia(fs, dirs, c.options);
            const actual = {
                groups: scan.groups.map((g) => {
                    const paths = g.paths.map(scrub).sort();
                    return {
                        dir: scrub(g.dir),
                        hasSubdirs: g.hasSubdirs,
                        label: g.label,
                        paths: c.counts ? paths.length : paths,
                    };
                }),
                rejected: scan.rejected.map((r) => ({ path: scrub(r.path), reason: r.reason })),
                totalFiles: scan.totalFiles,
                truncated: scan.truncated,
            };
            expect(actual, `case ${i} ${JSON.stringify(c)}`).toEqual(fixture.results[i]);
        }
    });
});
