/**
 * Pitch analysis and NSF-HiFiGAN with the real models: the committed DSP module and
 * onnxruntime-web against the native kernel on ONNX Runtime
 * (`backend/hifishifter-kernel/tests/host_models_reference.rs`). Skipped without the model
 * files, which are not in git.
 */

import { beforeAll, describe, expect, it } from "vitest";

import referenceText from "../../../../backend/hifishifter-dsp-wasm/tests/fixtures/models-reference.json?raw";
import { decode } from "../serde/codec.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire } from "../serde/wire.ts";
import type { DspClient, SourceRef } from "./dspClient.ts";
import { hasModels, localModels, testClient } from "./testing.ts";

interface Reference {
    source: { id: string; sampleRate: number; seconds: number };
    framePeriodMs: number;
    sampleStep: number;
    midi: number[];
    level: number[];
    scenes: { rate: number; timeline: unknown; outputLen: number; samples: number[] }[];
}
const reference = JSON.parse(referenceText) as Reference;

/** `voice()` of the Rust test. */
function voice(rate: number, seconds: number): Float32Array {
    let phase = 0;
    return Float32Array.from({ length: Math.round(rate * seconds) }, (_, i) => {
        const t = i / rate;
        const hz = 220 * 2 ** ((0.5 * Math.sin(2 * Math.PI * 5 * t)) / 12);
        phase += (2 * Math.PI * hz) / rate;
        if (t < 0.3) return 0;
        let sum = 0;
        for (let h = 1; h <= 8; h++) sum += Math.sin(h * phase) / h;
        return 0.2 * sum;
    });
}

const worst = (a: ArrayLike<number>, b: ArrayLike<number>) => {
    let max = 0;
    for (let i = 0; i < b.length; i++) max = Math.max(max, Math.abs(a[i] - b[i]));
    return max;
};

const sceneTimeline = (scene: { timeline: unknown }) =>
    decode("TimelineState", parseJsonWire(JSON.stringify(scene.timeline))) as TimelineState;

describe.skipIf(!hasModels)("the models of the app in the browser's runtime", () => {
    const { id, sampleRate, seconds } = reference.source;
    let client: DspClient;
    let source: SourceRef;

    beforeAll(() => {
        client = testClient(localModels(4));
        const samples = voice(sampleRate, seconds);
        const read = async () => ({ pcm: { sampleRate, channels: 1, samples } });
        source = { id, version: "1", read };
    });

    it("finds the same pitch and level", async () => {
        const { midi, level } = await client.analyze(source, reference.framePeriodMs);
        expect([midi.length, level.length]).toEqual([
            reference.midi.length,
            reference.level.length,
        ]);
        expect(worst(level, reference.level)).toBeLessThan(1e-5);
        expect(worst(midi, reference.midi)).toBeLessThan(1e-3);
        expect(midi.filter((v) => v > 0).length).toBeGreaterThan(1000);
    }, 60_000);

    it.each(reference.scenes)(
        "sings the same at rate $rate",
        async (scene) => {
            const tl = sceneTimeline(scene);
            const { samples, unpitchedClips } = await client.mixdown(
                tl,
                { sampleRate, endSec: tl.project_sec },
                [source],
            );
            expect(unpitchedClips).toBe(0);
            expect(samples.length).toBe(scene.outputLen);
            const heard = scene.samples.map((_, i) => samples[i * reference.sampleStep]);
            // The vocoder magnifies rounding: noise of 3e-8 on the source moves its output by 0.027.
            expect(worst(heard, scene.samples)).toBeLessThan(1e-2);
        },
        120_000,
    );

    it("leaves the stretch to the other algorithm when told to", async () => {
        const tl = sceneTimeline(reference.scenes.find((s) => s.rate !== 1)!);
        const mix = async (hifiganMelStretch: boolean) => {
            const options = { sampleRate, endSec: tl.project_sec, hifiganMelStretch };
            return (await client.mixdown(tl, options, [source])).samples;
        };
        const [sung, stretched] = [await mix(true), await mix(false)];
        expect(stretched.length).toBe(sung.length);
        expect(worst(stretched, sung)).toBeGreaterThan(0.05);
    }, 120_000);
});
