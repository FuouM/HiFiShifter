/**
 * Parity of the original pitch line with the kernel (stage F6): `tests/fixtures/ts-port/
 * pitch-orig-trace.json`, pinned by `backend/hifishifter-kernel/tests/ts_port_pitch_orig.rs`.
 * The analysed curves are made up by the script and kept in a map here.
 */
import { expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/pitch-orig-trace.json?raw";
import type { PitchAnalysisAlgo, TimelineState } from "../serde/kernelSchema.gen.ts";
import { blake3Hex } from "./blake3.ts";
import { setContentIdentity, syncTakeFromFlat } from "./clip.ts";
import { ensureParamsForRoot } from "./linkedParams.ts";
import { f32 } from "./numeric.ts";
import { clipPitchData, type Curve } from "./pitchCurve.ts";
import {
    clipIsAnalysisCandidate,
    clipNeedsProcessorRender,
    clipPitchCacheKey,
    updatePitchOrig,
    type PitchEnv,
    type SourcePitch,
} from "./pitchOrig.ts";
import { draw, Names, seed, stateText } from "./testing/parityTrace.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

const ALGOS: Record<string, PitchAnalysisAlgo> = {
    world_dll: "WorldDll",
    nsf_hifigan_onnx: "NsfHifiganOnnx",
    vslib: "VocalShifterVslib",
    none: "None",
    unknown: "Unknown",
};

const sourceCurve = (frames: number, from: number) =>
    Array.from({ length: frames }, (_, i) =>
        Math.floor(i / 50) % 5 === 4 ? 0 : 40 + ((i * 7 + from) % 320) / 16,
    );
const hashCurve = (curve: readonly number[]) =>
    blake3Hex(new Uint8Array(Float32Array.from(curve).buffer));

const analysed = new Map<string, Curve>();
const sourcePitch: SourcePitch = (clip) => analysed.get(clipPitchCacheKey(clip) ?? "") ?? null;
const models = new Set<unknown>();
const env: PitchEnv = {
    get fcpe() {
        return models.has("fcpe");
    },
    engine: (engine) => engine === "world" || models.has(engine),
    melStretch: true,
};

function run(tl: TimelineState, names: Names, op: Op): unknown {
    const id = (key: string) => names.id(op[key] as string);
    const clip = () => tl.clips.find((c) => c.id === id("clip"))!;
    switch (op.op) {
        case "geom": {
            for (const [key, v] of Object.entries(op.set as Record<string, unknown>))
                (clip() as unknown as Record<string, unknown>)[key] =
                    key === "playback_rate" ? f32(v as number) : v;
            syncTakeFromFlat(clip());
            return null;
        }
        case "identify":
            for (const c of tl.clips)
                if (c.source_path !== null)
                    setContentIdentity(c, { token: `test://${names.name(c.id)}` });
            return null;
        case "forget_params":
            delete tl.params_by_root_track[id("root")];
            return null;
        case "track": {
            const track = tl.tracks.find((t) => t.id === id("track"))!;
            if (op.compose !== undefined) track.compose_enabled = op.compose as boolean;
            if (op.algo !== undefined) track.pitch_analysis_algo = ALGOS[op.algo as string];
            return null;
        }
        case "draw": {
            ensureParamsForRoot(tl, id("root"));
            const values = new Array<number>(op.count as number).fill(op.value as number);
            draw(tl, id("root"), op.key as string, op.first as number, values);
            return null;
        }
        case "offset":
            ensureParamsForRoot(tl, id("root")).pending_pitch_offset = Array.from(
                { length: op.count as number },
                (_, i) => (i % 5) * 0.25,
            );
            return null;
        case "enable":
            models.add(op.model);
            return null;
        case "mel_stretch":
            env.melStretch = op.on as boolean;
            return null;
        case "analysed": {
            const key = clipPitchCacheKey(clip())!;
            analysed.set(key, sourceCurve(op.frames as number, op.from as number));
            return key;
        }
        case "forget":
            analysed.clear();
            return null;
        case "needs_render": {
            const ids = (wanted: typeof clipNeedsProcessorRender) =>
                tl.clips.filter((c) => wanted(tl, c, env)).map((c) => c.id);
            return {
                render: ids(clipNeedsProcessorRender),
                analysis: ids(clipIsAnalysisCandidate),
            };
        }
        case "schedule": {
            const { pending, changed } = updatePitchOrig(tl, id("root"), env, sourcePitch);
            return { pending, events: changed ? ["pitch_orig_updated"] : [] };
        }
        case "clip_curve": {
            const data = clipPitchData(clip(), sourcePitch(clip()), 5);
            return (
                data && {
                    start: data.curveStartSec,
                    window: data.sourceWindowSec,
                    frames: data.midiCurve.length,
                    blake3: hashCurve(data.midiCurve),
                }
            );
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

function summary(tl: TimelineState, names: Names): unknown {
    return Object.fromEntries(
        Object.entries(tl.params_by_root_track).map(([root, e]) => [
            names.name(root),
            {
                content: e.pitch_orig_key,
                layout: e.pitch_layout_key,
                partial: e.pitch_assembly_partial,
                adjusted: e.has_pitch_adjustment_active,
                edited: e.pitch_edit_user_modified,
                offsets: e.pending_pitch_offset !== null,
                frames: e.pitch_orig.length,
                voiced: e.pitch_orig.filter((v) => v > 0).length,
                blake3: hashCurve(e.pitch_orig),
                edit_blake3: hashCurve(e.pitch_edit),
            },
        ]),
    );
}

it("replays the kernel's original pitch lines", async () => {
    const tl = await seed();
    const names = new Names();
    names.noteTimeline(tl);
    let last: unknown = null;
    for (const [step, op] of fixture.script.entries()) {
        const label = `step ${step} (${JSON.stringify(op)})`;
        const expected = fixture.trace[step];
        expect(names.renameJson(run(tl, names, op)), label).toEqual(expected.result);
        const now = summary(tl, names);
        const shown = JSON.stringify(now) === JSON.stringify(last) ? null : now;
        last = now;
        expect(shown, label).toEqual(expected.summary);
        const text = stateText(names, tl);
        expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(expected.state_blake3);
    }
}, 30_000);
