/**
 * MIDI import parity with the app crate (stages E7c and E7d). The second fixture,
 * `midi-clip-import-trace.json`, holds `import_midi_as_clip` (with the tempo map import) and
 * `replace_midi_clip_data` calls on the same files and ops.
 *
 * Stage E7c:
 * `tests/fixtures/ts-port/midi-take-import-trace.json` holds `import_midi_as_take`,
 * `replace_midi_take` and `split_midi_clip_tracks` calls (sources, BPM modes, merged and
 * per-track content, clipboard payloads, the errors) on the `v4-midi-legacy` seed (pinned by
 * `backend/src-tauri/src/commands/midi/ts_port.rs`). The TS session replays them on the same
 * MIDI files and must give the same results, history depth and label, cached GUIDs, summary
 * and state hash.
 */
import { describe, expect, it } from "vitest";

import inputsText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi/inputs.json?raw";
import clipFixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi-clip-import-trace.json?raw";
import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi-take-import-trace.json?raw";
import { blake3Hex } from "../kernel/blake3.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { setClipMidiTake } from "../kernel/midiEdit.ts";
import { syncClipTakesFromFlat } from "../kernel/timeline.ts";
import { FIXTURES, Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import type { TimelineState, TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import { importMidiAsClip, replaceMidiClipData } from "./midiClipImportCommands.ts";
import { putClipboardMidi } from "./midiFileCommands.ts";
import {
    importMidiAsTake,
    replaceMidiTake,
    splitMidiClipTracks,
} from "./midiTakeImportCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
type Req = Record<string, unknown>;
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
type Fixture = { script: Op[]; trace: Step[] };
const fixture = JSON.parse(fixtureText) as Fixture;
const clipFixture = JSON.parse(clipFixtureText) as Fixture;
const inputs = JSON.parse(inputsText) as Record<string, string>;
const DIR = `${FIXTURES}/ts-port/midi/files`;
const unhex = (s: string) => Uint8Array.from(s.match(/../g) ?? [], (b) => parseInt(b, 16));
const bytesOf = (v: Req) =>
    unhex(typeof v.input === "string" ? inputs[v.input] : (v.hex as string));

/** `<midi>/name` in the script is a file of the files folder. */
const path = (v: unknown) => {
    const s = typeof v === "string" ? v : "";
    return s.startsWith("<midi>/") ? `${DIR}/${s.slice("<midi>/".length)}` : s;
};
const str = (v: unknown) => (typeof v === "string" ? v : null);
const num = (v: unknown) => (typeof v === "number" ? v : null);
const bool = (v: unknown) => (typeof v === "boolean" ? v : null);
const indices = (v: unknown) => (Array.isArray(v) ? (v as number[]) : []);

const outcome = (p: TimelineStatePayload) => ({
    ok: p.ok,
    missing_files: p.missing_files,
    created_clip_ids: p.created_clip_ids,
    created_track_ids: p.created_track_ids,
    selected_clip_id: p.selected_clip_id,
    bpm: p.bpm,
});

const fs = memoryFs({ flavor: "posix", cwd: "/" });

async function run(session: Session, names: Names, op: Op): Promise<unknown> {
    const id = (v: unknown) => names.id(v as string);
    const req = (op.req ?? {}) as Req;
    let result: unknown = null;
    switch (op.op) {
        case "files":
            for (const [name, file] of Object.entries(op.files as Record<string, Req>))
                fs.writeFile(`${DIR}/${name}`, bytesOf(file));
            break;
        case "put":
            putClipboardMidi(session, op.guid as string, bytesOf(op));
            break;
        case "select_clip":
            session.timeline.selected_clip_id = id(op.clip);
            break;
        case "clip_fields": {
            const clip = session.timeline.clips.find((c) => c.id === id(op.clip))!;
            clip.source_start_sec = op.source_start_sec as number;
            clip.playback_rate = Math.fround(op.playback_rate as number);
            clip.clip_playback_rate = Math.fround(op.clip_playback_rate as number);
            clip.reversed = op.reversed as boolean;
            syncClipTakesFromFlat(session.timeline);
            break;
        }
        case "clean":
            session.project.dirty = false;
            break;
        case "set_source": {
            const clip = session.timeline.clips.find((c) => c.id === id(op.clip))!;
            const data = structuredClone(clip.midi_take!);
            data.source_path = path(op.path);
            setClipMidiTake(clip, data);
            break;
        }
        case "take":
            result = outcome(
                await importMidiAsTake(session, {
                    midiPath: path(req.midiPath),
                    trackIndices: indices(req.trackIndices),
                    trackId: req.trackId === undefined ? null : id(req.trackId),
                    startSec: num(req.startSec) ?? 0,
                    multiTrackMerge: bool(req.multiTrackMerge),
                    noteBpmMode: str(req.noteBpmMode),
                    specifiedBpm: num(req.specifiedBpm),
                    importMidiBpmAsProject: bool(req.importMidiBpmAsProject),
                    clipboardGuid: str(req.clipboardGuid),
                    closeLeadingGap: bool(req.closeLeadingGap),
                    midiPitchSource: bool(req.midiPitchSource),
                }),
            );
            break;
        case "replace":
            result = outcome(
                await replaceMidiTake(session, {
                    clipId: id(req.clipId),
                    midiPath: path(req.midiPath),
                    trackIndices: indices(req.trackIndices),
                    noteBpmMode: str(req.noteBpmMode),
                    specifiedBpm: num(req.specifiedBpm),
                    importMidiBpmAsProject: bool(req.importMidiBpmAsProject),
                    clipboardGuid: str(req.clipboardGuid),
                    closeLeadingGap: bool(req.closeLeadingGap),
                    multiTrackMerge: bool(req.multiTrackMerge),
                }),
            );
            break;
        case "split":
            result = outcome(await splitMidiClipTracks(session, id(op.clip), indices(op.indices)));
            break;
        case "clip":
            result = outcome(
                await importMidiAsClip(session, {
                    midiPath: path(req.midiPath),
                    trackIndices: indices(req.trackIndices),
                    trackId: req.trackId === undefined ? null : id(req.trackId),
                    startSec: num(req.startSec) ?? 0,
                    fillGaps: bool(req.fillGaps),
                    multiTrackMerge: bool(req.multiTrackMerge),
                    noteBpmMode: str(req.noteBpmMode),
                    specifiedBpm: num(req.specifiedBpm),
                    importMidiBpmAsProject: bool(req.importMidiBpmAsProject),
                    clipboardGuid: str(req.clipboardGuid),
                    closeLeadingGap: bool(req.closeLeadingGap),
                    importMidiAsTempoMap: bool(req.importMidiAsTempoMap),
                    importMidiTempo: bool(req.importMidiTempo),
                    importMidiTimeSignature: bool(req.importMidiTimeSignature),
                    importMidiKeySignature: bool(req.importMidiKeySignature),
                }),
            );
            break;
        case "replace_data":
            result = outcome(
                await replaceMidiClipData(session, {
                    clipId: id(req.clipId),
                    midiPath: path(req.midiPath),
                    trackIndices: indices(req.trackIndices),
                    fillGaps: bool(req.fillGaps),
                    noteBpmMode: str(req.noteBpmMode),
                    specifiedBpm: num(req.specifiedBpm),
                    importMidiBpmAsProject: bool(req.importMidiBpmAsProject),
                    clipboardGuid: str(req.clipboardGuid),
                    closeLeadingGap: bool(req.closeLeadingGap),
                }),
            );
            break;
        default:
            throw new Error(`unknown op ${op.op}`);
    }
    const records = session.history.records;
    const p = session.project;
    return {
        result,
        project:
            `${p.beatsPerBar}/${p.timeSignatureDenominator} scale=${p.baseScale} ` +
            `custom=${p.useCustomScale} dirty=${p.dirty}`,
        history: records.length,
        label: records.at(-1)?.label ?? null,
        cache: session.clipboardMidi.map(([guid]) => guid),
    };
}

function summary(tl: TimelineState, names: Names): unknown {
    const n = names.name;
    return {
        tracks: tl.tracks.map(
            (t) =>
                `${n(t.id)} '${t.name}' parent=${t.parent_id === null ? "" : n(t.parent_id)} ` +
                `order=${t.order}`,
        ),
        clips: tl.clips.map(
            (c) =>
                `${n(c.id)} on ${n(c.track_id)} '${c.name}' at ${c.start_sec} len ${c.length_sec} ` +
                `${c.color} notes=${c.midi_take?.notes.length ?? 0}`,
        ),
        bpm: tl.bpm,
        selected_clip: tl.selected_clip_id === null ? null : n(tl.selected_clip_id),
    };
}

async function replay(trace: Fixture): Promise<void> {
    let clock = 0;
    const session = new Session({ fs, nowMs: () => (clock += 10) });
    session.timeline = await seed();
    const names = new Names();
    names.noteTimeline(session.timeline);
    expect(trace.trace).toHaveLength(trace.script.length);
    let last: unknown = null;
    for (const [step, op] of trace.script.entries()) {
        const result = await run(session, names, op);
        names.noteTimeline(session.timeline);
        const expected = trace.trace[step];
        const label = `step ${step} (${op.op} ${JSON.stringify(op.req ?? op.clip ?? "")})`;
        expect(names.renameJson(result), label).toEqual(expected.result);
        const now = summary(session.timeline, names);
        const shown = JSON.stringify(now) === JSON.stringify(last) ? null : now;
        last = now;
        expect(shown, label).toEqual(expected.summary);
        const text = stateText(names, session.timeline);
        expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(expected.state_blake3);
    }
}

describe("MIDI import commands", () => {
    it("replays the app's take imports, replaces and splits", () => replay(fixture));
    it("replays the app's pitch-reference clip imports and replaces", () => replay(clipFixture));
});
