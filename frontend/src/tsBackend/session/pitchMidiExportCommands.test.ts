/**
 * Stage-G6b command edges the parity trace does not reach: the request as serde reads it
 * (camelCase aliases, the rejected shapes), a write failure as `io_error`, the snapshot the
 * export reads, and `emit_ui_event`.
 */
import { describe, expect, it } from "vitest";

import { ensureParamsForRoot } from "../kernel/linkedParams.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { seed } from "../kernel/testing/parityTrace.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import { parseMidiExportRequest } from "./pitchMidiExportCommands.ts";
import { Session } from "./session.ts";

const REQUEST = {
    output_path: "/out/pitch.mid",
    tracks: [],
    bpm: 120,
    beats_per_bar: 4,
    project_scale_notes: [0, 2, 4, 5, 7, 9, 11],
    base_scale: "C",
};

async function makeSession() {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const session = new Session({ fs });
    session.timeline = await seed();
    return { fs, session };
}

describe("parseMidiExportRequest", () => {
    it("reads snake_case and camelCase names", () => {
        const camel = parseMidiExportRequest({
            outputPath: "/a.mid",
            tracks: [
                {
                    trackId: "t",
                    rootTrackId: "r",
                    name: "N",
                    startSec: 0,
                    endSec: 1,
                    clipId: "c",
                },
                { track_id: "t", root_track_id: "r", name: "M", start_sec: 1, end_sec: 2 },
            ],
            bpm: 90.5,
            beatsPerBar: 3,
            projectScaleNotes: [0],
            baseScale: "Am",
        });
        expect(camel).toEqual({
            outputPath: "/a.mid",
            tracks: [
                { trackId: "t", rootTrackId: "r", name: "N", startSec: 0, endSec: 1, clipId: "c" },
                { trackId: "t", rootTrackId: "r", name: "M", startSec: 1, endSec: 2, clipId: null },
            ],
            bpm: 90.5,
            beatsPerBar: 3,
            baseScale: "Am",
            segmentationMode: "auto",
            exportSlidesAsPitchBend: false,
            moveExportRegionToStart: false,
        });
        const options = parseMidiExportRequest({
            ...REQUEST,
            segmentation_mode: "legacy",
            exportSlidesAsPitchBend: true,
            move_export_region_to_start: true,
        });
        expect(options.segmentationMode).toBe("legacy");
        expect(options.exportSlidesAsPitchBend).toBe(true);
        expect(options.moveExportRegionToStart).toBe(true);
    });

    it("rejects what serde rejects", () => {
        const bad = (patch: Record<string, unknown>) => () =>
            parseMidiExportRequest({ ...REQUEST, ...patch });
        const prefix = "invalid args `request` for command `export_pitch_to_midi`: ";
        expect(() => parseMidiExportRequest(null)).toThrow(prefix);
        expect(() => parseMidiExportRequest([])).toThrow(prefix);
        expect(bad({ tracks: null })).toThrow("`tracks`");
        expect(bad({ project_scale_notes: [256] })).toThrow("`project_scale_notes`");
        expect(bad({ project_scale_notes: [1.5] })).toThrow("`project_scale_notes`");
        expect(bad({ beats_per_bar: -1 })).toThrow("expected u32");
        expect(bad({ beats_per_bar: 2 ** 32 })).toThrow("expected u32");
        expect(bad({ segmentation_mode: "game" })).toThrow("`segmentation_mode`");
        expect(bad({ segmentationMode: null })).toThrow("`segmentation_mode`");
        expect(bad({ exportSlidesAsPitchBend: null })).toThrow("`export_slides_as_pitch_bend`");
        expect(bad({ moveExportRegionToStart: 1 })).toThrow("`move_export_region_to_start`");
        expect(bad({ bpm: "120" })).toThrow("`bpm`");
        expect(bad({ output_path: undefined })).toThrow("`output_path`");
        expect(bad({ tracks: [{ track_id: "t" }] })).toThrow("`root_track_id`");
        expect(bad({ tracks: [7] })).toThrow("a track entry");
        expect(
            bad({
                tracks: [
                    {
                        track_id: "t",
                        root_track_id: "r",
                        name: "n",
                        start_sec: 0,
                        end_sec: 1,
                        clip_id: 3,
                    },
                ],
            }),
        ).toThrow("`clip_id`");
    });
});

describe("export_pitch_to_midi", () => {
    it("answers no_pitch_data without writing", async () => {
        const { fs, session } = await makeSession();
        const reply = await COMMAND_HANDLERS.export_pitch_to_midi(session, { request: REQUEST });
        expect(reply).toEqual({ ok: false, error: "no_pitch_data" });
        expect(await fs.exists("/out/pitch.mid")).toBe(false);
    });

    it("reports a failed write as io_error", async () => {
        const { fs, session } = await makeSession();
        const bus = session.timeline.tracks.find((t) => t.name !== "" && t.parent_id === null)!;
        ensureParamsForRoot(session.timeline, bus.id).pitch_edit = new Array<number>(400).fill(60);
        fs.writeFileAtomic = () => Promise.reject(new Error("disk full"));
        const request = {
            ...REQUEST,
            tracks: [
                { track_id: bus.id, root_track_id: bus.id, name: "x", start_sec: 0, end_sec: 1 },
            ],
        };
        const reply = await COMMAND_HANDLERS.export_pitch_to_midi(session, { request });
        expect(reply).toEqual({ ok: false, error: "io_error: disk full" });
    });

    it("turns an analysis failure into a join error", async () => {
        const { session } = await makeSession();
        session.host.clipExportPitch = () => Promise.reject(new Error("boom"));
        const audio = session.timeline.clips.find((c) => c.source_path !== null)!;
        const reply = await COMMAND_HANDLERS.export_pitch_to_midi(session, {
            request: {
                ...REQUEST,
                tracks: [
                    {
                        track_id: audio.track_id,
                        root_track_id: audio.track_id,
                        name: "a",
                        start_sec: audio.start_sec,
                        end_sec: audio.start_sec + audio.length_sec,
                        clip_id: audio.id,
                    },
                ],
            },
        });
        expect(reply).toEqual({ ok: false, error: "export_pitch_to_midi join failed: boom" });
    });
});

describe("a running pitch MIDI export", () => {
    /** An export stopped inside the analysis of its first entry until `release` is called. */
    async function started() {
        const { fs, session } = await makeSession();
        let release!: (curve: number[] | null) => void;
        const reading = new Promise<void>((reached) => {
            let calls = 0;
            session.host.clipExportPitch = () => {
                if (++calls > 1) return Promise.resolve(new Array<number>(200).fill(60));
                reached();
                return new Promise((resolve) => (release = resolve));
            };
        });
        const audio = session.timeline.clips.find((c) => c.source_path !== null)!;
        const track = {
            track_id: audio.track_id,
            root_track_id: audio.track_id,
            name: "a",
            start_sec: 0,
            end_sec: 1,
            clip_id: audio.id,
        };
        const request = { ...REQUEST, tracks: [track, track] };
        const reply = COMMAND_HANDLERS.export_pitch_to_midi(session, { request });
        await reading;
        return { fs, session, reply, release: (curve: number[] | null) => release(curve) };
    }
    const idle = {
        active: false,
        stage: "",
        completedWindows: 0,
        totalWindows: 0,
        message: null,
    };

    it("tells its progress and refuses a second one", async () => {
        const { session, reply, release } = await started();
        expect(COMMAND_HANDLERS.get_pitch_midi_export_progress(session, {})).toEqual({
            ...idle,
            active: true,
            stage: "reading",
            totalWindows: 2,
        });
        expect(await COMMAND_HANDLERS.export_pitch_to_midi(session, { request: REQUEST })).toEqual({
            ok: false,
            error: "pitch_midi_export_busy",
        });
        release(new Array<number>(200).fill(60));
        expect(await reply).toMatchObject({ ok: true, outputPath: "/out/pitch.mid", noteCount: 2 });
        expect(COMMAND_HANDLERS.get_pitch_midi_export_progress(session, {})).toEqual(idle);
    });

    it("stops when cancelled, and writes nothing", async () => {
        const { fs, session, reply, release } = await started();
        expect(COMMAND_HANDLERS.cancel_pitch_midi_export(session, {})).toEqual({ ok: true });
        release(new Array<number>(200).fill(60));
        expect(await reply).toEqual({ ok: false, error: "cancelled" });
        expect(await fs.exists("/out/pitch.mid")).toBe(false);
        // A cancel with nothing running does not stop the next export.
        COMMAND_HANDLERS.cancel_pitch_midi_export(session, {});
        expect(await COMMAND_HANDLERS.export_pitch_to_midi(session, { request: REQUEST })).toEqual({
            ok: false,
            error: "no_pitch_data",
        });
    });
});

describe("emit_ui_event", () => {
    it("emits the payload to listeners", async () => {
        const { session } = await makeSession();
        const seen: unknown[] = [];
        session.listen("ui_ping", (p) => seen.push(p));
        expect(
            await COMMAND_HANDLERS.emit_ui_event(session, { event: "ui_ping", payload: { a: 1 } }),
        ).toBeNull();
        expect(await COMMAND_HANDLERS.emit_ui_event(session, { event: "ui_ping" })).toBeNull();
        expect(seen).toEqual([{ a: 1 }, null]);
        expect(() => COMMAND_HANDLERS.emit_ui_event(session, {})).toThrow("event missing");
    });
});
