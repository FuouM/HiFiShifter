/**
 * MIDI-edit parity with the kernel (stage D3): `tests/fixtures/ts-port/midi-edit-trace.json`
 * holds a script of MIDI take snapshots, edit patches, flattens, MIDI clip creation, bakes
 * and attaches run on the `v4-midi-legacy` project (pinned by `tests/ts_port_midi_edit.rs`).
 * The TS port replays it and must give the same results and the same state hashes.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi-edit-trace.json?raw";
import { decode } from "../serde/codec.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type {
    AttachPitchSourceRequest,
    BakePitchSourceRequest,
    MidiEditPatch,
    MidiNoteEvent,
    MidiTakeInit,
    PitchSourceOptions,
    TimelineState,
} from "../serde/kernelSchema.gen.ts";
import { MANUAL_DEFAULTS } from "../serde/manualCodecs.ts";
import { toJsonText } from "../serde/ser.ts";
import type { Wire } from "../serde/wire.ts";
import { blake3Hex } from "./blake3.ts";
import type { ClipPolicy } from "./clipPatch.ts";
import {
    attachMidiPitchSource,
    bakeMidiPitchSource,
    createMidiClip,
    editMidiTake,
    flattenWith,
    midiTakeSnapshot,
    validateAttachMidiPitchSource,
    validateBakeMidiPitchSource,
} from "./midiEdit.ts";
import { Names, seed, stateValue } from "./testing/parityTrace.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const POLICY: ClipPolicy = { loopNewClips: true, syncEditsAcrossTakes: true };
const notesValue = (notes: MidiNoteEvent[]) =>
    notes.map((n) => toIpcValue("MidiNoteEvent", n, true));

function run(tl: TimelineState, names: Names, op: Op): unknown {
    const optId = (v: unknown) => (typeof v === "string" ? names.id(v) : null);
    const clip = () => names.id(op.clip as string);
    const take = () => optId(op.take);
    switch (op.op) {
        case "snapshot": {
            const s = midiTakeSnapshot(tl, clip(), take());
            if (!s.ok) return { error: s.error };
            return {
                take_id: s.value.take_id,
                content_hash: s.value.content_hash,
                pitch_source_notes: notesValue(s.value.pitch_source_notes),
                notes: s.value.data.notes.length,
            };
        }
        case "flatten": {
            const options = decode("PitchSourceOptions", op.options as Wire) as PitchSourceOptions;
            const s = midiTakeSnapshot(tl, clip(), take());
            if (!s.ok) throw new Error(s.error);
            return notesValue(flattenWith(s.value.data, options));
        }
        case "edit": {
            const raw = structuredClone(op.patch) as Record<string, unknown>;
            if (raw.expectedHash === "current") {
                const s = midiTakeSnapshot(tl, clip(), take());
                if (!s.ok) throw new Error(s.error);
                raw.expectedHash = s.value.content_hash;
            }
            const patch = decode("MidiEditPatch", raw as Wire) as MidiEditPatch;
            const out = editMidiTake(tl, clip(), take(), patch);
            return out.ok
                ? { hash: out.value.content_hash, notes: out.value.notes.length }
                : { error: out.error };
        }
        case "create": {
            const init =
                op.init === null ? null : (decode("MidiTakeInit", op.init as Wire) as MidiTakeInit);
            const out = createMidiClip(
                tl,
                optId(op.track),
                op.start as number,
                op.length as number,
                op.name as string,
                op.pitch_source
                    ? (MANUAL_DEFAULTS.PitchSourceOptions() as PitchSourceOptions)
                    : null,
                init,
                POLICY,
            );
            return out.ok ? out.value : { error: out.error };
        }
        case "bake": {
            const request = decode(
                "BakePitchSourceRequest",
                op.request as Wire,
            ) as BakePitchSourceRequest;
            request.source_clip_id = names.id(request.source_clip_id);
            const valid = validateBakeMidiPitchSource(tl, request);
            const out = bakeMidiPitchSource(tl, request, "Pitch Source", POLICY);
            if (!out.ok) return { error: out.error, validate: valid };
            expect(valid).toBeNull();
            return {
                clips: out.value.created_clip_ids,
                tracks: out.value.created_track_ids,
                notes: out.value.note_count,
            };
        }
        case "attach": {
            const request = decode(
                "AttachPitchSourceRequest",
                op.request as Wire,
            ) as AttachPitchSourceRequest;
            request.clip_id = names.id(request.clip_id);
            request.source_clip_id = names.id(request.source_clip_id);
            const valid = validateAttachMidiPitchSource(tl, request);
            const out = attachMidiPitchSource(tl, request);
            return out.ok
                ? { notes: out.value.noteCount, source: out.value.sourceName }
                : { error: out.error, validate: valid };
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("MIDI take editing", () => {
    it(
        "replays the kernel's script with the same results and states",
        { timeout: 120_000 },
        async () => {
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
        },
    );
});
