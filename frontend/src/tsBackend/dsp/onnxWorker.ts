/**
 * The ONNX Worker: onnxruntime-web off the main thread, on WebGPU where the browser has it and
 * else on wasm. It is not the DSP Worker: that one is terminated to cancel a call, and would
 * take the loaded models with it.
 */

import wasmUrl from "onnxruntime-web/ort-wasm-simd-threaded.asyncify.wasm?url";
import { serveOnnx, type OnnxPort, type OrtApi } from "./onnxProtocol.ts";

interface Gpu {
    requestAdapter(): Promise<object | null>;
}

serveOnnx(self as unknown as OnnxPort, async () => {
    const ort = await import("onnxruntime-web/webgpu");
    ort.env.wasm.wasmPaths = { wasm: wasmUrl };
    const { gpu } = navigator as { gpu?: Gpu };
    const adapter = await gpu?.requestAdapter().catch(() => null);
    const wasm = ["wasm"];
    return {
        ort: ort as unknown as OrtApi,
        providers: adapter ? [["webgpu", "wasm"], wasm] : [wasm],
    };
});
