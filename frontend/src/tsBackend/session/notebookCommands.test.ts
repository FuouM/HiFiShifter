/**
 * The stage-G5a notebook commands through the command table: the attachment registry (put,
 * read, list, remove, prune with the history's notes), the dropped-image read, clipboard
 * staging of fragments and param lines, and the two exports through a fake save dialog. The
 * attachment rules themselves are pinned against the kernel by
 * `kernel/notebookAssets.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import { base64Encode } from "../kernel/base64.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { buildClipFragment, encodeFragment } from "../kernel/projectFragment.ts";
import { seed } from "../kernel/testing/parityTrace.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import type { DialogRequest } from "./dialogCommands.ts";
import { MAX_ASSET_BASE64_LEN, paramPreview } from "./notebookCommands.ts";
import { Session, type HostClipboard } from "./session.ts";

type Reply = Record<string, unknown>;

class FakeClipboard implements HostClipboard {
    slot: Uint8Array | null = null;
    text: string | null = null;
    readObject() {
        return Promise.resolve({ ok: true as const, value: this.slot });
    }
    writeObject(bytes: Uint8Array, summary: string) {
        this.slot = bytes;
        this.text = summary;
        return Promise.resolve({ ok: true as const });
    }
    readReaperMedia() {
        return Promise.resolve({ ok: false as const, error: "none" });
    }
    hasReaperMedia() {
        return Promise.resolve(false);
    }
}

function makeSession(savePath: string | null = null) {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const clipboard = new FakeClipboard();
    const requests: DialogRequest[] = [];
    const session = new Session({
        fs,
        clipboard,
        nowMs: () => 1234,
        dialogs: {
            saveFile: (req) => {
                requests.push(req);
                return Promise.resolve(savePath);
            },
        },
    });
    const call = (name: string, args?: Record<string, unknown>) =>
        Promise.resolve(COMMAND_HANDLERS[name](session, args)) as Promise<Reply>;
    return { fs, clipboard, requests, session, call };
}

const PNG = base64Encode(new Uint8Array([137, 80, 78, 71]));

describe("notebook attachments", () => {
    it("puts, reads, lists, removes and prunes", async () => {
        const { session, call } = makeSession();
        const put = await call("notebook_put_asset", {
            assetId: " img-1 ",
            kind: "image",
            ext: ".PNG",
            mime: "text/html",
            dataBase64: PNG,
            meta: { w: 2 },
        });
        expect(put).toEqual({ ok: true, assetId: "img-1", byteLen: 4 });
        expect(session.project.dirty).toBe(true);
        await call("notebook_put_asset", {
            assetId: "clip-2",
            kind: "clipPayload",
            ext: "hsf",
            mime: null,
            dataBase64: ` ${PNG}\n`,
            meta: null,
        });
        expect(await call("notebook_read_asset", { assetId: "img-1" })).toEqual({
            ok: true,
            mime: "image/png",
            byteLen: 4,
            base64: PNG,
        });
        expect(await call("notebook_read_asset", { assetId: "nope" })).toEqual({
            ok: false,
            error: "notebook_asset_not_found",
            missing: true,
        });
        const list = await call("notebook_list_assets");
        expect(list.assets).toEqual([
            {
                id: "clip-2",
                kind: "clip_payload",
                ext: "hsf",
                mime: "application/x-hifishifter-fragment",
                byteLen: 4,
                createdAtMs: 1234,
                meta: null,
                hasData: true,
            },
            {
                id: "img-1",
                kind: "image",
                ext: "png",
                mime: "image/png",
                byteLen: 4,
                createdAtMs: 1234,
                meta: { w: 2 },
                hasData: true,
            },
        ]);

        // A history step still references clip-2; img-1 is marked removed.
        session.project.notesMarkdown = "nothing";
        session.history.records.push({
            ...structuredClone(session.history.records[0] ?? {}),
            notesMarkdown: "id: clip-2",
        } as (typeof session.history.records)[number]);
        expect(await call("notebook_remove_asset", { assetId: "img-1" })).toEqual({
            ok: true,
            removed: true,
        });
        expect(await call("notebook_remove_asset", { assetId: "zzz" })).toEqual({
            ok: true,
            removed: false,
        });
        expect(await call("notebook_prune_assets")).toEqual({ ok: true, removed: 1 });
        expect(Object.keys(session.project.notebookAssets)).toEqual(["clip-2"]);
    });

    it("rejects bad ids, bad base64 and oversized data before storing", async () => {
        const { session, call } = makeSession();
        const put = (assetId: string, dataBase64: string) =>
            call("notebook_put_asset", { assetId, kind: "image", ext: "png", dataBase64 });
        expect(await put("", PNG)).toEqual({ ok: false, error: "notebook_asset_id_empty" });
        expect(await put("a b", PNG)).toEqual({
            ok: false,
            error: "notebook_asset_id_invalid: a b",
        });
        expect(await put("x", "AB=C")).toEqual({
            ok: false,
            error: "notebook_bad_base64: Invalid symbol 61, offset 2.",
        });
        const huge = "A".repeat(MAX_ASSET_BASE64_LEN + 4);
        expect(await put("x", huge)).toEqual({
            ok: false,
            error: "notebook_asset_too_large",
            byteLen: (huge.length / 4) * 3,
        });
        expect(session.project.notebookAssets).toEqual({});
        expect(session.project.dirty).toBe(false);
    });

    it("reads dropped images behind the guards", async () => {
        const { fs, call } = makeSession();
        fs.writeFile("/pics/a.PNG", new Uint8Array([1, 2, 3]));
        fs.writeFile("/pics/b.txt", new Uint8Array([1]));
        expect(await call("notebook_read_file_base64", { path: "/pics/a.PNG" })).toEqual({
            ok: true,
            mime: "image/png",
            ext: "png",
            byteLen: 3,
            base64: base64Encode(new Uint8Array([1, 2, 3])),
        });
        expect(
            await call("notebook_read_file_base64", { path: "/pics/a.PNG", maxBytes: 2 }),
        ).toEqual({ ok: false, error: "notebook_file_too_large", byteLen: 3 });
        expect(await call("notebook_read_file_base64", { path: "/pics/b.txt" })).toEqual({
            ok: false,
            error: "notebook_unsupported_image_ext: txt",
        });
    });
});

describe("notebook clipboard staging", () => {
    it("stages a fragment and writes it back unchanged", async () => {
        const { clipboard, call } = makeSession();
        const tl = await seed();
        const clip = tl.clips[0];
        const built = buildClipFragment(tl, [clip.id], "Demo");
        if (!built.ok) throw new Error(built.error);
        clipboard.slot = encodeFragment(built.value);

        const read = await call("notebook_read_clipboard_payload");
        expect(read).toMatchObject({
            ok: true,
            available: true,
            encoding: "fragment",
            ext: "hsf",
            mime: "application/x-hifishifter-fragment",
            byteLen: clipboard.slot.length,
        });
        const summary = read.summary as Reply & { preview: Reply[] };
        expect(summary.sourceProject).toBe("Demo");
        expect(summary.clipCount).toBe(built.value.timeline.clips.length);
        expect(summary.preview[0]).toMatchObject({ name: clip.name, startSec: clip.start_sec });

        const staged = read.base64 as string;
        clipboard.slot = null;
        expect(
            await call("notebook_write_clipboard_payload", {
                payloadBase64: staged,
                textSummary: "  ",
            }),
        ).toEqual({ ok: true });
        expect(base64Encode(clipboard.slot!)).toBe(staged);
        expect(clipboard.text).toBe("HiFiShifter data restored. Paste in HiFiShifter.");
    });

    it("stages a param line with a downsampled curve", async () => {
        const { clipboard, call } = makeSession();
        const values = Array.from({ length: 450 }, (_, i) => i);
        clipboard.slot = new TextEncoder().encode(
            JSON.stringify({
                kind: "param",
                version: 2,
                param: "pitch",
                framePeriodMs: 5,
                segments: [{ values }],
            }),
        );
        const read = await call("notebook_read_clipboard_payload");
        expect(read).toMatchObject({ ok: true, available: true, kind: "param", ext: "hsp" });
        const param = (read.summary as Reply).param as Reply & { sparkline: number[] };
        expect(param).toMatchObject({ param: "pitch", framePeriodMs: 5, frameCount: 450 });
        // step = 450 / 200 = 2.
        expect(param.sparkline).toHaveLength(225);
        expect(param.sparkline.slice(0, 3)).toEqual([0, 2, 4]);

        clipboard.slot = new TextEncoder().encode('{"kind":"param","version":9}');
        expect(await call("notebook_read_clipboard_payload")).toEqual({
            ok: true,
            available: false,
        });
        expect(await call("notebook_read_clipboard_image")).toEqual({ ok: true, available: false });
    });

    it("previews v1 and odd param payloads like Rust", () => {
        expect(
            paramPreview({ values: [1, "x", 3], frame_period_ms: "bad", framePeriodMs: 5 }),
        ).toEqual({
            param: "",
            framePeriodMs: 0,
            frameCount: 3,
            sparkline: [1, 0, 3],
        });
        expect(paramPreview({ segments: "no", values: null })).toEqual({
            param: "",
            framePeriodMs: 0,
            frameCount: 0,
            sparkline: [],
        });
    });
});

describe("notebook exports", () => {
    it("embeds attachments as data URIs and reports the missing ones", async () => {
        const { fs, requests, call } = makeSession("/out/My Notes.md");
        await call("notebook_put_asset", {
            assetId: "img-1",
            kind: "image",
            ext: "png",
            dataBase64: PNG,
        });
        const reply = await call("notebook_export_document", {
            suggestedName: "../My Notes",
            extension: ".MD",
            content: "![a](hifi-asset://img-1.png#w=20) ![b](hifi-asset://gone)",
        });
        expect(reply).toEqual({
            ok: true,
            canceled: false,
            path: "/out/My Notes.md",
            missingAssets: ["gone"],
        });
        expect(requests[0]).toEqual({
            filters: [{ name: "Markdown Document", extensions: ["md"] }],
            fileName: "..My Notes.md",
        });
        const written = new TextDecoder().decode(
            (await fs.readRange("/out/My Notes.md", 0, 1000))!,
        );
        expect(written).toBe(`![a](data:image/png;base64,${PNG}) ![b](hifi-asset://gone)`);
    });

    it("refuses a picked path with another extension, and answers a cancel", async () => {
        const wrong = makeSession("/out/notes.txt");
        expect(
            await wrong.call("notebook_export_document", {
                suggestedName: "n",
                extension: "html",
                content: "",
            }),
        ).toEqual({ ok: false, error: "notebook_export_extension_mismatch" });
        const cancel = makeSession(null);
        expect(
            await cancel.call("notebook_export_document", {
                suggestedName: "n",
                extension: "md",
                content: "",
            }),
        ).toEqual({ ok: true, canceled: true });
    });

    it("saves an attachment's bytes under a sanitized name", async () => {
        const { fs, requests, call } = makeSession("/out/pic.png");
        await call("notebook_put_asset", {
            assetId: "img-1",
            kind: "image",
            ext: "png",
            dataBase64: PNG,
        });
        expect(
            await call("notebook_save_asset_as", { assetId: "img-1", suggestedName: " " }),
        ).toEqual({
            ok: true,
            canceled: false,
            path: "/out/pic.png",
        });
        expect(requests[0]).toEqual({
            filters: [{ name: "PNG File", extensions: ["png"] }],
            fileName: "img-1.png",
        });
        expect(await fs.readRange("/out/pic.png", 0, 10)).toEqual(
            new Uint8Array([137, 80, 78, 71]),
        );
        expect(await call("notebook_save_asset_as", { assetId: "zzz" })).toEqual({
            ok: false,
            error: "notebook_asset_not_found",
        });
    });
});
