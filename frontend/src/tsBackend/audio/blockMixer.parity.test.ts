/**
 * Playback against the kernel's offline mix: the stems of a project, mixed in blocks with its
 * gains, must give the samples that `hfs_mixdown` gives for the whole project.
 */
import { beforeAll, expect, it } from "vitest";

import mixText from "../../../../backend/hifishifter-dsp-wasm/tests/fixtures/mixdown-reference.json?raw";
import { DspModule } from "../dsp/dspModule.ts";
import { normalizeClipTakes } from "../kernel/timeline.ts";
import { decode } from "../serde/codec.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire } from "../serde/wire.ts";
import { mixBlock } from "./blockMixer.ts";
import { planStems, stemScene } from "./stemPlan.ts";

const reference = JSON.parse(mixText);
const RATE = 24_000;
let dsp: DspModule;

beforeAll(async () => {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readFileSync(path: string): Uint8Array<ArrayBuffer>;
    };
    const url = new URL(
        "../../../../backend/hifishifter-dsp-wasm/prebuilt/hifishifter_dsp_wasm.wasm",
        import.meta.url,
    );
    dsp = await DspModule.load(nodeFs.readFileSync(url.pathname));
    for (const s of reference.sources) {
        const samples = Float32Array.from(
            { length: s.frames * s.channels },
            (_, i) => Math.sin(i * 0.05) * s.amplitude,
        );
        dsp.setSource(s.id, { sampleRate: s.sampleRate, channels: s.channels, samples });
    }
});

const timeline = (scene: string): TimelineState => {
    const text = JSON.stringify(reference.scenes[scene].request.timeline);
    const tl = decode("TimelineState", parseJsonWire(text)) as TimelineState;
    normalizeClipTakes(tl);
    return tl;
};

/** Takes and clips at odd gains, a fader on a parent track, volume and pan automation. */
function dressed(): TimelineState {
    const tl = timeline("arrange");
    const [a, b] = tl.tracks;
    b.parent_id = a.id;
    a.volume = 0.6;
    tl.clips[1].clip_gain = 1.7;
    tl.clips[2].start_sec = 1.70003;
    const { params_by_root_track } = timeline("pitch");
    const [params] = Object.values(params_by_root_track);
    params.pitch_edit_user_modified = false;
    params.extra_curves = {
        volume: Array.from({ length: 300 }, (_, i) => 0.5 + i / 600),
        pan: Array.from({ length: 200 }, (_, i) => Math.sin(i / 30)),
    };
    tl.params_by_root_track = { [a.id]: params };
    return tl;
}

function play(tl: TimelineState): Float32Array {
    const plan = planStems(tl, RATE, "signalsmith");
    const stems = new Map(
        plan.clips.map((c) => {
            const { scene, clip } = stemScene(tl, c.clipId);
            const endSec = c.startSec + clip.length_sec;
            const options = { sampleRate: RATE, startSec: c.startSec, endSec };
            return [c.stem, dsp.mixdown(scene, options).samples];
        }),
    );
    const out = new Float32Array(2 * plan.durationFrames);
    for (let from = 0; from < plan.durationFrames; from += 1000) {
        const frames = Math.min(1000, plan.durationFrames - from);
        const { left, right } = mixBlock(plan, stems, null, from, frames, 0);
        left.forEach((v, i) => (out[2 * (from + i)] = v));
        right.forEach((v, i) => (out[2 * (from + i) + 1] = v));
    }
    return out;
}

it.each([
    ["the arrangement", () => timeline("arrange")],
    ["gains, faders and automation", dressed],
    ["a pitch edit", () => timeline("pitch")],
])("plays %s as the offline mix", (_name, make) => {
    const tl = make();
    const whole = dsp.mixdown(tl, { sampleRate: RATE }).samples;
    const played = play(tl);
    expect(played.length).toBe(whole.length);
    expect(whole.some((v) => Math.abs(v) > 0.05)).toBe(true);
    const worst = whole.reduce((m, v, i) => Math.max(m, Math.abs(v - played[i])), 0);
    expect(worst).toBeLessThan(1e-6);
});

it("adds the audition of MIDI takes to a stem", () => {
    const tl = timeline("pitch");
    const [clip] = tl.clips;
    const note = { note: 69, start_sec: 0, end_sec: 0.5, velocity: 127, channel: 0 };
    const text = JSON.stringify({ notes: [note], length_sec: 1 });
    clip.takes[0].midi_take = decode("MidiTakeData", parseJsonWire(text)) as never;
    clip.takes[0].source_path = null;
    normalizeClipTakes(tl);
    const [planned] = planStems(tl, RATE, "signalsmith").clips;
    const { scene } = stemScene(tl, planned.clipId);
    const loudest = (midiPreview: boolean) =>
        Math.max(...dsp.mixdown(scene, { sampleRate: RATE, midiPreview }).samples);
    expect(loudest(false)).toBe(0);
    expect(loudest(true)).toBeGreaterThan(0.01);
});
