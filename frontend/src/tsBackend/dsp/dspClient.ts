/**
 * The main-thread side of the DSP Worker: mixes and exports as promises, sources sent only when
 * new.
 */

import type { OutputSpec, TimelineState } from "../serde/kernelSchema.gen.ts";
import {
    DspError,
    mixdownRequest,
    outputJson,
    type Mixdown,
    type MixdownOptions,
} from "./dspModule.ts";
import type { DspPort, DspProgress, DspReply, DspSource, MixdownCall } from "./dspProtocol.ts";

/** A source to mix with: `read` runs only when the Worker needs the audio. */
export interface SourceRef {
    id: string;
    version: string;
    read(): Promise<Pick<DspSource, "file" | "pcm">>;
}

export interface CallControl {
    /** Aborting stops the call, also in the middle; it rejects with `export_cancelled`. */
    signal?: AbortSignal;
    /** Sources to leave in the Worker, for a later call, if it holds them. */
    keep?: ReadonlySet<string>;
}

export interface ExportControl extends CallControl {
    onProgress?(fraction: number): void;
}

/** `ErrorCode::ExportCancelled`. */
export const EXPORT_CANCELLED = "export_cancelled";

type Success = Extract<DspReply, { ok: true }>;
interface Waiting {
    resolve(reply: Success): void;
    reject(error: Error): void;
    onProgress?(fraction: number): void;
}

/** A Worker that answers `serveDsp` (`dspWorker.ts`). */
export function startDspWorker(): DspPort {
    return new Worker(new URL("./dspWorker.ts", import.meta.url), { type: "module" });
}

export class DspClient {
    private readonly start: () => DspPort;
    private port: DspPort | null = null;
    private readonly waiting = new Map<number, Waiting>();
    /** What the Worker holds: source id -> version. */
    private readonly held = new Map<string, string>();
    private nextCall = 1;
    private last: Promise<unknown> = Promise.resolve();

    /** `start` runs at the first mix, and again after a cancelled export. */
    constructor(start: () => DspPort = startDspWorker) {
        this.start = start;
    }

    /**
     * The offline mix of `tl`. `sources` names the audio of every audible clip. Other sources
     * the Worker holds are dropped, unless `control.keep` names them: a mix never needs more
     * memory than its own project.
     */
    async mixdown(
        tl: TimelineState,
        options: MixdownOptions,
        sources: readonly SourceRef[],
        control: CallControl = {},
    ): Promise<Mixdown> {
        const work = { request: mixdownRequest(tl, options) };
        const reply = await this.enqueue(work, sources, control);
        return (reply as Extract<Success, { mix: Mixdown }>).mix;
    }

    /** As `mixdown`, but the mix as an audio file in the format of `output`. */
    async exportFile(
        tl: TimelineState,
        options: MixdownOptions,
        output: OutputSpec,
        sources: readonly SourceRef[],
        control: ExportControl = {},
    ): Promise<Uint8Array> {
        const work = { request: mixdownRequest(tl, options), output: outputJson(output) };
        const reply = await this.enqueue(work, sources, control);
        return (reply as Extract<Success, { file: Uint8Array }>).file;
    }

    /** `work` is text by now: the caller may edit the timeline while the call waits. */
    private enqueue(
        work: Pick<MixdownCall, "request" | "output">,
        sources: readonly SourceRef[],
        control: ExportControl = {},
    ): Promise<Success> {
        // One at a time, so `held` is what the Worker holds when the next call is made.
        const result = this.last.then(() => this.run(work, sources, control));
        this.last = result.catch(() => {});
        return result;
    }

    private async run(
        work: Pick<MixdownCall, "request" | "output">,
        sources: readonly SourceRef[],
        control: ExportControl,
    ): Promise<Success> {
        const throwIfCancelled = () => {
            if (control.signal?.aborted) throw new DspError(EXPORT_CANCELLED);
        };
        throwIfCancelled();
        const wanted = new Map(sources.map((s) => [s.id, s]));
        const drop = [...this.held.keys()].filter(
            (id) => !wanted.has(id) && !control.keep?.has(id),
        );
        const missing = [...wanted.values()].filter((s) => this.held.get(s.id) !== s.version);
        const sent = await Promise.all(
            missing.map(async ({ id, version, read }) => ({ id, version, ...(await read()) })),
        );
        throwIfCancelled();
        const call: MixdownCall = { call: this.nextCall++, ...work, sources: sent, drop };
        const cancel = () => this.stop(call.call);
        control.signal?.addEventListener("abort", cancel);
        try {
            const reply = await this.send(call, control);
            for (const id of drop) this.held.delete(id);
            for (const { id, version } of sent) this.held.set(id, version);
            return reply;
        } catch (e) {
            // Which of the new sources arrived is unknown: send them again next time.
            for (const id of [...drop, ...missing.map((s) => s.id)]) this.held.delete(id);
            throw e;
        } finally {
            control.signal?.removeEventListener("abort", cancel);
        }
    }

    private send(call: MixdownCall, { onProgress }: ExportControl): Promise<Success> {
        if (this.port === null) {
            this.port = this.start();
            this.port.addEventListener("message", (event) => this.receive(event.data));
        }
        const port = this.port;
        return new Promise((resolve, reject) => {
            this.waiting.set(call.call, { resolve, reject, onProgress });
            // The bytes are copied, not moved: the file system may own them.
            port.postMessage(call, []);
        });
    }

    /** The module can't be interrupted, so its Worker goes; the next call starts another. */
    private stop(call: number): void {
        const waiting = this.waiting.get(call);
        if (waiting === undefined) return;
        this.waiting.delete(call);
        this.port?.terminate?.();
        this.port = null;
        this.held.clear();
        waiting.reject(new DspError(EXPORT_CANCELLED));
    }

    private receive(message: DspReply | DspProgress): void {
        const waiting = this.waiting.get(message.call);
        if (waiting === undefined) return;
        if ("progress" in message) {
            waiting.onProgress?.(message.progress);
            return;
        }
        this.waiting.delete(message.call);
        if (message.ok) {
            waiting.resolve(message);
            return;
        }
        if (message.reset) this.held.clear();
        waiting.reject(new DspError(message.error));
    }
}
