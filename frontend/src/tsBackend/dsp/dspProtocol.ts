/** Messages between `DspClient` and the DSP Worker (`dspWorker.ts`). */

import type { Analysis, DspModule, Mixdown } from "./dspModule.ts";
import type { HostModel, ModelOutput, ModelRequest } from "./models.ts";

/** One source of a mix, as its file or as samples the host decoded. */
export interface DspSource {
    id: string;
    /** Same id, other version: the audio changed. */
    version: string;
    file?: { bytes: Uint8Array; extension: string };
    pcm?: { sampleRate: number; channels: number; samples: Float32Array };
}

export type DspWork =
    | {
          /** `MixdownRequest` of the wasm crate as JSON. */
          request: string;
          /** Set for an export: the format of the file (`OutputSpec` as JSON). */
          output?: string;
      }
    | { analyze: { id: string; framePeriodMs: number } };

export interface DspCall {
    call: number;
    work: DspWork;
    /** Sources the Worker does not hold yet, or holds in another version. */
    sources: DspSource[];
    /** Stored sources to drop first. */
    drop: string[];
    /** Models the host runs, for a module that does not know them yet. */
    models?: HostModel[];
    /** The same work again, now with the outputs of the model runs it asked for. */
    outputs?: ModelOutput[];
}

/** Sent any number of times before the reply of an export. */
export interface DspProgress {
    call: number;
    progress: number;
}

export type DspReply =
    | { call: number; ok: true; mix: Mixdown }
    | { call: number; ok: true; file: Uint8Array }
    | { call: number; ok: true; analysis: Analysis }
    /** No result yet: the work needs these model runs, and then has to be sent again. */
    | { call: number; ok: true; requests: ModelRequest[] }
    /** `reset`: the module broke and was replaced, so it holds no sources any more. */
    | { call: number; ok: false; error: string; reset: boolean };

/** The part of a `Worker` or `MessagePort` the two sides use. */
export interface DspPort {
    postMessage(message: unknown, transfer: Transferable[]): void;
    addEventListener(type: "message", listener: (event: MessageEvent) => void): void;
    /** Stops a Worker in the middle of a call. */
    terminate?(): void;
}

/** Answers `DspCall`s on `port` with a module from `load`, one after the other. */
export function serveDsp(port: DspPort, load: () => Promise<DspModule>): void {
    let module: Promise<DspModule> | null = null;
    let last: Promise<void> = Promise.resolve();

    const answer = async (message: DspCall): Promise<void> => {
        const { call } = message;
        const send = (reply: DspReply, transfer: ArrayBufferLike[]) =>
            port.postMessage(reply, transfer as ArrayBuffer[]);
        let dsp: DspModule | null = null;
        try {
            dsp = await (module ??= load());
            for (const model of message.models ?? []) dsp.enableModel(model);
            for (const id of message.drop) dsp.removeSource(id);
            for (const { id, file, pcm } of message.sources) {
                if (file !== undefined) dsp.setSourceFile(id, file.bytes, file.extension);
                else if (pcm !== undefined) dsp.setSource(id, pcm);
            }
            // A call given up between two passes left its requests behind.
            if (message.outputs === undefined) dsp.resetModels();
            else dsp.supplyModelOutputs(message.outputs);
            const [reply, transfer] = work(dsp, message, port);
            const requests = dsp.modelRequests();
            if (requests.length > 0) {
                const inputs = requests.flatMap((r) => r.inputs.map((i) => i.data.buffer));
                send({ call, ok: true, requests }, inputs);
                return;
            }
            dsp.resetModels();
            send(reply, transfer);
        } catch (e) {
            // A DSP error leaves the module usable. After a trap or an exit its memory can't be
            // trusted, and a failed load must be tried again.
            const reset = !(e instanceof Error && e.name === "DspError");
            if (reset) module = null;
            else dsp?.resetModels();
            const error = e instanceof Error ? e.message : String(e);
            send({ call, ok: false, error, reset }, []);
        }
    };
    port.addEventListener("message", (event) => {
        const message = event.data as DspCall;
        last = last.then(() => answer(message));
    });
}

function work(
    dsp: DspModule,
    { call, work }: DspCall,
    port: DspPort,
): [DspReply, ArrayBufferLike[]] {
    if ("analyze" in work) {
        const analysis = dsp.analyze(work.analyze.id, work.analyze.framePeriodMs);
        return [{ call, ok: true, analysis }, [analysis.level.buffer, analysis.midi.buffer]];
    }
    if (work.output === undefined) {
        const mix = dsp.mixdownJson(work.request);
        return [{ call, ok: true, mix }, [mix.samples.buffer]];
    }
    const file = dsp.exportJson(work.request, work.output, (progress) =>
        port.postMessage({ call, progress } satisfies DspProgress, []),
    );
    return [{ call, ok: true, file }, [file.buffer]];
}
