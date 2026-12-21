/**
 * `paste_vocalshifter_clipboard` through the TS backend: which file in VocalShifter's
 * clipboard folder wins, how the command arguments become the selection window, and the
 * project branch's host hooks. The pastes themselves are pinned against the app crate by
 * `kernel/interchange/vocalshifter/clb.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import { PathOps } from "../kernel/host.ts";
import {
    findLatestClipboard,
    MAX_CLIPBOARD_BYTES,
    parseClbBytes,
    parseClbFile,
} from "../kernel/interchange/vocalshifter/clb.ts";
import { ParamSelectionWindow } from "../kernel/paramSelection.ts";
import { memoryFs, type MemoryFs } from "../kernel/memoryFs.ts";
import { FIXTURES, seed } from "../kernel/testing/parityTrace.ts";
import type { Clip } from "../serde/kernelSchema.gen.ts";
import { createTsBackend } from "./backend.ts";

const DIR = "/tmp/vocalshifter_tmp";
const PATHS = new PathOps("posix");

/** One `.clb` record: time, disabled, pitch cents, FRM, VOL, PAN, DYN, -, BRE. */
function clb(points: Array<[number, number]>): Uint8Array {
    const out = new Uint8Array(points.length * 0x80);
    const view = new DataView(out.buffer);
    points.forEach(([t, cents], i) => {
        view.setFloat64(i * 0x80, t, true);
        view.setFloat64(i * 0x80 + 16, cents, true);
        view.setFloat64(i * 0x80 + 32, 1, true);
    });
    return out;
}

async function vocalshifterFs(): Promise<MemoryFs> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readdirSync(path: string, options: { recursive: true }): string[];
        statSync(path: string): { isFile(): boolean };
        readFileSync(path: string): Uint8Array;
    };
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const root = new URL(
        "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/vocalshifter/",
        import.meta.url,
    ).pathname;
    for (const rel of nodeFs.readdirSync(root, { recursive: true })) {
        if (!nodeFs.statSync(root + rel).isFile()) continue;
        fs.writeFile(
            `${FIXTURES}/ts-port/vocalshifter/${rel}`,
            new Uint8Array(nodeFs.readFileSync(root + rel)),
        );
    }
    return fs;
}

async function setup(fs: MemoryFs, dir: string | undefined = DIR) {
    const policy: Clip[][] = [];
    const scheduled: string[] = [];
    let clock = 0;
    const published: number[] = [];
    const backend = createTsBackend({
        fs,
        onTimelinePublished: () => published.push(published.length),
        nowMs: () => (clock += 10),
        vocalShifterClipboardDir: dir,
        applyChannelPolicy: (clips) => {
            policy.push(clips);
            return Promise.resolve(0);
        },
        schedulePitchOrig: (root) => scheduled.push(root),
    });
    backend.session.timeline = await seed();
    backend.session.timeline.selected_track_id = "track_vox";
    const call = (args?: Record<string, unknown>) =>
        backend.invoke("paste_vocalshifter_clipboard", args) as Promise<
            Record<string, unknown> & { ok: boolean }
        >;
    const history = () => backend.session.historyStateJson().records;
    return { backend, call, history, policy, scheduled, published };
}

describe("VocalShifter clipboard folder", () => {
    it("picks the newest candidate, the first listed on a tie", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        expect(await findLatestClipboard(fs, PATHS, DIR)).toEqual({
            ok: false,
            error: "clipboard_not_found",
        });
        fs.writeFile(`${DIR}/other.txt`, new Uint8Array(1), 50);
        expect(await findLatestClipboard(fs, PATHS, DIR)).toEqual({
            ok: false,
            error: "clipboard_not_found",
        });
        // A file where the folder should be is no folder.
        expect(await findLatestClipboard(fs, PATHS, `${DIR}/other.txt`)).toEqual({
            ok: false,
            error: "clipboard_not_found",
        });
        fs.writeFile(`${DIR}/vocalshifter_le_id.clb`, new Uint8Array(0), 10);
        fs.writeFile(`${DIR}/vocalshifter_id.clb`, new Uint8Array(0), 10);
        expect(await findLatestClipboard(fs, PATHS, DIR)).toEqual({
            ok: true,
            value: { path: `${DIR}/vocalshifter_id.clb`, kind: "pitch_data" },
        });
        fs.writeFile(`${DIR}/vocalshifter_le_tr.clb.vsp`, new Uint8Array(0), 11);
        expect(await findLatestClipboard(fs, PATHS, DIR)).toEqual({
            ok: true,
            value: { path: `${DIR}/vocalshifter_le_tr.clb.vsp`, kind: "project" },
        });
        fs.writeFile(`${DIR}/vocalshifter_le_id.clb`, new Uint8Array(0), 12);
        expect((await findLatestClipboard(fs, PATHS, DIR)).ok && "pitch_data").toBe("pitch_data");
    });

    it("reads .clb records and refuses a misaligned stream", () => {
        const parsed = parseClbBytes(clb([[0.5, 6050]]));
        expect(parsed).toEqual({
            ok: true,
            value: [
                {
                    time_sec: 0.5,
                    disabled: false,
                    midi_pitch: Math.fround(60.5),
                    formant_cents: 0,
                    volume: 1,
                    pan: 0,
                    dyn_edit: 0,
                    breathiness: 0,
                },
            ],
        });
        expect(parseClbBytes(new Uint8Array(0x81))).toEqual({
            ok: false,
            error: "clipboard_invalid_format",
        });
    });

    it("refuses a file over the size cap before reading it", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        fs.writeFile(`${DIR}/big.clb`, new Uint8Array(MAX_CLIPBOARD_BYTES + 0x80));
        expect(await parseClbFile(fs, `${DIR}/big.clb`)).toEqual({
            ok: false,
            error: "clipboard_invalid_format",
        });
        expect(await parseClbFile(fs, `${DIR}/missing.clb`)).toEqual({
            ok: false,
            error: "clipboard_io_error",
        });
    });

    it("merges overlapping, touching and nested selection ranges", () => {
        const w = new ParamSelectionWindow(
            [
                { startFrame: 10, frameCount: 10 },
                { startFrame: 12, frameCount: 2 },
                { startFrame: 20, frameCount: 0 },
                { startFrame: 30, frameCount: 5 },
            ],
            null,
            null,
        );
        expect(w.origin).toBe(10);
        expect(w.ranges).toEqual([
            [10, 21],
            [30, 35],
        ]);
        expect([9, 10, 20, 21, 29, 34, 35].map((i) => w.allows(i))).toEqual([
            false,
            true,
            true,
            false,
            false,
            true,
            false,
        ]);
        const legacy = new ParamSelectionWindow(null, 5, null);
        expect([legacy.origin, legacy.allows(4), legacy.allows(1e9)]).toEqual([5, false, true]);
        const none = new ParamSelectionWindow(null, null, 3);
        expect([none.origin, none.allows(0)]).toEqual([null, true]);
    });
});

describe("paste_vocalshifter_clipboard", () => {
    it("answers clipboard_not_found without a folder", async () => {
        const { call } = await setup(memoryFs({ flavor: "posix", cwd: "/" }), undefined);
        expect(await call()).toEqual({ ok: false, error: "clipboard_not_found" });
    });

    it("pastes a parameter line through the selection arguments as one step", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        // Frames 0..4 at 5 ms, 60..64 semitones.
        fs.writeFile(
            `${DIR}/vocalshifter_id.clb`,
            clb([0, 1, 2, 3, 4].map((i) => [i * 0.005, 6000 + i * 100])),
            1,
        );
        const { call, history, backend, published } = await setup(fs);
        const before = history().length;
        const whole = await call();
        expect(whole).toEqual({ ok: true, updated: 5, filled: 0 });
        expect(published).toHaveLength(1);
        expect(history().at(-1)?.label).toBe("param_paste");
        expect(history().length).toBeGreaterThan(before);
        const pitch = () => backend.session.timeline.params_by_root_track.track_bus.pitch_edit;
        expect(pitch().slice(0, 5)).toEqual([60, 61, 62, 63, 64]);

        // Ranges: aligned to the first range's start, written only inside the ranges.
        const ranged = await call({
            selectionRanges: [
                { startFrame: 100, frameCount: 2 },
                { startFrame: 103, frameCount: 1 },
            ],
        });
        expect(ranged).toEqual({ ok: true, updated: 3, filled: 0 });
        expect(pitch().slice(100, 105)).toEqual([60, 61, 0, 63, 0]);

        // The legacy window: a start and a frame budget.
        expect(await call({ selectionStartFrame: 200, selectionMaxFrames: 2 })).toEqual({
            ok: true,
            updated: 2,
            filled: 0,
        });
        // Another parameter by name.
        expect(await call({ activeParam: "volume" })).toEqual({
            ok: true,
            updated: 5,
            filled: 0,
        });
        await expect(
            call({ selectionRanges: [{ startFrame: -1, frameCount: 1 }] }),
        ).rejects.toThrow(/invalid args/);
    });

    it("pastes a project's selected items through the channel policy", async () => {
        const fs = await vocalshifterFs();
        fs.writeFile(
            `${DIR}/vocalshifter_tr.clb.vshp`,
            (await fs.readRange(`${FIXTURES}/ts-port/vocalshifter/clip_items.vshp`, 0, 1 << 20))!,
            5,
        );
        // The media sit next to the clipboard project.
        for (const name of ["vox16.wav", "st24.wav", "f32.wav", "melody.mid", "notempo.mid"])
            fs.writeFile(
                `${DIR}/media/${name}`,
                (await fs.readRange(`${FIXTURES}/ts-port/vocalshifter/media/${name}`, 0, 1 << 20))!,
            );
        const { call, history, policy, scheduled } = await setup(fs);
        const out = await call();
        expect(out.ok).toBe(true);
        expect(history().at(-1)?.label).toBe("import_vocalshifter");
        expect((out.created_clip_ids as string[]).length).toBeGreaterThan(0);
        expect(policy).toHaveLength(1);
        expect(policy[0].length).toBe((out.created_clip_ids as string[]).length);
        expect(out.skipped_files).toContain("media/missing.wav");
        // MIDI pitch references are scheduled for analysis.
        expect(scheduled.length).toBeGreaterThan(0);
    });
});
