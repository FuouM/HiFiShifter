/** Test support: the DSP module and the models of the working copy, without Workers. */

import { DspClient } from "./dspClient.ts";
import { DspModule } from "./dspModule.ts";
import { serveDsp, type DspPort } from "./dspProtocol.ts";
import type { ModelName, ModelRequest, ModelRunner } from "./models.ts";
import { OnnxClient, type ModelFile } from "./onnxClient.ts";
import { serveOnnx, type OnnxPort, type OrtApi } from "./onnxProtocol.ts";

interface NodeFs {
    readFileSync(path: string): Uint8Array<ArrayBuffer>;
    existsSync(path: string): boolean;
}
const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as NodeFs;
const backend = new URL("../../../../backend/", import.meta.url).pathname;
const MODELS = `${backend}src-tauri/resources/models/`;
const FILES: Record<ModelName, { onnx: string; config?: string }> = {
    fcpe: { onnx: "fcpe/fcpe.onnx" },
    nsf_hifigan: {
        onnx: "nsf_hifigan/pc_nsf_hifigan.onnx",
        config: "nsf_hifigan/config.json",
    },
};

/** The models are not in git. */
export const hasModels = Object.values(FILES).every(({ onnx }) => nodeFs.existsSync(MODELS + onnx));

/**
 * Runs without model files: FCPE hears `hz` everywhere, and the vocoder answers with silence.
 * `before` may delay or fail a run.
 */
export function standInModels(
    hz: number,
    before: (request: ModelRequest) => Promise<void> = async () => {},
): ModelRunner & { runs: ModelName[] } {
    const config = {
        sampling_rate: 44_100,
        num_mels: 128,
        hop_size: 512,
        n_fft: 2048,
        win_size: 2048,
        fmin: 40,
        fmax: 16_000,
    };
    const runs: ModelName[] = [];
    return {
        runs,
        available: async () => [
            { name: "fcpe", identity: "stand-in", config: "" },
            { name: "nsf_hifigan", identity: "stand-in", config: JSON.stringify(config) },
        ],
        run: async (request) => {
            runs.push(request.model);
            await before(request);
            const { dims } = request.inputs[0];
            if (request.model === "fcpe")
                return { dims: [1, dims[1]], data: new Float32Array(dims[1]).fill(hz) };
            const frames = dims[2] * config.hop_size;
            return { dims: [1, 1, frames], data: new Float32Array(frames) };
        },
    };
}

let compiled: Promise<WebAssembly.Module> | null = null;
export async function loadTestModule(): Promise<DspModule> {
    compiled ??= WebAssembly.compile(
        nodeFs.readFileSync(`${backend}hifishifter-dsp-wasm/prebuilt/hifishifter_dsp_wasm.wasm`),
    );
    return DspModule.load(await compiled);
}

export function testClient(
    models: ModelRunner | null = null,
    onStart: (port: MessagePort) => void = () => {},
): DspClient {
    return new DspClient(() => {
        const { port1, port2 } = new MessageChannel();
        port2.start();
        serveDsp(port2 as DspPort, loadTestModule);
        port1.start();
        onStart(port1);
        return port1 as DspPort;
    }, models);
}

/** The real models on onnxruntime-web's wasm provider. */
export function localModels(threads: number): OnnxClient {
    const source = async (name: ModelName): Promise<ModelFile> => {
        const { onnx, config } = FILES[name];
        const text = (path: string) => new TextDecoder().decode(nodeFs.readFileSync(path));
        return {
            identity: onnx,
            config: config === undefined ? "" : text(MODELS + config),
            read: async () => new Uint8Array(nodeFs.readFileSync(MODELS + onnx)),
        };
    };
    return new OnnxClient(source, () => {
        const { port1, port2 } = new MessageChannel();
        port2.start();
        serveOnnx(port2 as OnnxPort, async () => {
            // The package's build for Node.
            const ort = await import("onnxruntime-web");
            ort.env.wasm.numThreads = threads;
            return { ort: ort as unknown as OrtApi, providers: [["wasm"]] };
        });
        port1.start();
        return port1 as OnnxPort;
    });
}
