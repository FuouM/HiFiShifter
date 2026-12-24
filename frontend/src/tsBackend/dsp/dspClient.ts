/** The main-thread side of the DSP Worker: mixes as promises, sources sent only when new. */

import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { DspError, mixdownRequest, type Mixdown, type MixdownOptions } from "./dspModule.ts";
import type { DspPort, DspReply, DspSource, MixdownCall } from "./dspProtocol.ts";

/** A source to mix with: `read` runs only when the Worker needs the audio. */
export interface SourceRef {
    id: string;
    version: string;
    read(): Promise<Pick<DspSource, "file" | "pcm">>;
}

interface Waiting {
    resolve(result: Mixdown): void;
    reject(error: Error): void;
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

    /** `start` runs at the first mix. */
    constructor(start: () => DspPort = startDspWorker) {
        this.start = start;
    }

    /**
     * The offline mix of `tl`. `sources` names the audio of every audible clip. Other sources
     * the Worker holds are dropped: a mix never needs more memory than its own project.
     */
    mixdown(
        tl: TimelineState,
        options: MixdownOptions,
        sources: readonly SourceRef[],
    ): Promise<Mixdown> {
        // Written now: the caller may edit the timeline while the mix waits.
        const request = mixdownRequest(tl, options);
        // One at a time, so `held` is what the Worker holds when the next call is made.
        const result = this.last.then(() => this.run(request, sources));
        this.last = result.catch(() => {});
        return result;
    }

    private async run(request: string, sources: readonly SourceRef[]): Promise<Mixdown> {
        const wanted = new Map(sources.map((s) => [s.id, s]));
        const drop = [...this.held.keys()].filter((id) => !wanted.has(id));
        const missing = [...wanted.values()].filter((s) => this.held.get(s.id) !== s.version);
        const sent = await Promise.all(
            missing.map(async ({ id, version, read }) => ({ id, version, ...(await read()) })),
        );
        const call: MixdownCall = { call: this.nextCall++, request, sources: sent, drop };
        try {
            const result = await this.send(call);
            for (const id of drop) this.held.delete(id);
            for (const { id, version } of sent) this.held.set(id, version);
            return result;
        } catch (e) {
            // Which of the new sources arrived is unknown: send them again next time.
            for (const id of [...drop, ...missing.map((s) => s.id)]) this.held.delete(id);
            throw e;
        }
    }

    private send(call: MixdownCall): Promise<Mixdown> {
        if (this.port === null) {
            this.port = this.start();
            this.port.addEventListener("message", (event) => this.receive(event.data));
        }
        const port = this.port;
        return new Promise((resolve, reject) => {
            this.waiting.set(call.call, { resolve, reject });
            // The bytes are copied, not moved: the file system may own them.
            port.postMessage(call, []);
        });
    }

    private receive(reply: DspReply): void {
        const waiting = this.waiting.get(reply.call);
        if (waiting === undefined) return;
        this.waiting.delete(reply.call);
        if (reply.ok) {
            waiting.resolve(reply.result);
            return;
        }
        if (reply.reset) this.held.clear();
        waiting.reject(new DspError(reply.error));
    }
}
