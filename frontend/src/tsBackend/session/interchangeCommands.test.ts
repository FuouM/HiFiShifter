/**
 * The stage-E5a import and paste commands through the TS backend: argument names as the
 * registry sends them, reply shapes, the undo step each leaves, and what they ask of the host
 * (file picker, clipboard, channel policy, pitch scheduling). The imports themselves are pinned
 * against the kernel by the `kernel/interchange/**` parity tests.
 */
import { describe, expect, it } from "vitest";

import { memoryFs, type MemoryFs } from "../kernel/memoryFs.ts";
import { FIXTURES } from "../kernel/testing/parityTrace.ts";
import type { Clip } from "../serde/kernelSchema.gen.ts";
import { createTsBackend } from "./backend.ts";
import type { HostClipboard } from "./session.ts";

type Reply = Record<string, unknown> & { ok: boolean };
type Payload = Reply & {
    tracks: Array<{ id: string; name: string }>;
    clips: Array<{ id: string; name: string; track_id: string }>;
    bpm: number;
    tempo_map: Array<{ bpm: number; scale: unknown }> | null;
    project: { beats_per_bar: number; time_signature_denominator: number; dirty: boolean };
    skipped_files?: string[];
    created_clip_ids?: string[];
    created_track_ids?: string[];
    error?: string;
};

async function fixtureFs(): Promise<MemoryFs> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readdirSync(path: string, options: { recursive: true }): string[];
        statSync(path: string): { isFile(): boolean };
        readFileSync(path: string): Uint8Array;
    };
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    for (const dir of ["ts-port/reaper", "ts-port/vocalshifter"]) {
        const root = new URL(
            `../../../../backend/hifishifter-kernel/tests/fixtures/${dir}/`,
            import.meta.url,
        ).pathname;
        for (const rel of nodeFs.readdirSync(root, { recursive: true })) {
            if (!nodeFs.statSync(root + rel).isFile()) continue;
            fs.writeFile(
                `${FIXTURES}/${dir}/${rel}`,
                new Uint8Array(nodeFs.readFileSync(root + rel)),
            );
        }
    }
    return fs;
}

const PASTE = `<ITEM
POSITION 3
LENGTH 1.5
NAME "pasted vox"
<SOURCE WAVE
FILE "${FIXTURES}/ts-port/reaper/media/vox.wav"
>
<PITCHENV
ACT 1 -1
PT 0 -2 0
>
>
TRACKSKIP 1 1
<ITEM
POSITION 4
LENGTH 2
NAME "far"
<SOURCE MIDI
HASDATA 1 960 QN
E 0 90 3c 64
E 960 80 3c 00
>
>
<ITEM
POSITION 4.5
LENGTH 1
<SOURCE WAVE
FILE "${FIXTURES}/missing.wav"
>
>
`;

async function setup(extra: { clipboard?: HostClipboard; picked?: string | null } = {}) {
    const fs = await fixtureFs();
    const scheduled: string[] = [];
    const policyCalls: Clip[][] = [];
    const titles: string[] = [];
    let clock = 0;
    const backend = createTsBackend({
        fs,
        nowMs: () => (clock += 10),
        schedulePitchOrig: (root) => scheduled.push(root),
        applyChannelPolicy: (clips) => {
            policyCalls.push(clips);
            return Promise.resolve(0);
        },
        setWindowTitle: (t) => titles.push(t),
        clipboard: extra.clipboard,
        pickFile:
            extra.picked === undefined ? undefined : () => Promise.resolve(extra.picked ?? null),
    });
    const call = <T = Payload>(cmd: string, args?: Record<string, unknown>) =>
        backend.invoke(cmd, args) as Promise<T>;
    const history = () => backend.session.historyStateJson().records;
    return { backend, call, history, scheduled, policyCalls, titles };
}

const clipboardOf = (text: string | null): HostClipboard => ({
    readReaperMedia: () =>
        Promise.resolve(
            text === null
                ? { ok: false as const, error: "clipboard_empty" }
                : { ok: true as const, value: new TextEncoder().encode(text) },
        ),
    hasReaperMedia: () => Promise.resolve(text !== null),
});

describe("interchange commands", () => {
    it("imports a REAPER project as one undo step with its tempo map and meter", async () => {
        const { call, history, scheduled, titles } = await setup();
        const before = history().length;
        const out = await call("import_reaper_project", {
            rppPath: `${FIXTURES}/ts-port/reaper/project.rpp`,
        });
        expect(out.ok).toBe(true);
        expect(out.tracks.length).toBeGreaterThan(0);
        expect(out.clips.length).toBeGreaterThan(0);
        expect(history()).toHaveLength(before + 1);
        expect(history().at(-1)?.label).toBe("import_project");
        // TEMPO 100 3 4: the tempo map wins, its first point carries the project scale.
        expect(out.bpm).toBe(100);
        expect(out.tempo_map?.[0].bpm).toBe(100);
        expect(out.tempo_map?.[0].scale).not.toBeNull();
        expect(out.project.beats_per_bar).toBe(3);
        expect(out.project.time_signature_denominator).toBe(4);
        expect(out.project.dirty).toBe(true);
        expect(titles.at(-1)).toMatch(/\*$/);
        // MIDI items import as pitch references by default, so their roots are scheduled.
        expect(scheduled.length).toBeGreaterThan(0);
        const skipped = out.skipped_files ?? [];
        expect(new Set(skipped).size).toBe(skipped.length);
    });

    it("reports a REAPER project that cannot be read without touching the session", async () => {
        const { call, history } = await setup();
        const before = history().length;
        const tracks = (await call("get_timeline_state")).tracks;
        const out = await call("import_reaper_project", { rppPath: "/nowhere.rpp" });
        expect(out.ok).toBe(false);
        expect(out.error).toBe("import_parse_failed");
        expect(out.tracks).toEqual(tracks);
        expect(history()).toHaveLength(before);
    });

    it("imports a VocalShifter project through the channel policy", async () => {
        const { call, history, policyCalls, scheduled } = await setup();
        const out = await call("import_vocalshifter_project", {
            vspPath: `${FIXTURES}/ts-port/vocalshifter/main.vshp`,
        });
        expect(out.ok).toBe(true);
        expect(history().at(-1)?.label).toBe("import_vocalshifter");
        expect(policyCalls).toHaveLength(1);
        expect(policyCalls[0].length).toBe(out.clips.length);
        expect(out.bpm).toBe(100);
        expect(out.project.beats_per_bar).toBe(3);
        expect(out.skipped_files).toContain("media/missing.wav");
        expect(scheduled.length).toBeGreaterThan(0);
        // A second import merges: tracks are appended, the bpm stays.
        const again = await call("import_vocalshifter_project", {
            vspPath: `${FIXTURES}/ts-port/vocalshifter/minimal.vshp`,
        });
        expect(again.tracks.length).toBe(out.tracks.length + 1);
        expect(again.bpm).toBe(100);
    });

    it("tells a missing VocalShifter file from an unreadable one", async () => {
        const { call } = await setup();
        const missing = await call("import_vocalshifter_project", { vspPath: "/x.vshp" });
        expect([missing.ok, missing.error]).toEqual([false, "import_read_failed"]);
        const bad = await call("import_vocalshifter_project", {
            vspPath: `${FIXTURES}/ts-port/vocalshifter/bad_magic.vshp`,
        });
        expect([bad.ok, bad.error]).toEqual([false, "import_parse_failed"]);
    });

    it("pastes REAPERMedia at the playhead and lists what it created", async () => {
        const { call, history } = await setup({ clipboard: clipboardOf(PASTE) });
        expect(await call("has_reaper_clipboard")).toEqual({ ok: true, available: true });
        await call("add_track", { name: "A" });
        const before = history().length;
        const out = await call("paste_reaper_clipboard", { selectionStartFrame: 0 });
        expect(out.ok).toBe(true);
        expect(history()).toHaveLength(before + 1);
        expect(history().at(-1)?.label).toBe("paste_objects");
        // The item whose file is missing still becomes a clip (offline), and is reported.
        const created = new Set(out.created_clip_ids);
        expect(out.clips.filter((c) => created.has(c.id)).map((c) => c.name)).toEqual([
            "pasted vox",
            "far",
            "missing",
        ]);
        expect(out.created_track_ids).toHaveLength(1);
        // The kernel lists a missing source twice, and unlike the project import the Rust
        // paste command does not dedupe it.
        expect(out.skipped_files).toEqual([`${FIXTURES}/missing.wav`, `${FIXTURES}/missing.wav`]);
    });

    it("answers without clipboard data", async () => {
        const none = await setup();
        expect(await none.call("has_reaper_clipboard")).toEqual({ ok: true, available: false });
        expect(await none.call("paste_reaper_clipboard")).toEqual({
            ok: false,
            error: "clipboard_unsupported_platform",
        });
        const empty = await setup({ clipboard: clipboardOf(null) });
        expect(await empty.call("paste_reaper_clipboard")).toEqual({
            ok: false,
            error: "clipboard_empty",
        });
        const junk = await setup({ clipboard: clipboardOf("") });
        const out = await junk.call("paste_reaper_clipboard");
        expect(out.ok).toBe(false);
        expect(out.error).toMatch(/^parse_failed: /);
    });

    it("opens the import dialogs through the host picker", async () => {
        const picked = await setup({ picked: "/p/song.rpp" });
        expect(await picked.call("open_reaper_dialog")).toEqual({
            ok: true,
            canceled: false,
            path: "/p/song.rpp",
        });
        const canceled = await setup({ picked: null });
        expect(await canceled.call("open_vocalshifter_dialog")).toEqual({
            ok: true,
            canceled: true,
        });
        const headless = await setup();
        expect(await headless.call("open_reaper_dialog")).toEqual({ ok: true, canceled: true });
    });
});
