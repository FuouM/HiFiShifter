/**
 * The main-thread side of the DSP Worker: mixes and exports as promises, sources sent only when
 * new.
 */

import type { OutputSpec, TimelineState } from "../serde/kernelSchema.gen.ts";
import {
    DspError,
    mixdownRequest,
    outputJson,
    type Analysis,
    type Mixdown,
    type MixdownOptions,
} from "./dspModule.ts";
import type { DspCall, DspPort, DspProgress, DspReply, DspSource, DspWork } from "./dspProtocol.ts";
import type { ModelOutput, ModelRequest, ModelRunner } from "./models.ts";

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
/** `models`: the work may need model runs, so its progress must leave room for them. */
interface RunControl extends ExportControl {
    models?: boolean;
}

/** `ErrorCode::ExportCancelled`. */
export const EXPORT_CANCELLED = "export_cancelled";

/** Work that is done over before the result counts, and the share of the time it takes. */
const FIRST_PASS_SHARE = 0.1;
const MODEL_SHARE = 0.8;

type Success = Extract<DspReply, { ok: true }>;
interface Waiting {
    resolve(reply: Success): void;
    reject(error: Error): void;
    onProgress(fraction: number): void;
}

/** A Worker that answers `serveDsp` (`dspWorker.ts`). */
export function startDspWorker(): DspPort {
    return new Worker(new URL("./dspWorker.ts", import.meta.url), { type: "module" });
}

export class DspClient {
    private readonly start: () => DspPort;
    private readonly models: ModelRunner | null;
    /** Whether the module knows the models. */
    private enabled = false;
    private port: DspPort | null = null;
    private readonly waiting = new Map<number, Waiting>();
    /** What the Worker holds: source id -> version. */
    private readonly held = new Map<string, string>();
    private nextCall = 1;
    private last: Promise<unknown> = Promise.resolve();

    /**
     * `start` runs at the first call, and again after a cancelled one. Without `models` there is
     * no pitch analysis, and no NSF-HiFiGAN in a mix.
     */
    constructor(start: () => DspPort = startDspWorker, models: ModelRunner | null = null) {
        this.start = start;
        this.models = models;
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

    /** The pitch and level of the whole of `source`, one value per `framePeriodMs`. */
    async analyze(
        source: SourceRef,
        framePeriodMs: number,
        control: CallControl = {},
    ): Promise<Analysis> {
        const work = { analyze: { id: source.id, framePeriodMs } };
        const reply = await this.enqueue(work, [source], control);
        return (reply as Extract<Success, { analysis: Analysis }>).analysis;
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
        const models = this.models !== null && maySing(tl);
        const reply = await this.enqueue(work, sources, { ...control, models });
        return (reply as Extract<Success, { file: Uint8Array }>).file;
    }

    /** `work` is text by now: the caller may edit the timeline while the call waits. */
    private enqueue(
        work: DspWork,
        sources: readonly SourceRef[],
        control: RunControl = {},
    ): Promise<Success> {
        // One at a time, so `held` is what the Worker holds when the next call is made.
        const result = this.last.then(() => this.run(work, sources, control));
        this.last = result.catch(() => {});
        return result;
    }

    private async run(
        work: DspWork,
        sources: readonly SourceRef[],
        control: RunControl,
    ): Promise<Success> {
        throwIfCancelled(control);
        const wanted = new Map(sources.map((s) => [s.id, s]));
        const drop = [...this.held.keys()].filter(
            (id) => !wanted.has(id) && !control.keep?.has(id),
        );
        const missing = [...wanted.values()].filter((s) => this.held.get(s.id) !== s.version);
        const sent = await Promise.all(
            missing.map(async ({ id, version, read }) => ({ id, version, ...(await read()) })),
        );
        const models = this.models !== null && !this.enabled ? await this.models.available() : [];
        throwIfCancelled(control);

        const progress = progressOverPasses(control.models ?? false, control.onProgress);
        let reply: Success;
        try {
            reply = await this.pass({ work, sources: sent, drop, models }, control, progress.pass);
            for (const id of drop) this.held.delete(id);
            for (const { id, version } of sent) this.held.set(id, version);
            this.enabled = true;
        } catch (e) {
            // Which of the new sources arrived is unknown: send them again next time.
            for (const id of [...drop, ...missing.map((s) => s.id)]) this.held.delete(id);
            throw e;
        }
        while ("requests" in reply) {
            const outputs = await this.runModels(reply.requests, control, progress.models);
            reply = await this.pass(
                { work, sources: [], drop: [], outputs },
                control,
                progress.pass,
            );
        }
        return reply;
    }

    private async runModels(
        requests: readonly ModelRequest[],
        control: CallControl,
        onProgress: (fraction: number) => void,
    ): Promise<ModelOutput[]> {
        const outputs: ModelOutput[] = [];
        for (const request of requests) {
            throwIfCancelled(control);
            outputs.push(await this.models!.run(request));
            onProgress(outputs.length / requests.length);
        }
        throwIfCancelled(control);
        return outputs;
    }

    private async pass(
        body: Omit<DspCall, "call">,
        { signal }: CallControl,
        onProgress: (fraction: number) => void,
    ): Promise<Success> {
        const call: DspCall = { call: this.nextCall++, ...body };
        const cancel = () => this.stop(call.call);
        signal?.addEventListener("abort", cancel);
        try {
            return await this.send(call, onProgress);
        } finally {
            signal?.removeEventListener("abort", cancel);
        }
    }

    private send(call: DspCall, onProgress: (fraction: number) => void): Promise<Success> {
        if (this.port === null) {
            this.port = this.start();
            this.port.addEventListener("message", (event) => this.receive(event.data));
        }
        const port = this.port;
        return new Promise((resolve, reject) => {
            this.waiting.set(call.call, { resolve, reject, onProgress });
            // The bytes of a source are copied, not moved: the file system may own them.
            port.postMessage(call, call.outputs?.map((o) => o.data.buffer as ArrayBuffer) ?? []);
        });
    }

    /** The module can't be interrupted, so its Worker goes; the next call starts another. */
    private stop(call: number): void {
        const waiting = this.waiting.get(call);
        if (waiting === undefined) return;
        this.waiting.delete(call);
        this.port?.terminate?.();
        this.port = null;
        this.forget();
        waiting.reject(new DspError(EXPORT_CANCELLED));
    }

    /** The module is a new one: it holds nothing. */
    private forget(): void {
        this.held.clear();
        this.enabled = false;
    }

    private receive(message: DspReply | DspProgress): void {
        const waiting = this.waiting.get(message.call);
        if (waiting === undefined) return;
        if ("progress" in message) {
            waiting.onProgress(message.progress);
            return;
        }
        this.waiting.delete(message.call);
        if (message.ok) {
            waiting.resolve(message);
            return;
        }
        if (message.reset) this.forget();
        waiting.reject(new DspError(message.error));
    }
}

function throwIfCancelled({ signal }: CallControl): void {
    if (signal?.aborted) throw new DspError(EXPORT_CANCELLED);
}

/** Whether NSF-HiFiGAN may be part of the mix. */
const maySing = (tl: TimelineState): boolean =>
    tl.tracks.some(
        (t) =>
            t.compose_enabled &&
            (t.pitch_analysis_algo === "NsfHifiganOnnx" || t.pitch_analysis_algo === "Unknown"),
    );

/**
 * One rising progress for work that may need several passes. Whether it does shows only after
 * the first: that one gets a small share then, since the model runs take most of the time.
 */
function progressOverPasses(
    withModels: boolean,
    report: (fraction: number) => void = () => {},
): { pass(fraction: number): void; models(fraction: number): void } {
    let from = 0;
    let share = withModels ? FIRST_PASS_SHARE : 1;
    let highest = 0;
    const raise = (fraction: number) => {
        if (fraction <= highest) return;
        highest = fraction;
        report(fraction);
    };
    return {
        pass: (fraction) => raise(from + share * fraction),
        models: (fraction) => {
            raise(FIRST_PASS_SHARE + MODEL_SHARE * fraction);
            from = FIRST_PASS_SHARE + MODEL_SHARE;
            share = 1 - from;
        },
    };
}
