/** Messages between `DspClient` and the DSP Worker (`dspWorker.ts`). */

import type { DspModule, Mixdown } from "./dspModule.ts";

/** One source of a mix, as its file or as samples the host decoded. */
export interface DspSource {
    id: string;
    /** Same id, other version: the audio changed. */
    version: string;
    file?: { bytes: Uint8Array; extension: string };
    pcm?: { sampleRate: number; channels: number; samples: Float32Array };
}

export interface MixdownCall {
    call: number;
    /** `MixdownRequest` of the wasm crate as JSON. */
    request: string;
    /** Set for an export: the format of the file (`OutputSpec` as JSON). */
    output?: string;
    /** Sources the Worker does not hold yet, or holds in another version. */
    sources: DspSource[];
    /** Stored sources to drop first. */
    drop: string[];
}

/** Sent any number of times before the reply of an export. */
export interface DspProgress {
    call: number;
    progress: number;
}

export type DspReply =
    | { call: number; ok: true; mix: Mixdown }
    | { call: number; ok: true; file: Uint8Array }
    /** `reset`: the module broke and was replaced, so it holds no sources any more. */
    | { call: number; ok: false; error: string; reset: boolean };

/** The part of a `Worker` or `MessagePort` the two sides use. */
export interface DspPort {
    postMessage(message: unknown, transfer: Transferable[]): void;
    addEventListener(type: "message", listener: (event: MessageEvent) => void): void;
    /** Stops a Worker in the middle of a call. */
    terminate?(): void;
}

/** Answers `MixdownCall`s on `port` with a module from `load`, one after the other. */
export function serveDsp(port: DspPort, load: () => Promise<DspModule>): void {
    let module: Promise<DspModule> | null = null;
    let last: Promise<void> = Promise.resolve();

    const answer = async (message: MixdownCall): Promise<void> => {
        const { call } = message;
        try {
            const dsp = await (module ??= load());
            for (const id of message.drop) dsp.removeSource(id);
            for (const { id, file, pcm } of message.sources) {
                if (file !== undefined) dsp.setSourceFile(id, file.bytes, file.extension);
                else if (pcm !== undefined) dsp.setSource(id, pcm);
            }
            if (message.output === undefined) {
                const mix = dsp.mixdownJson(message.request);
                const reply: DspReply = { call, ok: true, mix };
                port.postMessage(reply, [mix.samples.buffer]);
                return;
            }
            const file = dsp.exportJson(message.request, message.output, (progress) =>
                port.postMessage({ call, progress } satisfies DspProgress, []),
            );
            const reply: DspReply = { call, ok: true, file };
            port.postMessage(reply, [file.buffer]);
        } catch (e) {
            // A DSP error leaves the module usable. After a trap or an exit its memory can't be
            // trusted, and a failed load must be tried again.
            const reset = !(e instanceof Error && e.name === "DspError");
            if (reset) module = null;
            const error = e instanceof Error ? e.message : String(e);
            const reply: DspReply = { call, ok: false, error, reset };
            port.postMessage(reply, []);
        }
    };
    port.addEventListener("message", (event) => {
        const message = event.data as MixdownCall;
        last = last.then(() => answer(message));
    });
}
