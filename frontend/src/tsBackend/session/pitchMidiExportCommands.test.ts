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
        });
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
