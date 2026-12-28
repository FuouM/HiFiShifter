/** The main-thread side of the ONNX Worker: loads a model at its first run. */

import { DspError } from "./dspModule.ts";
import { MODEL_NAMES, type HostModel, type ModelName, type ModelOutput } from "./models.ts";
import type { ModelRequest, ModelRunner } from "./models.ts";
import type { OnnxCall, OnnxPort, OnnxReply } from "./onnxProtocol.ts";

/** A model of the host. `docs/models.md` tells where the app gets them. */
export interface ModelFile extends Omit<HostModel, "name"> {
    read(): Promise<Uint8Array>;
}

/** Finds a model, or `null` when there is none. */
export type ModelSource = (name: ModelName) => Promise<ModelFile | null>;

interface Waiting {
    model: ModelName;
    resolve(output: ModelOutput): void;
    reject(error: Error): void;
}

/** A Worker that answers `serveOnnx` (`onnxWorker.ts`). */
export function startOnnxWorker(): OnnxPort {
    return new Worker(new URL("./onnxWorker.ts", import.meta.url), { type: "module" });
}

export class OnnxClient implements ModelRunner {
    private readonly source: ModelSource;
    private readonly start: () => OnnxPort;
    private port: OnnxPort | null = null;
    private readonly waiting = new Map<number, Waiting>();
    /** Models the Worker has, or is getting. */
    private readonly sent = new Set<ModelName>();
    private files: Promise<Map<ModelName, ModelFile>> | null = null;
    private nextCall = 1;
    private last: Promise<unknown> = Promise.resolve();

    /** `start` runs at the first model run, and again after the Worker broke. */
    constructor(source: ModelSource, start: () => OnnxPort = startOnnxWorker) {
        this.source = source;
        this.start = start;
    }

    async available(): Promise<HostModel[]> {
        const files = await this.find();
        return [...files].map(([name, { identity, config }]) => ({ name, identity, config }));
    }

    run(request: ModelRequest): Promise<ModelOutput> {
        // One at a time: the bytes of a model go out before a second run of it.
        const result = this.last.then(() => this.send(request));
        this.last = result.catch(() => {});
        return result;
    }

    private find(): Promise<Map<ModelName, ModelFile>> {
        return (this.files ??= (async () => {
            const found = new Map<ModelName, ModelFile>();
            for (const name of MODEL_NAMES) {
                const file = await this.source(name);
                if (file !== null) found.set(name, file);
            }
            return found;
        })());
    }

    private async send(request: ModelRequest): Promise<ModelOutput> {
        const { model } = request;
        const call: OnnxCall = { call: this.nextCall++, request };
        if (!this.sent.has(model)) {
            const file = (await this.find()).get(model);
            if (file === undefined) throw unavailable(model, "there is no model file");
            call.bytes = await file.read().catch((e: Error) => {
                throw unavailable(model, e.message);
            });
        }
        const port = (this.port ??= this.connect());
        this.sent.add(model);
        return new Promise((resolve, reject) => {
            this.waiting.set(call.call, { model, resolve, reject });
            port.postMessage(
                call,
                request.inputs.map((i) => i.data.buffer as ArrayBuffer),
            );
        });
    }

    private connect(): OnnxPort {
        const port = this.start();
        port.addEventListener("message", (event) => this.receive(event.data as OnnxReply));
        port.addEventListener("error", (event) => {
            if (this.port !== port) return;
            port.terminate?.();
            this.port = null;
            this.sent.clear();
            const failed = [...this.waiting.values()];
            this.waiting.clear();
            for (const { model, reject } of failed)
                reject(unavailable(model, event.message || "the ONNX Worker failed"));
        });
        return port;
    }

    private receive(reply: OnnxReply): void {
        const waiting = this.waiting.get(reply.call);
        if (waiting === undefined) return;
        this.waiting.delete(reply.call);
        if (reply.ok) {
            waiting.resolve(reply.output);
            return;
        }
        if (!reply.loaded) this.sent.delete(waiting.model);
        waiting.reject(unavailable(waiting.model, reply.error));
    }
}

/** "unavailable" is what the kernel says as well; playback then goes on without the pitch edit. */
const unavailable = (model: ModelName, why: string): DspError =>
    new DspError(`the model ${model} is unavailable: ${why}`);
