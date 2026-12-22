/**
 * Notebook attachment rules parity with the kernel (stage G5a):
 * `tests/fixtures/ts-port/notebook-assets.json`, pinned by
 * `backend/hifishifter-kernel/tests/ts_port_notebook_assets.rs`, holds the sanitizers,
 * `hifi-asset://` scans, referenced ids, the notebook file types, a prune and guarded image
 * reads on a written tree (replayed here in memory).
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/notebook-assets.json?raw";
import type { NotebookAsset } from "../serde/kernelSchema.gen.ts";
import { memoryFs } from "./memoryFs.ts";
import {
    assetFileType,
    notebookDocumentFileType,
    pruneUnreferenced,
    readImageFile,
    referencedAssetIds,
    sanitizeAssetId,
    sanitizeAssetMime,
    sanitizeExportFileName,
    sanitizeExt,
    scanAssetRefs,
} from "./notebookAssets.ts";
import { FIXTURES } from "./testing/parityTrace.ts";

const fixture = JSON.parse(fixtureText) as {
    ids: Array<[string, { ok: string } | { error: string }]>;
    exts: Array<[string, string]>;
    mimes: Array<[string, string, string]>;
    names: Array<[string, string]>;
    scans: Array<{ content: string; refs: unknown[]; referenced: string[] }>;
    fileTypes: Array<{ ext: string; document: unknown; asset: unknown }>;
    prune: { removed: number; left: string[] };
    readTree: Array<[string, number]>;
    reads: Array<{ name: string; maxBytes: number | null; result: unknown }>;
};

const FILES = `${FIXTURES}/ts-port/notebook-assets/files`;

describe("notebook assets", () => {
    it("sanitizes like the kernel", () => {
        for (const [raw, expected] of fixture.ids) {
            const got = sanitizeAssetId(raw);
            expect(got.ok ? { ok: got.id } : { error: got.error }, JSON.stringify(raw)).toEqual(
                expected,
            );
        }
        for (const [raw, expected] of fixture.exts) expect(sanitizeExt(raw), raw).toBe(expected);
        for (const [raw, ext, expected] of fixture.mimes)
            expect(sanitizeAssetMime(raw, ext), `${raw} ${ext}`).toBe(expected);
        for (const [raw, expected] of fixture.names)
            expect(sanitizeExportFileName(raw, "untitled"), JSON.stringify(raw)).toBe(expected);
    });
    it("scans references like the kernel", () => {
        for (const c of fixture.scans) {
            const refs = scanAssetRefs(c.content).map((r) => ({
                text: c.content.slice(r.start, r.end),
                id: r.id,
                ext: r.ext,
                width: r.width,
            }));
            expect(refs, c.content).toEqual(c.refs);
            expect([...referencedAssetIds(c.content)].sort(), c.content).toEqual(c.referenced);
        }
    });
    it("names the notebook file types like the kernel", () => {
        for (const t of fixture.fileTypes) {
            expect(notebookDocumentFileType(t.ext), t.ext).toEqual(t.document);
            expect(assetFileType(t.ext), t.ext).toEqual(t.asset);
        }
    });
    it("prunes like the kernel", () => {
        const asset = (orphaned: boolean): NotebookAsset => ({
            kind: "Image",
            ext: "png",
            mime: "image/png",
            byte_len: 1,
            created_at_ms: 0,
            orphaned,
            meta: null,
            data: "AA==",
        });
        const map = { keep: asset(false), orphan: asset(true), stale: asset(false) };
        const removed = pruneUnreferenced(map, new Set(["keep", "orphan"]));
        expect({ removed, left: Object.keys(map) }).toEqual(fixture.prune);
    });
    it("reads images like the kernel", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        await fs.createDirAll?.(`${FILES}/dir.png`);
        for (const [name, len] of fixture.readTree)
            fs.writeFile(`${FILES}/${name}`, new Uint8Array(len).fill(7));
        for (const r of fixture.reads) {
            // `u64::MAX` arrives as a float; any huge cap is clamped the same way.
            const read = await readImageFile(fs, `${FILES}/${r.name}`, r.maxBytes);
            const got = read.ok
                ? { ok: true, ext: read.ext, mime: read.mime, len: read.bytes.length }
                : { ok: false, error: read.error.split(FILES).join("<files>") };
            expect(got, `${r.name} ${r.maxBytes}`).toEqual(r.result);
        }
    });
});
