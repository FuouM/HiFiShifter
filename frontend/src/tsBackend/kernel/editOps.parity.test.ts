/**
 * Edit-op parity with the kernel (stage D): `tests/fixtures/ts-port/edit-ops-trace.json`
 * holds a script of track, take and MIDI-take edits run on the `v4-midi-legacy` project and,
 * after every step, what the op returned, a summary and the blake3 hash of the whole state
 * (pinned by `tests/ts_port_edit_ops.rs`). The TS port replays the script on the same project
 * and must give the same results and the same hashes.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/edit-ops-trace.json?raw";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { toJsonText } from "../serde/ser.ts";
import { blake3Hex } from "./blake3.ts";
import {
    pitchAnalysisAlgoFromId,
    previewPatchFromWire,
    type PitchSourceUpdate,
} from "./editOps.ts";
import {
    cycleActiveTake,
    duplicateTake,
    explodeClipTakes,
    packClipsIntoTakes,
    removeClips,
    removeTake,
    renameTake,
    selectClip,
    setClipTakeChannelMode,
    setClipTakeReversed,
    setMidiPitchSource,
    setMidiPreviewPatch,
    setProjectLength,
    switchActiveTake,
    type Result,
} from "./takes.ts";
import { Names, seed, stateValue } from "./testing/parityTrace.ts";
import { syncClipTakesFromFlat } from "./timeline.ts";
import {
    addTrack,
    addTrackTree,
    duplicateTrack,
    duplicateTrackTo,
    moveTrack,
    removeTrack,
    selectTrack,
    setTrackState,
    type TrackTreeNode,
} from "./tracks.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

const str = (v: unknown): string | null => (typeof v === "string" ? v : null);
const num = (v: unknown): number | null => (typeof v === "number" ? v : null);
const bool = (v: unknown): boolean | null => (typeof v === "boolean" ? v : null);

function unitOrError(r: Result<void> | string | null): unknown {
    if (r === null) return null;
    if (typeof r === "string") return { error: r };
    return r.ok ? null : { error: r.error };
}

function valueOrError<T>(r: Result<T>): unknown {
    return r.ok ? r.value : { error: r.error };
}

function run(tl: TimelineState, names: Names, op: Op): unknown {
    const id = (key: string) => names.id(op[key] as string);
    const optId = (key: string) => (typeof op[key] === "string" ? names.id(op[key]) : null);
    const clip = (key = "clip") => tl.clips.find((c) => c.id === id(key));
    switch (op.op) {
        case "add_track":
            return addTrack(tl, str(op.name), optId("parent"), num(op.index));
        case "add_track_tree":
            return addTrackTree(tl, op.nodes as TrackTreeNode[], num(op.insert_index));
        case "duplicate_track":
            return duplicateTrack(tl, id("track"));
        case "duplicate_track_to":
            return duplicateTrackTo(tl, id("track"), optId("parent"), op.index as number);
        case "move_track":
            moveTrack(tl, id("track"), op.index as number, optId("parent"));
            return null;
        case "set_track_state":
            setTrackState(tl, id("track"), {
                muted: bool(op.muted),
                solo: bool(op.solo),
                volume: num(op.volume),
                composeEnabled: bool(op.compose_enabled),
                pitchAnalysisAlgo:
                    str(op.algo) === null ? null : pitchAnalysisAlgoFromId(str(op.algo)!),
                color: str(op.color),
                name: str(op.name),
            });
            return null;
        case "select_track":
            selectTrack(tl, id("track"));
            return null;
        case "set_project_length":
            setProjectLength(tl, op.sec as number);
            return null;
        case "select_clip":
            selectClip(tl, optId("clip"));
            return null;
        case "switch_take": {
            const c = clip();
            return c ? unitOrError(switchActiveTake(c, id("take"))) : { error: "clip not found" };
        }
        case "cycle_takes": {
            const c = clip();
            return c ? cycleActiveTake(c, op.direction as number) : false;
        }
        case "duplicate_take":
            return valueOrError(duplicateTake(clip()!, id("take")));
        case "rename_take":
            return unitOrError(renameTake(clip()!, id("take"), op.name as string));
        case "remove_take":
            return unitOrError(removeTake(clip()!, id("take")));
        case "set_take_reversed":
            return valueOrError(
                setClipTakeReversed(tl, id("clip"), id("take"), op.reversed as boolean),
            );
        case "set_take_channel_mode":
            return valueOrError(
                setClipTakeChannelMode(tl, id("clip"), id("take"), op.mode as number),
            );
        case "set_midi_pitch_source": {
            const result = setMidiPitchSource(
                tl,
                id("clip"),
                optId("take"),
                op.update as PitchSourceUpdate,
            );
            syncClipTakesFromFlat(tl);
            return unitOrError(result);
        }
        case "set_midi_preview": {
            const patch = previewPatchFromWire(
                op.enabled as boolean,
                num(op.gain_db),
                str(op.timbre),
                num(op.polyphony),
                num(op.channels),
            );
            const result = setMidiPreviewPatch(tl, id("clip"), optId("take"), patch);
            syncClipTakesFromFlat(tl);
            return unitOrError(result);
        }
        case "pack":
            return packClipsIntoTakes(tl, (op.clips as string[]).map(names.id));
        case "explode":
            return explodeClipTakes(tl, id("clip"));
        case "remove_clips":
            removeClips(tl, (op.clips as string[]).map(names.id));
            return null;
        case "remove_track":
            removeTrack(tl, id("track"));
            return null;
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("edit ops", () => {
    it("replay the kernel's script with the same results and states", async () => {
        const tl = await seed();
        const names = new Names();
        names.noteTimeline(tl);
        expect(fixture.trace).toHaveLength(fixture.script.length);
        fixture.script.forEach((op, step) => {
            const result = run(tl, names, op);
            names.noteTimeline(tl);
            const expected = fixture.trace[step];
            const label = `step ${step} (${op.op})`;
            expect(names.renameJson(result) ?? null, label).toEqual(expected.result);
            const text = toJsonText(names.rename(stateValue(tl)), { asValue: true });
            const hash = blake3Hex(new TextEncoder().encode(text));
            expect(hash, label).toBe(expected.state_blake3);
        });
    });
});
