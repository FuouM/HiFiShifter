/**
 * Pitch-reference parity with the kernel (stage D2c-4b): `tests/fixtures/ts-port/
 * pitch-reference-trace.json` holds `convert_clips_to_pitch_reference` runs (curves from the
 * script) and `update_pitch_reference_from_track_params` runs (without the stage-F original
 * line reassembly), pinned by `backend/hifishifter-kernel/tests/ts_port_pitch_reference.rs`.
 * The TS session replays them through its commands, the curves handed in through
 * `SessionHost.clipPitchMidi`, and must give the same results, summary and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/pitch-reference-trace.json?raw";
import { blake3Hex } from "../kernel/blake3.ts";
import { syncTakeFromFlat } from "../kernel/clip.ts";
import { ensureParamsForRoot } from "../kernel/linkedParams.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { clipPitchSourceNotes } from "../kernel/pitchReference.ts";
import { f32 } from "../kernel/numeric.ts";
import { Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import type { Clip, TimelineState } from "../serde/kernelSchema.gen.ts";
import { formatFloat } from "../serde/ser.ts";
import {
    convertClipsToPitchReferenceCommand,
    updatePitchReferenceCommand,
} from "./pitchReferenceCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

/** `[[count, value], ...]` expanded (f32, as the Rust test reads them). */
const runs = (v: unknown) =>
    (v as [number, number][]).flatMap(([count, value]) =>
        new Array<number>(count).fill(f32(value)),
    );

/** Rust's `{:?}` and `{}` of an f32. */
const debugF32 = (v: number) => formatFloat(v, "f32");
const displayF32 = (v: number) => (Number.isInteger(v) ? String(v) : formatFloat(v, "f32"));

let curves = new Map<string, number[]>();
let asked: string[] = [];

function run(session: Session, names: Names, op: Op): unknown {
    const tl = session.timeline;
    switch (op.op) {
        case "geom": {
            const clip = tl.clips.find((c) => c.id === names.id(op.clip as string))!;
            for (const [key, v] of Object.entries(op.set as Record<string, unknown>)) {
                (clip as unknown as Record<string, unknown>)[key] =
                    key === "playback_rate" ? f32(v as number) : v;
            }
            syncTakeFromFlat(clip);
            return null;
        }
        case "draw": {
            const root = names.id(op.root as string);
            const entry = ensureParamsForRoot(tl, root);
            entry.pitch_edit_user_modified = true;
            const values = runs(op.runs);
            const first = op.first as number;
            while (entry.pitch_edit.length < first + values.length) entry.pitch_edit.push(0);
            entry.pitch_edit.splice(first, values.length, ...values);
            return null;
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

async function runAsync(session: Session, names: Names, op: Op): Promise<unknown> {
    const ids = (v: unknown) => (v as string[]).map((c) => names.id(c));
    switch (op.op) {
        case "convert": {
            curves = new Map(
                Object.entries(op.curves as Record<string, unknown>).map(([name, r]) => [
                    names.id(name),
                    runs(r),
                ]),
            );
            asked = [];
            await convertClipsToPitchReferenceCommand(session, { clipIds: ids(op.clips) });
            return { candidates: asked };
        }
        case "update":
            updatePitchReferenceCommand(session, { clipIds: ids(op.clips) });
            return null;
        default:
            return run(session, names, op);
    }
}

function clipLine(c: Clip, n: (id: string) => string): string {
    const notes = clipPitchSourceNotes(c) ?? [];
    const src = c.source_path === null ? "None" : `Some("${c.source_path.split("/").at(-1)}")`;
    const range =
        c.pitch_range === null
            ? "None"
            : `Some((${debugF32(c.pitch_range.min)}, ${debugF32(c.pitch_range.max)}))`;
    const active = c.active_take_id === null ? "None" : `Some("${n(c.active_take_id)}")`;
    const shown = notes
        .slice(0, 6)
        .map((e) => `[${e.start_sec}..${e.end_sec} ${displayF32(e.note)}]`)
        .join("");
    return (
        `${n(c.id)} on ${n(c.track_id)} src=${src} color=${c.color} range=${range} ` +
        `takes=${c.takes.length} active=${active} notes=${notes.length} ${shown}`
    );
}

function summary(tl: TimelineState, names: Names): unknown {
    return {
        clips: tl.clips.map((c) => clipLine(c, names.name)),
        pitch_edit_frames: Object.fromEntries(
            Object.entries(tl.params_by_root_track).map(([root, e]) => [
                names.name(root),
                e.pitch_edit.length,
            ]),
        ),
    };
}

describe("pitch reference commands", () => {
    it("replays the kernel's pitch-reference conversion and update", async () => {
        const session = new Session({
            fs: memoryFs({ flavor: "posix", cwd: "/" }),
            clipPitchMidi: async (clip) => {
                asked.push(clip.id);
                return curves.get(clip.id) ?? null;
            },
        });
        session.timeline = await seed();
        const names = new Names();
        names.noteTimeline(session.timeline);
        let last: unknown = null;
        for (const [step, op] of fixture.script.entries()) {
            const result = await runAsync(session, names, op);
            names.noteTimeline(session.timeline);
            const expected = fixture.trace[step];
            const label = `step ${step} (${JSON.stringify(op).slice(0, 120)})`;
            expect(names.renameJson(result), label).toEqual(expected.result);
            const now = summary(session.timeline, names);
            const shown = JSON.stringify(now) === JSON.stringify(last) ? null : now;
            last = now;
            expect(shown, label).toEqual(expected.summary);
            const text = stateText(names, session.timeline);
            expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(expected.state_blake3);
        }
    });
});
