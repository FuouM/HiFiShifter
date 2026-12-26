/** Messages between `OnnxClient` and the ONNX Worker (`onnxWorker.ts`). */

import type { ModelName, ModelOutput, ModelRequest } from "./models.ts";

export interface OnnxCall {
    call: number;
    request: ModelRequest;
    /** The model file, with the first run of the model. */
    bytes?: Uint8Array;
}

export type OnnxReply =
    | { call: number; ok: true; output: ModelOutput }
    /** `loaded`: the model itself is usable, the run failed. */
    | { call: number; ok: false; error: string; loaded: boolean };

/** The part of a `Worker` or `MessagePort` the two sides use. */
export interface OnnxPort {
    postMessage(message: unknown, transfer: Transferable[]): void;
    addEventListener(type: "message", listener: (event: MessageEvent) => void): void;
    /** A Worker whose script fails to load or throws. */
    addEventListener(type: "error", listener: (event: ErrorEvent) => void): void;
    terminate?(): void;
}

/** The part of onnxruntime-web that is used. */
export interface OrtApi {
    InferenceSession: { create(bytes: Uint8Array, options: object): Promise<OrtSession> };
    Tensor: new (type: "float32", data: Float32Array, dims: number[]) => OrtTensor;
}
interface OrtTensor {
    readonly dims: readonly number[];
    getData(): Promise<unknown>;
    dispose(): void;
}
interface OrtSession {
    readonly outputNames: readonly string[];
    run(feeds: Record<string, OrtTensor>): Promise<Record<string, OrtTensor>>;
}

/** The runtime, and the execution provider lists to try, best first. */
export interface OrtSetup {
    ort: OrtApi;
    providers: readonly (readonly string[])[];
}

/** Answers `OnnxCall`s on `port`, one after the other. */
export function serveOnnx(port: OnnxPort, setup: () => Promise<OrtSetup>): void {
    const sessions = new Map<ModelName, Promise<OrtSession>>();
    let runtime: Promise<OrtSetup> | null = null;
    let last: Promise<void> = Promise.resolve();

    const run = async ({ request, bytes }: OnnxCall): Promise<ModelOutput> => {
        const { ort, providers } = await (runtime ??= setup());
        if (bytes !== undefined) sessions.set(request.model, create(ort, providers, bytes));
        const session = await sessions.get(request.model);
        if (session === undefined) throw new Error("the model is not loaded");
        const feeds: Record<string, OrtTensor> = {};
        for (const { name, dims, data } of request.inputs)
            feeds[name] = new ort.Tensor("float32", data, dims);
        const outputs = await session.run(feeds);
        const output = outputs[session.outputNames[0]];
        // A copy: the tensor may view the memory of the runtime.
        const data = new Float32Array((await output.getData()) as Float32Array);
        const dims = [...output.dims];
        for (const tensor of [...Object.values(outputs), ...Object.values(feeds)]) tensor.dispose();
        return { dims, data };
    };
    const answer = async (message: OnnxCall): Promise<void> => {
        const { call, request } = message;
        try {
            const output = await run(message);
            port.postMessage({ call, ok: true, output } satisfies OnnxReply, [
                output.data.buffer as ArrayBuffer,
            ]);
        } catch (e) {
            const loaded = await (sessions.get(request.model)?.then(
                () => true,
                () => false,
            ) ?? false);
            if (!loaded) sessions.delete(request.model);
            const error = e instanceof Error ? e.message : String(e);
            port.postMessage({ call, ok: false, error, loaded } satisfies OnnxReply, []);
        }
    };
    port.addEventListener("message", (event) => {
        const message = event.data as OnnxCall;
        last = last.then(() => answer(message));
    });
}

async function create(
    ort: OrtApi,
    providers: OrtSetup["providers"],
    bytes: Uint8Array,
): Promise<OrtSession> {
    let failure: unknown = new Error("there is no execution provider");
    for (const executionProviders of providers) {
        try {
            return await ort.InferenceSession.create(bytes, {
                executionProviders,
                graphOptimizationLevel: "all",
            });
        } catch (e) {
            failure = e;
        }
    }
    throw failure;
}
