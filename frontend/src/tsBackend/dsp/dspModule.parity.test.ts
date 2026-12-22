/**
 * The committed DSP module, loaded through the browser WASI shim, against the native
 * references of `backend/hifishifter-dsp-wasm/tests/{reference,mixdown,decode}.rs`.
 */

import { beforeAll, describe, expect, it } from "vitest";

import decodeText from "../../../../backend/hifishifter-dsp-wasm/tests/fixtures/decode-reference.json?raw";
import dspText from "../../../../backend/hifishifter-dsp-wasm/tests/fixtures/dsp-reference.json?raw";
import mixText from "../../../../backend/hifishifter-dsp-wasm/tests/fixtures/mixdown-reference.json?raw";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { decode } from "../serde/codec.ts";
import { parseJsonWire } from "../serde/wire.ts";
import { DspError, DspModule, mixdownRequest, type Mixdown } from "./dspModule.ts";

interface Scene {
    request: { sampleRate: number; startSec?: number; endSec: number; timeline: unknown };
    outputLen: number;
    rms: number;
    rmsTolerance: number;
    sampleTolerance: number;
    stretchedSec: [number, number] | null;
    samples: number[];
}
interface MixReference {
    sources: {
        id: string;
        sampleRate: number;
        channels: number;
        freqsHz: number[];
        amplitude: number;
        frames: number;
    }[];
    sampleStep: number;
    scenes: Record<"arrange" | "pitch", Scene>;
}
const reference = JSON.parse(mixText) as MixReference;
const dspReference = JSON.parse(dspText);
const f = Math.fround;

/** `sample()` of the Rust test, in f32 arithmetic. */
function sine(freq: number, amplitude: number, rate: number, i: number): number {
    const phase = f(f(f(f(2 * f(Math.PI)) * f(freq)) * f(i)) / f(rate));
    return f(f(Math.sin(phase)) * f(amplitude));
}
const timeline = (json: unknown): TimelineState =>
    decode("TimelineState", parseJsonWire(JSON.stringify(json))) as TimelineState;
const rms = (values: ArrayLike<number>): number =>
    Math.sqrt(
        Array.from(values).reduce((s: number, v) => s + v * v, 0) / Math.max(1, values.length),
    );

interface DecodeReference {
    file: string;
    sampleRate: number;
    channels: number;
    frames: number;
    step: number;
    tolerance: number;
    left: number[];
}

/** A project with one clip that plays the whole of `source` as it is. */
const oneClip = (source: string, sec: number): TimelineState => {
    const tl = timeline(structuredClone(reference.scenes.pitch.request.timeline));
    tl.params_by_root_track = {};
    tl.project_sec = sec;
    const [clip] = tl.clips;
    clip.length_sec = sec;
    const [take] = clip.takes;
    Object.assign(take, { source_path: source, source_end_sec: sec, duration_sec: sec });
    return tl;
};

let dsp: DspModule;
let backendFile: (path: string) => Uint8Array<ArrayBuffer>;

beforeAll(async () => {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readFileSync(path: string): Uint8Array<ArrayBuffer>;
    };
    const backend = new URL("../../../../backend/", import.meta.url).pathname;
    backendFile = (path) => nodeFs.readFileSync(backend + path);
    dsp = await DspModule.load(
        backendFile("hifishifter-dsp-wasm/prebuilt/hifishifter_dsp_wasm.wasm"),
    );
    for (const s of reference.sources) {
        const samples = Float32Array.from({ length: s.frames * s.channels }, (_, i) =>
            sine(s.freqsHz[i % s.channels], s.amplitude, s.sampleRate, Math.floor(i / s.channels)),
        );
        dsp.setSource(s.id, { sampleRate: s.sampleRate, channels: s.channels, samples });
    }
});

function check(mix: Mixdown, scene: Scene): void {
    expect(mix.unpitchedClips).toBe(0);
    expect(mix.samples.length).toBe(scene.outputLen);
    expect(Math.abs(rms(mix.samples) - scene.rms)).toBeLessThanOrEqual(scene.rmsTolerance);
    let compared = 0;
    let worst = 0;
    scene.samples.forEach((expected, i) => {
        const at = i * reference.sampleStep;
        const sec = (scene.request.startSec ?? 0) + Math.floor(at / 2) / scene.request.sampleRate;
        const [from, to] = scene.stretchedSec ?? [Infinity, Infinity];
        if (sec >= from && sec <= to) return;
        compared++;
        worst = Math.max(worst, Math.abs(expected - mix.samples[at]));
    });
    expect(compared).toBeGreaterThan(scene.samples.length / 2);
    expect(worst).toBeLessThanOrEqual(scene.sampleTolerance);
}

describe("DSP calls", () => {
    const { input, worldF0, worldShift, stretch } = dspReference;
    const samples = Float32Array.from({ length: input.frames }, (_, i) =>
        sine(input.freqHz, input.amplitude, input.sampleRate, i),
    );

    it("finds the same f0 as the native kernel", () => {
        const f0 = dsp.worldF0(samples, input.sampleRate, worldF0.framePeriodMs);
        expect([...f0]).toEqual(worldF0.f0.map(f));
    });

    it("shifts and stretches as the native kernel", () => {
        const shifted = dsp.worldShift(
            samples,
            input.sampleRate,
            worldShift.framePeriodMs,
            Float32Array.from(worldShift.sourceMidi),
            Float32Array.from(worldShift.targetMidi),
        );
        expect(shifted.length).toBe(worldShift.outputLen);
        const errors = worldShift.samples.map((v: number, i: number) =>
            Math.abs(v - shifted[i * worldShift.sampleStep]),
        );
        expect(Math.max(...errors)).toBeLessThanOrEqual(worldShift.sampleTolerance);

        const long = dsp.stretch(
            { sampleRate: input.sampleRate, channels: 1, samples },
            stretch.timeRatio,
        );
        expect(long.length).toBe(stretch.outputLen);
        expect(Math.abs(rms(long) - stretch.rms)).toBeLessThanOrEqual(stretch.rmsTolerance);
    });
});

describe("mixdown", () => {
    it.each(["arrange", "pitch"] as const)("mixes %s as the native kernel", (name) => {
        const scene = reference.scenes[name];
        check(dsp.mixdownJson(JSON.stringify(scene.request)), scene);
    });

    it.each(["arrange", "pitch"] as const)("mixes %s from the session's timeline", (name) => {
        const scene = reference.scenes[name];
        const tl = timeline(scene.request.timeline);
        check(dsp.mixdown(tl, scene.request), scene);
    });

    it("reports a pitch edit that has no analysed source", () => {
        const { request } = reference.scenes.pitch;
        const tl = timeline(request.timeline);
        for (const params of Object.values(tl.params_by_root_track)) params.pitch_orig = [];
        expect(dsp.mixdown(tl, request).unpitchedClips).toBe(1);
        expect(dsp.mixdown(tl, { ...request, applyPitchEdit: false }).unpitchedClips).toBe(0);
    });

    it("fails with the kernel's message and stays usable", () => {
        const { request } = reference.scenes.pitch;
        const tl = timeline(request.timeline);
        expect(() => dsp.mixdown(tl, { ...request, stretch: "soundtouch" })).toThrow(DspError);
        const pcm = { sampleRate: 16000, channels: 1, samples: new Float32Array(16) };
        dsp.setSource("mem://spare.wav", pcm);
        expect(dsp.removeSource("mem://spare.wav")).toBe(true);
        expect(dsp.removeSource("mem://spare.wav")).toBe(false);
        expect(() => dsp.setSource("x", { ...pcm, channels: 3 })).toThrow(/channels/);
        check(dsp.mixdown(tl, request), reference.scenes.pitch);
    });

    it("passes on the pitch state that serde skips", () => {
        const tl = timeline(reference.scenes.pitch.request.timeline);
        const roots = () =>
            JSON.parse(mixdownRequest(tl, { sampleRate: 16000 })).pitchAdjustedRoots;
        expect(roots()).toEqual([]);
        tl.params_by_root_track.a.has_pitch_adjustment_active = true;
        expect(roots()).toEqual(["a"]);
    });
});

describe("decoding", () => {
    it.each(JSON.parse(decodeText) as DecodeReference[])("decodes $file", (file) => {
        dsp.setSourceFile("mem://file", backendFile(file.file), file.file.split(".").pop()!);
        const sec = file.frames / file.sampleRate;
        const { samples } = dsp.mixdown(oneClip("mem://file", sec), {
            sampleRate: file.sampleRate,
        });
        expect(samples.length).toBe(2 * file.frames);
        file.left.forEach((expected, i) => {
            const got = samples[2 * i * file.step];
            expect(Math.abs(got - Math.fround(expected))).toBeLessThanOrEqual(file.tolerance);
        });
    });

    it("fails on a file it can't decode, and keeps nothing of it", () => {
        const noise = Uint8Array.from({ length: 4096 }, (_, i) => (i * 37) & 0xff);
        expect(() => dsp.setSourceFile("mem://noise", noise, "wav")).toThrow(DspError);
        expect(dsp.removeSource("mem://noise")).toBe(false);
        expect(() => dsp.setSourceFile("mem://empty", new Uint8Array(), "")).toThrow(DspError);
    });
});
