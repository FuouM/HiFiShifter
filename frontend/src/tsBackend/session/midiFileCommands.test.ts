/**
 * The stage-E7b MIDI file and clipboard commands the kernel trace does not cover, through the
 * command table: `read_midi_file_notes`, `read_midi_file_summary` (and its cache),
 * `export_midi_take`, `copy_midi_take`, `copy_midi_notes` and `paste_midi_notes`, with an
 * in-memory file system and clipboard. The bytes and takes themselves are pinned by the E7a
 * fixture (`kernel/midiExport.parity.test.ts`).
 */
import { describe, expect, it } from "vitest";

import inputsText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi/inputs.json?raw";
import { memoryFs, type MemoryFs } from "../kernel/memoryFs.ts";
import { buildMidiTakeBytes, parseSmfToTake, selectionToSmf } from "../kernel/midiExport.ts";
import { seed } from "../kernel/testing/parityTrace.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type { MidiTakeData } from "../serde/kernelSchema.gen.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import { CLIPBOARD_MIDI_CACHE_MAX } from "./midiFileCommands.ts";
import { Session } from "./session.ts";

const inputs = JSON.parse(inputsText) as Record<string, string>;
const unhex = (s: string) => Uint8Array.from(s.match(/../g) ?? [], (b) => parseInt(b, 16));
const RICH = unhex(inputs.rich);

async function setup(withClipboard = true) {
    const fs: MemoryFs = memoryFs({
        flavor: "posix",
        cwd: "/",
        files: { "/m/rich.mid": RICH, "/m/bad.mid": unhex(inputs.err_not_midi) },
    });
    const clip = { smf: null as Uint8Array | null, writeError: null as string | null };
    const session = new Session({
        fs,
        clipboard: withClipboard
            ? {
                  readReaperMedia: async () => ({ ok: false, error: "none" }),
                  hasReaperMedia: async () => false,
                  readStandardMidiFile: async () =>
                      clip.smf === null
                          ? { ok: false, error: "midi_clipboard_empty" }
                          : { ok: true, value: clip.smf },
                  writeStandardMidiFile: async (bytes) => {
                      if (clip.writeError !== null) return { ok: false, error: clip.writeError };
                      clip.smf = bytes;
                      return { ok: true };
                  },
              }
            : undefined,
    });
    session.timeline = await seed();
    // Async, so a handler's "invalid args" throw becomes a rejection, as Tauri's.
    const call = async (name: string, args: Record<string, unknown>) =>
        (await COMMAND_HANDLERS[name](session, args)) as Record<string, unknown>;
    return { session, fs, clip, call };
}

const bendTake = (session: Session) =>
    session.timeline.clips.find((c) => c.id === "clip_bend")!.midi_take!;

describe("MIDI file commands", () => {
    it("reads a MIDI file as pasteable notes", async () => {
        const { session, call } = await setup();
        const out = await call("read_midi_file_notes", { path: "/m/rich.mid" });
        const take = parseSmfToTake(RICH, session.timeline.bpm);
        expect(take.ok).toBe(true);
        expect(out).toEqual({
            ok: true,
            data: toIpcValue("MidiTakeData", (take as { value: MidiTakeData }).value),
        });
        expect(await call("read_midi_file_notes", { path: "/m/none.mid" })).toMatchObject({
            ok: false,
        });
        expect(await call("read_midi_file_notes", { path: "/m/bad.mid", fallbackBpm: 90 })).toEqual(
            { ok: false, error: "midi_parse_error: invalid midi: not a midi file" },
        );
    });

    it("summarizes a MIDI file and caches the summary by path, time and size", async () => {
        const { fs, call } = await setup();
        const first = await call("read_midi_file_summary", { path: "/m/rich.mid" });
        expect(first).toMatchObject({ ok: true, trackCount: 2 });
        expect(first.durationSec).toBeCloseTo(
            (first.contentEndSec as number) - (first.contentStartSec as number),
        );
        // Same path, time and size: the cached summary, even though the bytes changed.
        const other = unhex(inputs.no_tempo);
        fs.writeFile(
            "/m/rich.mid",
            RICH.map((b, i) => other[i] ?? b),
            0,
        );
        expect(await call("read_midi_file_summary", { path: "/m/rich.mid" })).toEqual(first);
        // A new modification time reads the file again.
        fs.writeFile("/m/rich.mid", unhex(inputs.no_tempo), 5);
        expect(await call("read_midi_file_summary", { path: "/m/rich.mid" })).not.toEqual(first);
        expect(await call("read_midi_file_summary", { path: "/m/none.mid" })).toMatchObject({
            ok: false,
        });
    });

    it("summarizes a file without notes as an empty span", async () => {
        const { fs, call } = await setup();
        fs.writeFile("/m/empty.mid", unhex(inputs.empty_tracks));
        expect(await call("read_midi_file_summary", { path: "/m/empty.mid" })).toEqual({
            ok: true,
            contentStartSec: 0,
            contentEndSec: 0,
            durationSec: 0,
            trackCount: 0,
            noteCount: 0,
            initialBpm: 128,
        });
    });

    it("gives notes without length the minimum span", async () => {
        const { fs, call } = await setup();
        fs.writeFile("/m/flat.mid", unhex(inputs.truncated));
        expect(await call("read_midi_file_summary", { path: "/m/flat.mid" })).toMatchObject({
            ok: true,
            durationSec: 0.1,
            noteCount: 3,
        });
    });

    it("keeps 8 summaries, least recently used evicted", async () => {
        const { fs, call } = await setup();
        const summary = (path: string) => call("read_midi_file_summary", { path });
        for (let i = 0; i < 9; i++) fs.writeFile(`/m/f${i}.mid`, RICH);
        for (let i = 0; i < 9; i++) await summary(`/m/f${i}.mid`);
        // Same size and time, other notes: only a file that dropped out is read again.
        const other = unhex(inputs.no_tempo);
        const swapped = RICH.map((b, i) => (i < 14 ? b : (other[i] ?? b)));
        const before = await summary("/m/f8.mid");
        fs.writeFile("/m/f0.mid", swapped, 0);
        fs.writeFile("/m/f8.mid", swapped, 0);
        expect(await summary("/m/f8.mid")).toEqual(before);
        expect(await summary("/m/f0.mid")).not.toEqual(before);
    });

    it("exports a MIDI take, or the chosen notes of it", async () => {
        const { session, fs, call } = await setup();
        const take = bendTake(session);
        expect(
            await call("export_midi_take", { clipId: "clip_bend", outputPath: "/out/a.mid" }),
        ).toEqual({ ok: true, path: "/out/a.mid" });
        const whole = await fs.stat("/out/a.mid");
        expect(whole?.size).toBe(buildMidiTakeBytes(take, session.timeline.bpm).length);

        expect(
            await call("export_midi_take", {
                clipId: "clip_bend",
                outputPath: "/out/b.mid",
                noteIndices: [0, 0, 99],
            }),
        ).toEqual({ ok: true, path: "/out/b.mid" });
        const single = structuredClone(take);
        single.notes = [take.notes[0]];
        expect((await fs.stat("/out/b.mid"))?.size).toBe(
            buildMidiTakeBytes(single, session.timeline.bpm).length,
        );

        const args = { clipId: "clip_bend", outputPath: "/out/c.mid" };
        expect(await call("export_midi_take", { ...args, noteIndices: [99] })).toEqual({
            ok: false,
            error: "midi_export_empty",
        });
        expect(await call("export_midi_take", { ...args, outputPath: "c.mid" })).toEqual({
            ok: false,
            error: "an absolute .mid output path is required",
        });
        expect(await call("export_midi_take", { ...args, clipId: "clip_audio" })).toEqual({
            ok: false,
            error: "not_a_midi_take",
        });
        expect(await call("export_midi_take", { ...args, clipId: "nope" })).toEqual({
            ok: false,
            error: "clip_not_found",
        });
    });

    it("copies a take or a note selection to the clipboard and pastes it back", async () => {
        const { session, clip, call } = await setup();
        const take = bendTake(session);
        const copied = await call("copy_midi_take", { clipId: "clip_bend", takeId: null });
        expect(copied).toEqual({
            ok: true,
            bytes: clip.smf!.length,
            notes: take.notes.length,
        });
        expect(clip.smf).toEqual(buildMidiTakeBytes(take, session.timeline.bpm));

        expect(
            await call("copy_midi_notes", { clipId: "clip_bend", takeId: null, indices: [0] }),
        ).toMatchObject({ ok: true, notes: 1 });
        const selection = selectionToSmf(take, [0], session.timeline.bpm);
        expect(clip.smf).toEqual((selection as { value: Uint8Array }).value);
        expect(
            await call("copy_midi_notes", { clipId: "clip_bend", takeId: null, indices: [] }),
        ).toEqual({ ok: false, error: "midi_selection_empty" });

        const pasted = await call("paste_midi_notes", { fallbackBpm: 100 });
        const expected = parseSmfToTake(clip.smf!, 100) as { value: MidiTakeData };
        expect(pasted).toEqual({ ok: true, data: toIpcValue("MidiTakeData", expected.value) });

        clip.writeError = "clipboard_busy";
        expect(await call("copy_midi_take", { clipId: "clip_bend", takeId: null })).toEqual({
            ok: false,
            error: "clipboard_busy",
        });
        expect(await call("copy_midi_take", { clipId: "clip_audio", takeId: null })).toEqual({
            ok: false,
            error: "not_a_midi_take",
        });
        // A file without tempo reads at the fallback, else at the project tempo.
        clip.smf = unhex(inputs.no_tempo);
        const at90 = parseSmfToTake(clip.smf, 90) as { value: MidiTakeData };
        expect(await call("paste_midi_notes", { fallbackBpm: 90 })).toEqual({
            ok: true,
            data: toIpcValue("MidiTakeData", at90.value),
        });
        const atProject = parseSmfToTake(clip.smf, session.timeline.bpm) as { value: MidiTakeData };
        expect(await call("paste_midi_notes", {})).toEqual({
            ok: true,
            data: toIpcValue("MidiTakeData", atProject.value),
        });
        clip.smf = null;
        expect(await call("paste_midi_notes", {})).toEqual({
            ok: false,
            error: "midi_clipboard_empty",
        });
    });

    it("caches the clipboard's MIDI under its hash and lists its tracks", async () => {
        const { session, clip, call } = await setup();
        clip.smf = RICH;
        const read = await call("read_midi_clipboard_to_memory", {});
        expect(read).toMatchObject({ ok: true, guid: expect.stringMatching(/^[0-9a-f]{16}$/) });
        expect(session.clipboardMidi.map(([g]) => g)).toEqual([read.guid]);
        const listed = await call("get_midi_tracks", { midiPath: "", clipboardGuid: read.guid });
        const { guid, ...rest } = read;
        expect(guid).toBeDefined();
        expect(listed).toEqual(rest);
        expect(await call("get_midi_tracks", { midiPath: "/m/rich.mid" })).toEqual(rest);
        expect(CLIPBOARD_MIDI_CACHE_MAX).toBe(16);
    });

    it("works without a platform clipboard", async () => {
        const { call } = await setup(false);
        expect(await call("read_midi_clipboard_to_memory", {})).toEqual({
            ok: false,
            error: "midi_clipboard_empty",
        });
        expect(await call("paste_midi_notes", {})).toEqual({
            ok: false,
            error: "clipboard_unavailable",
        });
        expect(await call("copy_midi_take", { clipId: "clip_bend", takeId: null })).toEqual({
            ok: false,
            error: "clipboard_unavailable",
        });
    });

    it("rejects missing required arguments as Tauri does", async () => {
        const { call } = await setup();
        await expect(call("import_midi_to_pitch", { midiPath: "" })).rejects.toThrow(
            "invalid args",
        );
        await expect(
            call("copy_midi_notes", { clipId: "clip_bend", indices: [-1] }),
        ).rejects.toThrow("invalid args");
    });
});
