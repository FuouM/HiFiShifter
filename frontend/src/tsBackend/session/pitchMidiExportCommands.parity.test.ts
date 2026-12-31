/**
 * Pitch MIDI export parity with the kernel (stage G6b): `tests/fixtures/ts-port/
 * pitch-midi-export.json` holds `export_pitch_to_midi` runs on the seed timeline after
 * scripted pitch, offset, tempo-map, Compose and stored-analysis edits, with the reply and the
 * written SMF, and `preview_pitch_midi_export` replies,
 * pinned by `backend/hifishifter-kernel/tests/ts_port_pitch_midi_export.rs`. The TS session
 * replays them through the command and must write the same bytes.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/pitch-midi-export.json?raw";
import { base64Encode } from "../kernel/base64.ts";
import { activeTake, syncTakeFromFlat } from "../kernel/clip.ts";
import { ensureParamsForRoot } from "../kernel/linkedParams.ts";
import { setClipPitchReferenceNotes } from "../kernel/midiClipImport.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { f32 } from "../kernel/numeric.ts";
import { sourceDigest } from "../kernel/paramBlocks.ts";
import { Names, seed } from "../kernel/testing/parityTrace.ts";
import { decode } from "../serde/codec.ts";
import type { TempoPointData } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire, type Wire } from "../serde/wire.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: unknown[] };

const runs = (v: unknown) =>
    (v as [number, number][]).flatMap(([count, value]) =>
        new Array<number>(count).fill(f32(value)),
    );

type Reply = Record<string, unknown>;

/** Track entries with the names of tracks and clips replaced by their ids. */
const resolvedTracks = (names: Names, tracks: unknown) =>
    (tracks as Record<string, unknown>[]).map((entry) => {
        const out = { ...entry };
        for (const key of ["trackId", "rootTrackId", "clipId"]) {
            if (typeof out[key] === "string") out[key] = names.id(out[key]);
        }
        return out;
    });

async function run(session: Session, names: Names, op: Op): Promise<unknown> {
    const tl = session.timeline;
    switch (op.op) {
        case "pitch": {
            const entry = ensureParamsForRoot(tl, names.id(op.root as string));
            const field = op.field as string;
            let target: number[];
            if (field === "pitch_edit" || field === "pitch_orig") target = entry[field];
            else {
                const key = field.replace("{vox}", names.id("track_vox"));
                target = entry.extra_curves[key] ??= [];
            }
            const values = runs(op.runs);
            const first = op.first as number;
            while (target.length < first + values.length) target.push(0);
            target.splice(first, values.length, ...values);
            return null;
        }
        case "geom": {
            const clip = tl.clips.find((c) => c.id === names.id(op.clip as string))!;
            for (const [key, v] of Object.entries(op.set as Record<string, unknown>)) {
                (clip as unknown as Record<string, unknown>)[key] =
                    key === "playback_rate" ? f32(v as number) : v;
            }
            syncTakeFromFlat(clip);
            return null;
        }
        case "ref_notes": {
            const clip = tl.clips.find((c) => c.id === names.id(op.clip as string))!;
            const notes = (op.notes as [number, number, number][]).map(([s, e, n]) => ({
                start_sec: s,
                end_sec: e,
                note: f32(n),
                velocity: 100,
                channel: 0,
                muted: false,
                release_velocity: 0,
            }));
            setClipPitchReferenceNotes(clip, notes, op.fill_gaps as boolean);
            return null;
        }
        case "clear": {
            const entry = ensureParamsForRoot(tl, names.id(op.root as string));
            entry.pitch_edit = [];
            entry.pitch_orig = [];
            return null;
        }
        case "frame_period":
            ensureParamsForRoot(tl, names.id(op.root as string)).frame_period_ms = op.ms as number;
            return null;
        case "compose":
            tl.tracks.find((t) => t.id === names.id(op.track as string))!.compose_enabled =
                op.enabled as boolean;
            return null;
        case "tempo":
            tl.tempo_map =
                op.map === null
                    ? null
                    : (op.map as unknown[]).map(
                          (p) =>
                              decode(
                                  "TempoPointData",
                                  parseJsonWire(JSON.stringify(p)) as Wire,
                              ) as TempoPointData,
                      );
            return null;
        case "analysis": {
            const clip = tl.clips.find((c) => c.id === names.id(op.clip as string))!;
            activeTake(clip).syllable_analysis = {
                algorithm: "game_d3pm_v1",
                algorithm_version: 1,
                source_digest: (op.digest as string | undefined) ?? sourceDigest(clip, 5),
                source_spans_sec: (op.spans as [number, number][]).map(([start, end]) => ({
                    start_sec: start,
                    end_sec: end,
                    midi_note: null,
                    event_id: null,
                })),
                analyzed_window_sec: op.window as [number, number],
            };
            return null;
        }
        case "preview": {
            const request = { tracks: resolvedTracks(names, op.tracks) };
            const {
                gameAvailable: _available,
                gameUnavailableReason: _reason,
                ...reply
            } = (await COMMAND_HANDLERS.preview_pitch_midi_export(session, { request })) as Reply;
            return reply;
        }
        case "export": {
            const request = structuredClone(op.request) as Record<string, unknown>;
            request.outputPath = "/out/out.mid";
            request.tracks = resolvedTracks(names, request.tracks);
            const fs = session.host.fs as ReturnType<typeof memoryFs>;
            fs.removeFile("/out/out.mid");
            const {
                elapsedMs: _elapsed,
                outputPath: _path,
                ...reply
            } = (await COMMAND_HANDLERS.export_pitch_to_midi(session, { request })) as Reply;
            const bytes = await fs.readRange("/out/out.mid", 0, 1 << 20);
            return { reply, smf: bytes === null ? null : base64Encode(bytes) };
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("export_pitch_to_midi", () => {
    it("writes the kernel's MIDI files", async () => {
        const session = new Session({ fs: memoryFs({ flavor: "posix", cwd: "/" }) });
        session.timeline = await seed();
        const names = new Names();
        names.noteTimeline(session.timeline);
        for (const [step, op] of fixture.script.entries()) {
            const result = await run(session, names, op);
            const label = `step ${step} (${JSON.stringify(op).slice(0, 100)})`;
            expect(result ?? null, label).toEqual(fixture.trace[step]);
        }
    });
});
