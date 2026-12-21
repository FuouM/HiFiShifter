/**
 * The TS session against the behavior of `AppState` (src-tauri `state/app.rs` and its tests):
 * the commit tail, undo/redo/jump, notes merging, undo groups, selection notes, and the
 * project commands on an in-memory file system.
 */
import { describe, expect, it } from "vitest";

import v8 from "../../../../backend/hifishifter-kernel/tests/fixtures/projects/v8-current.json?raw";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { PathOps } from "../kernel/host.ts";
import { toPayload } from "../kernel/payload.ts";
import { createTsBackend, type TsBackendHandle } from "./backend.ts";
import { resolveProjectSavePath } from "./projectCommands.ts";

type Reply = Record<string, unknown> & {
    ok: boolean;
    tracks?: Array<{ id: string; name: string }>;
    revision?: number;
    undo_depth?: number;
    redo_depth?: number;
    notes_markdown?: string;
};

function setup(files: Record<string, string> = {}) {
    const fs = memoryFs({
        flavor: "posix",
        cwd: "/",
        files: Object.fromEntries(
            Object.entries(files).map(([k, v]) => [k, new TextEncoder().encode(v)]),
        ),
    });
    let clock = 1_000;
    const titles: string[] = [];
    const backend = createTsBackend({
        fs,
        nowMs: () => (clock += 10),
        setWindowTitle: (t) => titles.push(t),
    });
    const events: unknown[] = [];
    backend.listen("history_state", (p) => events.push(p));
    const call = (cmd: string, args?: Record<string, unknown>) =>
        backend.invoke(cmd, args) as Promise<Reply>;
    return { fs, backend, call, events, titles };
}

function addTrack(backend: TsBackendHandle, name: string): void {
    backend.session.commitTimeline("add_track", (tl: TimelineState) => {
        const track = structuredClone(tl.tracks[0]);
        track.id = `track_${name}`;
        track.name = name;
        track.order = tl.tracks.length;
        tl.tracks.push(track);
    });
}

describe("TS session", () => {
    it("answers get_timeline_state with a fresh revision and the project meta", async () => {
        const { call } = setup();
        const a = await call("get_timeline_state");
        const b = await call("get_timeline_state");
        expect(a.ok).toBe(true);
        expect(a.tracks?.map((t) => t.name)).toEqual(["Main"]);
        expect(b.revision).toBe((a.revision ?? 0) + 1);
        expect((a.project as { name: string }).name).toBe("Untitled");
        // History depths are only on history replies.
        expect("undo_depth" in a).toBe(false);
        const lite = await call("get_timeline_state_lite");
        expect(lite.revision).toBe((b.revision ?? 0) + 1);
        expect((lite.project as { name: string }).name).toBe("Untitled");
        expect(lite.tracks?.map((t) => t.name)).toEqual(["Main"]);
    });

    it("undoes, redoes and refuses steps past either end", async () => {
        const { backend, call, events, titles } = setup();
        addTrack(backend, "A");
        addTrack(backend, "B");
        expect(events.length).toBe(2);
        expect(titles.at(-1)).toBe("HiFiShifter - Untitled*");
        const undo = await call("history_step", { delta: -1 });
        expect(undo.ok).toBe(true);
        expect(undo.tracks?.map((t) => t.name)).toEqual(["Main", "A"]);
        expect([undo.undo_depth, undo.redo_depth]).toEqual([1, 1]);
        const redo = await call("history_step", { delta: 1 });
        expect(redo.tracks?.map((t) => t.name)).toEqual(["Main", "A", "B"]);
        const past = await call("history_step", { delta: 1 });
        expect(past.ok).toBe(false);
        expect([past.undo_depth, past.redo_depth]).toEqual([2, 0]);
        const seek = await call("history_seek", { position: 0 });
        expect(seek.tracks?.map((t) => t.name)).toEqual(["Main"]);
        const history = (await call("get_history_state")) as unknown as {
            position: number;
            records: Array<{ label: string | null }>;
        };
        expect(history.position).toBe(0);
        expect(history.records.map((r) => r.label)).toEqual([null, "add_track", "add_track"]);
        // The older command names move the same history.
        expect((await call("redo_timeline")).tracks?.map((t) => t.name)).toEqual(["Main", "A"]);
        expect((await call("undo_timeline")).tracks?.map((t) => t.name)).toEqual(["Main"]);
        const jump = await call("set_history_position", { position: 2 });
        expect(jump.tracks?.map((t) => t.name)).toEqual(["Main", "A", "B"]);
        await expect(call("set_history_position", { position: 0.5 })).rejects.toThrow();
        await call("set_history_position", { position: 0 });
        // A new edit after the jump drops the redo branch.
        addTrack(backend, "C");
        const after = (await call("get_history_state")) as unknown as { records: unknown[] };
        expect(after.records.length).toBe(2);
    });

    it("merges consecutive notes writes into one step until sealed", async () => {
        const { call } = setup();
        await call("set_project_notes", { notesMarkdown: "a" });
        await call("set_project_notes", { notesMarkdown: "ab" });
        let history = (await call("get_history_state")) as unknown as { records: unknown[] };
        expect(history.records.length).toBe(2);
        await call("seal_project_notes_history");
        await call("set_project_notes", { notesMarkdown: "abc" });
        history = (await call("get_history_state")) as unknown as { records: unknown[] };
        expect(history.records.length).toBe(3);
        const undo = await call("history_step", { delta: -1 });
        expect(undo.notes_markdown).toBe("ab");
        const undo2 = await call("history_step", { delta: -1 });
        expect(undo2.notes_markdown).toBe("");
        const meta = (await call("get_project_meta")) as unknown as { notes_markdown: string };
        expect(meta.notes_markdown).toBe("");
    });

    it("makes one undo step of an undo group", async () => {
        const { backend, call } = setup();
        const begin = await call("begin_undo_group", { label: "import_media" });
        expect([begin.undo_depth, begin.redo_depth]).toEqual([1, 0]);
        addTrack(backend, "A");
        addTrack(backend, "B");
        expect(await call("end_undo_group")).toEqual({ ok: true });
        const undo = await call("history_step", { delta: -1 });
        expect(undo.tracks?.map((t) => t.name)).toEqual(["Main"]);
        expect(undo.undo_depth).toBe(0);
    });

    it("brings an edge-stretch selection back on undo and redo", async () => {
        const { backend, call } = setup();
        backend.session.commitTimeline("edit_clip", () => undefined);
        const refused = await call("record_param_selection_step", { before: [], after: [] });
        expect(refused).toEqual({ ok: false, reason: "step-is-not-param-curve" });
        backend.session.commitTimeline("param_curve", () => undefined);
        const ok = await call("record_param_selection_step", {
            before: [[1.4, 2.6]],
            after: [[2.5, -3]],
        });
        expect(ok).toEqual({ ok: true });
        const undo = await call("history_step", { delta: -1 });
        expect(undo.param_selection_restore).toEqual([[1, 3]]);
        const redo = await call("history_step", { delta: 1 });
        expect(redo.param_selection_restore).toEqual([[3, 0]]);
    });

    it("opens, saves and reopens a project", async () => {
        const { backend, call, fs } = setup({ "/proj/v8-current.json": v8 });
        const opened = await call("open_project", { projectPath: "/proj/v8-current.json" });
        expect(opened.ok).toBe(true);
        expect("error" in opened).toBe(false);
        expect((opened.project as { name: string; dirty: boolean }).name).toBe("v8-current");
        const firstTimeline = toPayload(backend.session.timeline);
        const saved = await call("save_project_to_path", { projectPath: "/proj/copy" });
        expect(saved.ok).toBe(true);
        expect(saved.path).toBe("/proj/copy.hshp");
        expect(await fs.exists("/proj/copy.hshp")).toBe(true);
        expect((saved.timeline as Reply).ok).toBe(true);
        const meta = (await call("get_project_meta")) as unknown as {
            path: string;
            dirty: boolean;
            recent: string[];
        };
        expect(meta.path).toBe("/proj/copy.hshp");
        expect(meta.dirty).toBe(false);
        expect(meta.recent).toEqual(["/proj/copy.hshp", "/proj/v8-current.json"]);

        const reopened = await call("open_project", { projectPath: "/proj/copy.hshp" });
        expect(reopened.ok).toBe(true);
        const again = toPayload(backend.session.timeline);
        // Saving pins the project length to the clips; everything else comes back as it was.
        expect({ ...again, project_sec: null }).toEqual({ ...firstTimeline, project_sec: null });
    });

    it("warns before opening a newer project and before overwriting another version", async () => {
        const newer = JSON.parse(v8) as { version: number };
        newer.version = 99;
        const older = JSON.parse(v8) as { version: number };
        older.version = 7;
        const { call } = setup({
            "/proj/newer.json": JSON.stringify(newer),
            "/proj/older.json": JSON.stringify(older),
        });
        const opened = await call("open_project", { projectPath: "/proj/newer.json" });
        expect(opened.project_version_too_new).toBe(true);
        expect(opened.project_file_version).toBe(99);
        const save = await call("save_project_to_path", { projectPath: "/proj/older.json" });
        expect(save).toMatchObject({ ok: false, versionConflict: true, existingVersion: 7 });
        const forced = await call("save_project_to_path", {
            projectPath: "/proj/older.json",
            force: true,
        });
        expect(forced.ok).toBe(true);
    });

    it("reports a missing file and a plain save without a path", async () => {
        const { call } = setup();
        const opened = await call("open_project", { projectPath: "/nope.hshp" });
        expect(opened.ok).toBe(false);
        expect(typeof opened.error).toBe("string");
        expect(await call("save_project")).toEqual({ ok: false, canceled: true, needsPath: true });
    });

    it("starts a new project", async () => {
        const { backend, call } = setup();
        addTrack(backend, "A");
        const fresh = await call("new_project");
        expect(fresh.tracks?.map((t) => t.name)).toEqual(["Main"]);
        const history = (await call("get_history_state")) as unknown as { undoDepth: number };
        expect(history.undoDepth).toBe(0);
    });
});

describe("save path rules", () => {
    const ops = new PathOps("posix");
    it("completes, accepts and refuses extensions as the Rust app does", () => {
        expect(resolveProjectSavePath(ops, "/a/b", "hshp")).toEqual({
            ok: true,
            path: "/a/b.hshp",
        });
        expect(resolveProjectSavePath(ops, "/a/b.HSP", "hshp")).toEqual({
            ok: true,
            path: "/a/b.HSP",
        });
        expect(resolveProjectSavePath(ops, "/a/b.json", "hshp")).toEqual({
            ok: false,
            error: "format_extension_mismatch",
        });
        expect(resolveProjectSavePath(ops, "/a/b.wav", "json")).toEqual({
            ok: false,
            error: "unsupported_project_extension",
        });
    });
});
