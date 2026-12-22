/**
 * REAPER export parity with the kernel (stage E3): `tests/fixtures/ts-port/reaper-export-trace.json`
 * holds a script of curve writes, clip / take / track patches and clipboard exports run on the
 * `v4-midi-legacy` project (pinned by `tests/ts_port_reaper_export.rs`). The TS port replays it
 * and must give the same clipboard text, counts and state hashes.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/reaper-export-trace.json?raw";
import { decode, encode, typeDefault } from "../../../serde/codec.ts";
import type { TimelineState, TrackParamsState } from "../../../serde/kernelSchema.gen.ts";
import { toJsonText } from "../../../serde/ser.ts";
import { isWireObject, parseJsonWire, type Wire } from "../../../serde/wire.ts";
import { blake3Hex } from "../../blake3.ts";
import { normalizeTakes } from "../../clip.ts";
import { PathOps } from "../../host.ts";
import { f32 } from "../../numeric.ts";
import { unvoicedFillFromName, type UnvoicedFill } from "../../pitchBridge.ts";
import { Names, seed, stateValue } from "../../testing/parityTrace.ts";
import { utf8Lossy } from "../rustText.ts";
import { exportClipsToReaper } from "./export.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const PATHS = new PathOps("posix");

/** `[count, start, step]` runs: value `i` is `start + step * i`, as f32. */
function values(segments: number[][]): number[] {
    const out: number[] = [];
    for (const [count, start, step] of segments)
        for (let i = 0; i < count; i++) out.push(f32(start + step * i));
    return out;
}

/** JSON-merges `patch` into a value of `type` through its wire form, as serde does. */
function merge<T>(type: string, target: T, patch: Record<string, unknown>): T {
    const w = parseJsonWire(toJsonText(encode(type, target), { asValue: true }));
    const p = parseJsonWire(JSON.stringify(patch));
    if (!isWireObject(w) || !isWireObject(p)) throw new Error("patch is not an object");
    for (const [k, v] of Object.entries(p)) w[k] = v;
    return decode(type, w) as T;
}

function run(tl: TimelineState, names: Names, op: Op, state: { fill: UnvoicedFill }): unknown {
    switch (op.op) {
        case "curve": {
            const root = names.id(op.root as string);
            const first = op.first as number;
            const vals = values(op.segments as number[][]);
            const entry = (tl.params_by_root_track[root] ??= typeDefault(
                "TrackParamsState",
            ) as TrackParamsState);
            const key = op.key as string;
            let curve: number[];
            let pad = 0;
            if (key === "pitch_orig") curve = entry.pitch_orig;
            else if (key === "pitch_edit") curve = entry.pitch_edit;
            else if (key === "dyn_orig") curve = entry.dyn_orig;
            else if (key === "pending") curve = entry.pending_pitch_offset ??= [];
            else {
                const k = key.slice("extra:".length);
                pad = k === "volume" ? 1 : 0;
                curve = entry.extra_curves[k] ??= [];
            }
            while (curve.length < first + vals.length) curve.push(pad);
            vals.forEach((v, i) => (curve[first + i] = v));
            return null;
        }
        case "patch": {
            const id = names.id(op.id as string);
            const patch = op.patch as Record<string, unknown>;
            if (op.kind === "track") {
                const i = tl.tracks.findIndex((t) => t.id === id);
                tl.tracks[i] = merge("Track", tl.tracks[i], patch);
            } else {
                const clip = tl.clips.find((c) => c.id === id)!;
                if (op.kind === "clip") Object.assign(clip, merge("Clip", clip, patch));
                else {
                    const i = clip.takes.findIndex((t) => t.id === op.take);
                    clip.takes[i] = merge("ClipTake", clip.takes[i], patch);
                }
                normalizeTakes(clip);
            }
            return null;
        }
        case "scale": {
            const point = tl.tempo_map![op.point as number];
            point.scale = decode(
                "TempoScaleData",
                parseJsonWire(JSON.stringify(op.scale)) as Wire,
            ) as never;
            if (typeof op.position === "number") point.position_sec = op.position;
            return null;
        }
        case "fill":
            state.fill = unvoicedFillFromName(op.mode as string);
            return null;
        case "export": {
            const ids = (op.clips as string[]).map((c) => names.id(c));
            const out = exportClipsToReaper(tl, ids, state.fill, PATHS);
            if (!out.ok) return { error: out.error };
            return {
                text: utf8Lossy(out.value.bytes),
                exported: out.value.exported_clip_count,
                skipped: out.value.skipped_clip_count,
                tracks: out.value.track_count,
            };
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("REAPER export", () => {
    it(
        "replays the kernel's exports with the same results and states",
        { timeout: 120_000 },
        async () => {
            const tl = await seed();
            const names = new Names();
            names.noteTimeline(tl);
            const state = { fill: "bridge" as UnvoicedFill };
            expect(fixture.trace).toHaveLength(fixture.script.length);
            fixture.script.forEach((op, step) => {
                const result = run(tl, names, op, state);
                names.noteTimeline(tl);
                const expected = fixture.trace[step];
                const label = `step ${step} (${op.op})`;
                expect(names.renameJson(result) ?? null, label).toEqual(expected.result);
                const text = toJsonText(names.rename(stateValue(tl)), { asValue: true });
                expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(
                    expected.state_blake3,
                );
            });
        },
    );
});
