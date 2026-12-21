/**
 * MIDI import commands against the kernel (stage E7b): `tests/fixtures/ts-port/
 * midi-commands-trace.json` holds a script of clipboard-cache, `get_midi_tracks`,
 * `read_midi_clipboard_to_memory` and `import_midi_to_pitch` calls on the `v4-midi-legacy`
 * project (pinned by `tests/ts_port_midi_commands.rs`). The TS commands replay it and must
 * give the same results, history operations, cached GUIDs and state hashes.
 */
import { describe, expect, it } from "vitest";

import inputsText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi/inputs.json?raw";
import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi-commands-trace.json?raw";
import { blake3Hex } from "../kernel/blake3.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { draw, Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import {
    getMidiTracks,
    importMidiToPitch,
    putClipboardMidi,
    readMidiClipboardBytes,
} from "./midiFileCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: { result: unknown };
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const inputs = JSON.parse(inputsText) as Record<string, string>;
const unhex = (s: string) => Uint8Array.from(s.match(/../g) ?? [], (b) => parseInt(b, 16));

async function call(session: Session, names: Names, op: Op): Promise<unknown> {
    const id = (k: string) => names.id(op[k] as string);
    const tl = session.timeline;
    switch (op.op) {
        case "draw":
            draw(
                tl,
                id("root"),
                op.key as string,
                op.first as number,
                (op.values as number[]).map(Math.fround),
            );
            return null;
        case "select":
            tl.selected_track_id = op.track === null ? null : id("track");
            return null;
        case "track": {
            const track = tl.tracks.find((t) => t.id === id("track"))!;
            track.compose_enabled = op.compose as boolean;
            track.pitch_analysis_algo = op.algo === "none" ? "None" : "WorldDll";
            return null;
        }
        case "playhead":
            tl.playhead_sec = op.sec as number;
            return null;
        case "put": {
            const hex = typeof op.hex === "string" ? op.hex : inputs[op.input as string];
            putClipboardMidi(session, op.guid as string, unhex(hex));
            return null;
        }
        case "project_frames":
            return tl.params_by_root_track[names.id("track_bus")].pitch_edit.length;
        case "playhead_frames_before_end": {
            const len = tl.params_by_root_track[names.id("track_bus")].pitch_edit.length;
            tl.playhead_sec = ((len - (op.frames as number)) * 5.0) / 1000.0;
            return null;
        }
        case "read_clipboard":
            return readMidiClipboardBytes(
                session,
                typeof op.error === "string"
                    ? { ok: false, error: op.error }
                    : {
                          ok: true,
                          value:
                              op.input === "empty"
                                  ? new Uint8Array()
                                  : unhex(inputs[op.input as string]),
                      },
            );
        case "tracks":
            return getMidiTracks(session, op.path as string, (op.guid as string | null) ?? null);
        case "import": {
            const r = op.request as Record<string, unknown>;
            return importMidiToPitch(session, {
                midiPath: (r.midiPath as string | undefined) ?? "",
                trackIndices: (r.trackIndices as number[] | undefined) ?? [],
                selectionRanges:
                    (r.selectionRanges as Array<{ startFrame: number; frameCount: number }>) ??
                    null,
                fillGaps: (r.fillGaps as boolean | undefined) ?? null,
                noteBpmMode: (r.noteBpmMode as string | undefined) ?? null,
                specifiedBpm: (r.specifiedBpm as number | undefined) ?? null,
                importMidiBpmAsProject: (r.importMidiBpmAsProject as boolean | undefined) ?? null,
                clipboardGuid: (r.clipboardGuid as string | undefined) ?? null,
                closeLeadingGap: (r.closeLeadingGap as boolean | undefined) ?? null,
            });
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("MIDI import commands", () => {
    it(
        "replays the kernel's clipboard cache, track listing and pitch import",
        { timeout: 120_000 },
        async () => {
            const history: string[] = [];
            const session: Session = new Session({
                fs: memoryFs({ flavor: "posix", cwd: "/" }),
                onTimelinePublished: () => history.push("publish"),
            });
            session.timeline = await seed();
            const checkpoint = session.checkpointTimeline.bind(session);
            session.checkpointTimeline = (op: string) => {
                history.push(op);
                checkpoint(op);
            };
            const markParamsDirty = session.markParamsDirty.bind(session);
            session.markParamsDirty = () => {
                history.push("dirty");
                markParamsDirty();
            };
            const names = new Names();
            names.noteTimeline(session.timeline);
            expect(fixture.trace).toHaveLength(fixture.script.length);
            for (const [step, op] of fixture.script.entries()) {
                history.length = 0;
                const expected = fixture.trace[step];
                const result = await call(session, names, op);
                names.noteTimeline(session.timeline);
                const cache = session.clipboardMidi.map(([guid]) => guid);
                const label = `step ${step} (${op.op} ${JSON.stringify(op.request ?? op.guid ?? "")})`;
                expect(names.renameJson({ result, history, cache }), label).toEqual(
                    expected.result,
                );
                const text = stateText(names, session.timeline);
                expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(
                    expected.state_blake3,
                );
            }
        },
    );
});
