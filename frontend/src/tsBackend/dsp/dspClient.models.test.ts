/** Calls that need model runs: the passes of `DspClient`, with stand-ins for the models. */

import { describe, expect, it } from "vitest";

import referenceText from "../../../../backend/hifishifter-dsp-wasm/tests/fixtures/models-reference.json?raw";
import { decode } from "../serde/codec.ts";
import type { OutputSpec, TimelineState } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire } from "../serde/wire.ts";
import type { SourceRef } from "./dspClient.ts";
import type { DspCall, DspPort } from "./dspProtocol.ts";
import type { ModelRequest } from "./models.ts";
import { OnnxClient } from "./onnxClient.ts";
import { serveOnnx, type OnnxCall, type OnnxPort, type OrtApi } from "./onnxProtocol.ts";
import { standInModels, testClient } from "./testing.ts";

const RATE = 44_100;
const { scenes } = JSON.parse(referenceText) as { scenes: { timeline: unknown }[] };

/** One clip on a Compose track, edited, with its original pitch. */
function sung(): TimelineState {
    return decode(
        "TimelineState",
        parseJsonWire(JSON.stringify(scenes[0].timeline)),
    ) as TimelineState;
}

function tone(id: string, seconds: number): SourceRef & { reads: number } {
    const samples = Float32Array.from(
        { length: RATE * seconds },
        (_, i) => 0.3 * Math.sin((2 * Math.PI * 220 * i) / RATE),
    );
    const ref = {
        id,
        version: "1",
        reads: 0,
        read: async () => {
            ref.reads++;
            return { pcm: { sampleRate: RATE, channels: 1, samples } };
        },
    };
    return ref;
}
const songSource = () => {
    const tl = sung();
    return tone(tl.clips[0].takes[0].source_path!, tl.project_sec);
};

/** Notes what goes to the DSP Worker. */
function recorder() {
    const calls: DspCall[] = [];
    let starts = 0;
    return {
        calls,
        starts: () => starts,
        onStart: (port: DspPort) => {
            starts++;
            const post = port.postMessage.bind(port);
            port.postMessage = (message, transfer) => {
                calls.push(message as DspCall);
                post(message, transfer);
            };
        },
    };
}

describe("a call that needs model runs", () => {
    it("runs them and repeats the call, with the audio sent once", async () => {
        const models = standInModels(220);
        const seen = recorder();
        const client = testClient(models, seen.onStart);
        const source = tone("mem://tone", 1);
        const { midi, level } = await client.analyze(source, 5);
        expect(models.runs).toEqual(["fcpe"]);
        expect(midi.length).toBe(level.length);
        expect(midi[50]).toBeCloseTo(57, 3);
        expect(seen.calls.map((c) => [c.sources.length, c.outputs?.length])).toEqual([
            [1, undefined],
            [0, 1],
        ]);
        expect(seen.calls.map((c) => c.models?.length ?? 0)).toEqual([2, 0]);

        await client.analyze(source, 5);
        expect(source.reads).toBe(1);
        // The results of a finished call are gone, so the second one ran the model again.
        expect(models.runs.length).toBe(2);
        expect(seen.calls[2].models).toEqual([]);
    });

    it("reports a progress that only rises", async () => {
        const models = standInModels(220);
        const tl = sung();
        const progress: number[] = [];
        const output = decode(
            "OutputSpec",
            parseJsonWire('{"format":"wav","bit_depth":16}'),
        ) as OutputSpec;
        const file = await testClient(models).exportFile(
            tl,
            { sampleRate: RATE, endSec: tl.project_sec },
            output,
            [songSource()],
            { onProgress: (f) => progress.push(f) },
        );
        expect(file.length).toBeGreaterThan(RATE);
        expect(models.runs).toContain("nsf_hifigan");
        expect(progress).toEqual([...progress].sort((a, b) => a - b));
        expect(progress.at(-1)).toBeCloseTo(1, 1);
    }, 30_000);

    it("stops at the next model run when cancelled, and keeps the Worker", async () => {
        const abort = new AbortController();
        const models = standInModels(220, async () => abort.abort());
        const seen = recorder();
        const client = testClient(models, seen.onStart);
        const source = tone("mem://tone", 1);
        await expect(client.analyze(source, 5, { signal: abort.signal })).rejects.toThrow(
            "export_cancelled",
        );
        expect((await client.analyze(source, 5)).midi[50]).toBeCloseTo(57, 3);
        expect(seen.starts()).toBe(1);
        expect(source.reads).toBe(1);
    });

    it("fails with the reason of the model, and works again after", async () => {
        let broken = true;
        const models = standInModels(220, async () => {
            if (broken) throw new Error("the model fcpe is unavailable: out of memory");
        });
        const client = testClient(models);
        const source = tone("mem://tone", 1);
        await expect(client.analyze(source, 5)).rejects.toThrow("unavailable: out of memory");
        broken = false;
        expect((await client.analyze(source, 5)).midi[50]).toBeCloseTo(57, 3);
    });

    it("has no pitch without models", async () => {
        const { midi, level } = await testClient().analyze(tone("mem://tone", 1), 5);
        expect(midi.length).toBe(0);
        expect(level[100]).toBeGreaterThan(0.1);
    });
});

describe("OnnxClient", () => {
    const request = (model: ModelRequest["model"]): ModelRequest => ({
        model,
        inputs: [{ name: "mel", dims: [1, 2], data: Float32Array.of(1, 2) }],
    });

    /** A runtime that doubles its input. `failLoads`: that many loads fail first. */
    function doubling(failLoads: number, providers = [["wasm"]]) {
        const sent: OnnxCall[] = [];
        const loads: unknown[] = [];
        class Tensor {
            readonly data: Float32Array;
            readonly dims: number[];
            constructor(_type: string, data: Float32Array, dims: number[]) {
                this.data = data;
                this.dims = dims;
            }
            getData = async () => this.data;
            dispose = () => {};
        }
        const create = async (_bytes: Uint8Array, { executionProviders }: never) => {
            loads.push(executionProviders);
            if (loads.length <= failLoads) throw new Error("no such operator");
            return {
                outputNames: ["out"],
                run: async ({ mel }: Record<string, Tensor>) => ({
                    out: new Tensor(
                        "float32",
                        mel.data.map((v) => v * 2),
                        mel.dims,
                    ),
                }),
            };
        };
        const ort = { InferenceSession: { create }, Tensor } as unknown as OrtApi;
        const client = new OnnxClient(
            async (name) =>
                name === "fcpe"
                    ? { identity: "1", config: "", read: async () => new Uint8Array(4) }
                    : null,
            () => {
                const { port1, port2 } = new MessageChannel();
                port2.start();
                port1.start();
                serveOnnx(port2 as OnnxPort, async () => ({ ort, providers }));
                const post = port1.postMessage.bind(port1);
                port1.postMessage = (message: OnnxCall, transfer: never) => {
                    sent.push(message);
                    post(message, transfer);
                };
                return port1 as OnnxPort;
            },
        );
        return { client, sent, loads };
    }

    it("sends a model with its first run only", async () => {
        const { client, sent } = doubling(0);
        expect((await client.available()).map((m) => m.name)).toEqual(["fcpe"]);
        const [first] = await Promise.all([
            client.run(request("fcpe")),
            client.run(request("fcpe")),
        ]);
        expect([...first.data]).toEqual([2, 4]);
        expect(sent.map((c) => c.bytes?.length)).toEqual([4, undefined]);
    });

    it("sends it again after a failed load", async () => {
        const { client, sent } = doubling(1);
        await expect(client.run(request("fcpe"))).rejects.toThrow(
            "the model fcpe is unavailable: no such operator",
        );
        expect([...(await client.run(request("fcpe"))).data]).toEqual([2, 4]);
        expect(sent.map((c) => c.bytes?.length)).toEqual([4, 4]);
    });

    it("falls back to the next providers, and names a missing model", async () => {
        const { client, loads } = doubling(1, [["webgpu", "wasm"], ["wasm"]]);
        await client.run(request("fcpe"));
        expect(loads).toEqual([["webgpu", "wasm"], ["wasm"]]);
        await expect(client.run(request("nsf_hifigan"))).rejects.toThrow("there is no model file");
    });
});
