/**
 * The stage-E5c timeline clipboard commands through the TS backend: what a copy writes into
 * the host's clipboard (fragment bytes, summary, REAPERMedia), how a paste merges it as one
 * undo step or falls back to REAPERMedia, the probes, and the plain-text / param-line slot
 * commands. The fragments themselves are pinned against the app crate by
 * `kernel/projectFragment.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import { memoryFs, type MemoryFs } from "../kernel/memoryFs.ts";
import { decodeFragment } from "../kernel/projectFragment.ts";
import { FIXTURES } from "../kernel/testing/parityTrace.ts";
import { createTsBackend } from "./backend.ts";
import type { HostClipboard } from "./session.ts";
import { MAX_CLIPBOARD_TEXT_BYTES } from "./timelineClipboardCommands.ts";

type Reply = Record<string, unknown> & { ok: boolean; error?: string };
type Payload = Reply & {
    tracks: Array<{ id: string; name: string; parent_id: string | null }>;
    clips: Array<{ id: string; name: string; track_id: string; start_sec: number }>;
    created_clip_ids?: string[];
    created_track_ids?: string[];
};

async function fixtureFs(): Promise<MemoryFs> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readdirSync(path: string, options: { recursive: true }): string[];
        statSync(path: string): { isFile(): boolean };
        readFileSync(path: string): Uint8Array;
    };
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const root = new URL(
        "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/reaper/",
        import.meta.url,
    ).pathname;
    for (const rel of nodeFs.readdirSync(root, { recursive: true })) {
        if (!nodeFs.statSync(root + rel).isFile()) continue;
        fs.writeFile(
            `${FIXTURES}/ts-port/reaper/${rel}`,
            new Uint8Array(nodeFs.readFileSync(root + rel)),
        );
    }
    return fs;
}

/** An in-memory system clipboard: one private slot, REAPERMedia beside it, plain text. */
class FakeClipboard implements HostClipboard {
    slot: Uint8Array | null = null;
    reaper: Uint8Array | null = null;
    text: string | null = null;
    failWrites = false;

    readObject() {
        return Promise.resolve({ ok: true as const, value: this.slot });
    }
    writeObject(bytes: Uint8Array, summary: string, reaperMedia: Uint8Array | null) {
        if (this.failWrites) return Promise.resolve({ ok: false as const, error: "busy" });
        // A write replaces the whole clipboard.
        this.slot = bytes;
        this.text = summary;
        this.reaper = reaperMedia;
        return Promise.resolve({ ok: true as const });
    }
    writeText(text: string) {
        this.slot = null;
        this.reaper = null;
        this.text = text;
        return Promise.resolve({ ok: true as const });
    }
    readReaperMedia() {
        return Promise.resolve(
            this.reaper === null
                ? { ok: false as const, error: "clipboard_empty" }
                : { ok: true as const, value: this.reaper },
        );
    }
    hasReaperMedia() {
        return Promise.resolve(this.reaper !== null);
    }
}

/** `null`: a host without a clipboard. */
async function setup(clipboard: HostClipboard | null = new FakeClipboard()) {
    const fs = await fixtureFs();
    const dyn: string[] = [];
    const pitch: string[] = [];
    let clock = 0;
    const backend = createTsBackend({
        fs,
        nowMs: () => (clock += 10),
        clipboard: clipboard ?? undefined,
        scheduleDynOrig: (root) => dyn.push(root),
        schedulePitchOrig: (root) => pitch.push(root),
    });
    const call = <T = Payload>(cmd: string, args?: Record<string, unknown>) =>
        backend.invoke(cmd, args) as Promise<T>;
    const history = () => backend.session.historyStateJson().records;
    const imported = await call("import_reaper_project", {
        rppPath: `${FIXTURES}/ts-port/reaper/project.rpp`,
    });
    expect(imported.ok).toBe(true);
    return { backend, call, history, dyn, pitch, imported };
}

describe("timeline clipboard commands", () => {
    it("copies clips into the slot with a summary and REAPERMedia", async () => {
        const clipboard = new FakeClipboard();
        const { call, dyn, imported, backend } = await setup(clipboard);
        const audio = imported.clips[0];
        const out = await call<Reply>("copy_timeline_clips", { clipIds: [audio.id] });
        expect(out.ok).toBe(true);
        expect(out.clipCount).toBe(1);
        const decoded = decodeFragment(clipboard.slot!);
        expect(decoded.ok).toBe(true);
        if (!decoded.ok) return;
        expect(out.kind).toBe(decoded.value.kind);
        expect(decoded.value.source_project_name).toBe(backend.session.project.name);
        expect(decoded.value.timeline.clips.map((c) => c.id)).toEqual([audio.id]);
        expect(clipboard.text).toMatch(/^HiFiShifter: /);
        expect(out.reaperExportedClipCount).toBe(1);
        expect(clipboard.reaper).not.toBeNull();
        expect(clipboard.text).toMatch(/REAPERMedia: 1 clip\(s\) exported\. Paste in REAPER\.$/);
        // The energy channel of the clip's root is scheduled before the export.
        const tl = backend.session.timeline;
        const root = (() => {
            let t = tl.tracks.find((x) => x.id === audio.track_id)!;
            while (t.parent_id !== null) t = tl.tracks.find((x) => x.id === t.parent_id)!;
            return t.id;
        })();
        expect(dyn).toEqual([root]);
    });

    it("pastes a copy at the playhead as one undo step and probes it first", async () => {
        const clipboard = new FakeClipboard();
        const { call, history, imported, pitch, backend } = await setup(clipboard);
        const ids = imported.clips.slice(0, 2).map((c) => c.id);
        await call("copy_timeline_clips", { clipIds: ids });
        const probe = await call<Reply>("has_timeline_clipboard");
        expect(probe.ok).toBe(true);
        expect(probe.available).toBe(true);
        expect(probe.clipCount).toBe(2);
        expect(await call<Reply>("clipboard_kind")).toEqual({ ok: true, kind: probe.kind });

        const before = history().length;
        const out = await call("paste_timeline_clipboard");
        expect(out.ok).toBe(true);
        expect(history()).toHaveLength(before + 1);
        expect(history().at(-1)?.label).toBe("paste_objects");
        expect(out.created_clip_ids).toHaveLength(2);
        expect(out.importedClipCount).toBe(2);
        expect(out.sourceProject).toBe(probe.sourceProject);
        expect(out.clips.length).toBe(imported.clips.length + 2);
        // A clip paste schedules pitch analysis on the roots it touched.
        const tl = backend.session.timeline;
        const rootOf = (trackId: string): string => {
            const t = tl.tracks.find((x) => x.id === trackId)!;
            return t.parent_id === null ? t.id : rootOf(t.parent_id);
        };
        for (const c of out.clips.filter((c) => out.created_clip_ids!.includes(c.id)))
            expect(pitch).toContain(rootOf(c.track_id));
        // The earliest pasted clip lands at the playhead (0 here).
        const created = new Set(out.created_clip_ids);
        const starts = out.clips.filter((c) => created.has(c.id)).map((c) => c.start_sec);
        expect(Math.min(...starts)).toBe(0);
        // Pasting twice gives fresh ids.
        const again = await call("paste_timeline_clipboard");
        expect(again.created_clip_ids?.some((id) => created.has(id))).toBe(false);
    });

    it("copies tracks and pastes them as new tracks", async () => {
        const clipboard = new FakeClipboard();
        const { call, imported } = await setup(clipboard);
        const track = imported.tracks.find((t) => t.parent_id === null)!;
        const out = await call<Reply>("copy_timeline_tracks", { trackIds: [track.id] });
        expect(out.ok).toBe(true);
        expect(out.kind).toBe("tracks");
        const pasted = await call("paste_timeline_clipboard", { mode: "tracks" });
        expect(pasted.ok).toBe(true);
        expect(pasted.created_track_ids?.length).toBe(out.trackCount);
        expect(pasted.tracks.length).toBe(imported.tracks.length + (out.trackCount as number));
        expect(await call<Reply>("copy_timeline_tracks", { trackIds: [] })).toEqual({
            ok: false,
            error: "no_tracks_selected",
        });
        expect(await call<Reply>("copy_timeline_clips", { clipIds: ["nope"] })).toEqual({
            ok: false,
            error: "no_clips_selected",
        });
    });

    it("keeps one slot: a param-line copy replaces the timeline payload", async () => {
        const clipboard = new FakeClipboard();
        const { call, imported } = await setup(clipboard);
        await call("copy_timeline_clips", { clipIds: [imported.clips[0].id] });
        const binary = await call<Reply>("read_system_clipboard_object");
        expect(binary).toEqual({ ok: true, available: false });

        const param = JSON.stringify({ version: 2, kind: "param", segments: [] });
        expect(await call<Reply>("write_system_clipboard_object", { payload: param })).toEqual({
            ok: true,
        });
        expect(clipboard.text).toBe("HiFiShifter data copied. Paste in HiFiShifter.");
        expect(clipboard.reaper).toBeNull();
        expect(await call<Reply>("clipboard_kind")).toEqual({ ok: true, kind: "param" });
        expect(await call<Reply>("read_system_clipboard_object")).toEqual({
            ok: true,
            available: true,
            payload: param,
        });
        expect(await call<Reply>("has_timeline_clipboard")).toEqual({
            ok: true,
            available: false,
        });
        // No fragment and no REAPERMedia: both failures are reported.
        expect(await call<Reply>("paste_timeline_clipboard")).toEqual({
            ok: false,
            error: "timeline_clipboard_empty; Reaper clipboard: clipboard_empty",
        });
        await call("write_system_clipboard_object", { payload: param, textSummary: "  " });
        expect(clipboard.text).toBe("HiFiShifter data copied. Paste in HiFiShifter.");
        await call("write_system_clipboard_object", { payload: param, textSummary: "1 line" });
        expect(clipboard.text).toBe("1 line");
    });

    it("falls back to REAPERMedia when the slot holds no fragment", async () => {
        const clipboard = new FakeClipboard();
        const { call, imported } = await setup(clipboard);
        await call("copy_timeline_clips", { clipIds: [imported.clips[0].id] });
        if (clipboard.reaper === null) throw new Error("the copy exported no REAPERMedia");
        // Another app's JSON in the slot (the plugin's host items) is not ours.
        clipboard.slot = new TextEncoder().encode(
            JSON.stringify({ format: "hifishifter-host-items-2", version: 1, items: [] }),
        );
        expect(await call<Reply>("clipboard_kind")).toEqual({ ok: true, kind: null });
        expect(await call<Reply>("has_timeline_clipboard")).toEqual({
            ok: true,
            available: true,
            kind: "reaper",
        });
        const out = await call("paste_timeline_clipboard");
        expect(out.ok).toBe(true);
        expect(out.created_clip_ids).toHaveLength(1);
        expect(out.sourceProject).toBeUndefined();
    });

    it("schedules each copied root's energy channel once, in id order", async () => {
        const { call, dyn, imported, backend } = await setup();
        const tl = backend.session.timeline;
        const rootOf = (trackId: string): string => {
            const t = tl.tracks.find((x) => x.id === trackId)!;
            return t.parent_id === null ? t.id : rootOf(t.parent_id);
        };
        const ids = [...imported.clips].reverse().map((c) => c.id);
        await call("copy_timeline_clips", { clipIds: [...ids, ...ids] });
        const roots = [...new Set(imported.clips.map((c) => rootOf(c.track_id)))].sort();
        expect(roots.length).toBeGreaterThan(1);
        expect(dyn).toEqual(roots);
    });

    it("treats unknown slot data as nothing to paste", async () => {
        const clipboard = new FakeClipboard();
        const { call } = await setup(clipboard);
        clipboard.slot = new TextEncoder().encode(JSON.stringify({ version: 3, kind: "param" }));
        expect(await call<Reply>("clipboard_kind")).toEqual({ ok: true, kind: null });
        clipboard.slot = new Uint8Array([0x81, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0x01]);
        expect(await call<Reply>("clipboard_kind")).toEqual({ ok: true, kind: null });
        expect(await call<Reply>("paste_timeline_clipboard")).toEqual({
            ok: false,
            error: "timeline_clipboard_empty; Reaper clipboard: clipboard_empty",
        });
    });

    it("writes plain text within the size limit", async () => {
        const clipboard = new FakeClipboard();
        const { call } = await setup(clipboard);
        expect(await call<Reply>("write_clipboard_text", { text: "/a/b.wav" })).toEqual({
            ok: true,
        });
        expect(clipboard.text).toBe("/a/b.wav");
        expect(await call<Reply>("write_clipboard_text", { text: "" })).toEqual({
            ok: false,
            error: "empty clipboard text",
        });
        expect(
            await call<Reply>("write_clipboard_text", {
                text: "é".repeat(MAX_CLIPBOARD_TEXT_BYTES / 2 + 1),
            }),
        ).toEqual({ ok: false, error: "clipboard text too large" });
    });

    it("answers without a clipboard or when a write fails", async () => {
        const none = await setup(null);
        const id = none.imported.clips[0].id;
        expect(await none.call<Reply>("copy_timeline_clips", { clipIds: [id] })).toEqual({
            ok: false,
            error: "clipboard_unsupported_platform",
        });
        expect(await none.call<Reply>("clipboard_kind")).toEqual({ ok: true, kind: null });
        expect(await none.call<Reply>("has_timeline_clipboard")).toEqual({
            ok: true,
            available: false,
        });
        expect(await none.call<Reply>("read_system_clipboard_object")).toEqual({
            ok: false,
            error: "clipboard_unsupported_platform",
        });
        expect(await none.call<Reply>("write_clipboard_text", { text: "x" })).toEqual({
            ok: false,
            error: "clipboard_unsupported_platform",
        });

        const busy = new FakeClipboard();
        busy.failWrites = true;
        const failing = await setup(busy);
        expect(
            await failing.call<Reply>("copy_timeline_clips", {
                clipIds: [failing.imported.clips[0].id],
            }),
        ).toEqual({ ok: false, error: "busy" });
    });
});
