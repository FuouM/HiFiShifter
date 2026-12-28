/**
 * Renders stems on the DSP Worker, one at a time and nearest to the playhead first, and keeps
 * them while they fit in memory.
 */

import type { DspClient } from "../dsp/dspClient.ts";
import { EXPORT_CANCELLED } from "../dsp/dspClient.ts";
import { sourceRefs } from "../dsp/dspHost.ts";
import type { MixdownOptions } from "../dsp/dspModule.ts";
import { PathOps, type HostFs } from "../kernel/host.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import type { Stem } from "./blockMixer.ts";
import { stemScene, type PlannedClip, type StemPlan } from "./stemPlan.ts";

export interface StemCacheOptions {
    fs: HostFs;
    /** A Worker of its own: a long stem must not hold up an export, nor the other way round. */
    client: DspClient;
    /** Gets one line for a clip that plays without its edits, or not at all. */
    log(line: string): void;
    maxBytes?: number;
}

/** What to render: the plan and the timeline it was made from. */
export interface StemRequest {
    plan: StemPlan;
    timeline: TimelineState;
    stretch: MixdownOptions["stretch"];
    hifiganMelStretch: boolean;
}

const DEFAULT_MAX_BYTES = 768 * 1024 * 1024;
/** A render of a clip that was edited since is stopped only when it takes longer than this. */
const STALE_RENDER_MS = 400;
const SILENCE: Stem = new Float32Array();

export class StemCache {
    readonly stems = new Map<string, Stem>();
    private readonly options: StemCacheOptions;
    private readonly maxBytes: number;
    private bytes = 0;
    private running: { stem: string; abort: AbortController; startedMs: number } | null = null;

    constructor(options: StemCacheOptions) {
        this.options = options;
        this.maxBytes = options.maxBytes ?? DEFAULT_MAX_BYTES;
    }

    /** Forgets the stems that could not be rendered, so that they are tried again. */
    retryFailed(): void {
        for (const [key, stem] of this.stems) if (stem === SILENCE) this.stems.delete(key);
    }

    /** Stops a long render that `plan` does not need any more. */
    dropStale(plan: StemPlan): void {
        const run = this.running;
        if (run === null || plan.clips.some((c) => c.stem === run.stem)) return;
        if (performance.now() - run.startedMs > STALE_RENDER_MS) run.abort.abort();
    }

    /**
     * Renders the first of `wanted` (most urgent first) that is missing. Resolves to whether it
     * did: false when nothing is missing, one is being rendered, or the memory is full of wanted
     * stems. With `evictWanted` the least urgent of those make room.
     */
    async renderNext(
        request: StemRequest,
        wanted: readonly PlannedClip[],
        evictWanted: boolean,
    ): Promise<boolean> {
        if (this.running !== null) return false;
        const missing = wanted.filter((c) => !this.stems.has(c.stem));
        const [next] = missing;
        if (next === undefined || !this.makeRoom(next, wanted, evictWanted)) return false;
        const abort = new AbortController();
        this.running = { stem: next.stem, abort, startedMs: performance.now() };
        try {
            const keep = new Set<string>();
            for (const { clipId } of missing) {
                const path = request.timeline.clips.find((c) => c.id === clipId)?.source_path;
                if (path) keep.add(path);
            }
            const stem = await this.render(request, next, { signal: abort.signal, keep });
            this.stems.set(next.stem, stem);
            this.bytes += stem.byteLength;
        } catch (e) {
            const message = e instanceof Error ? e.message : String(e);
            if (message !== EXPORT_CANCELLED) {
                this.options.log(`clip ${next.clipId} can't be played: ${message}`);
                this.stems.set(next.stem, SILENCE);
            }
        } finally {
            this.running = null;
        }
        return true;
    }

    private async render(
        { timeline, plan, stretch, hifiganMelStretch }: StemRequest,
        planned: PlannedClip,
        control: { signal: AbortSignal; keep: ReadonlySet<string> },
    ): Promise<Stem> {
        const { fs, client, log } = this.options;
        const { scene, clip } = stemScene(timeline, planned.clipId);
        const sources = await sourceRefs(fs, new PathOps(fs.flavor), [clip]);
        // As the app: a clip without its file is silent.
        if (sources.some((s) => s.version === "missing")) return SILENCE;
        const note = (why: string) => log(`clip ${clip.id} plays ${why}`);
        const mix = (applyPitchEdit: boolean) =>
            client.mixdown(
                scene,
                {
                    sampleRate: plan.sampleRate,
                    startSec: planned.startSec,
                    endSec: planned.startSec + clip.length_sec,
                    // Better heard with the other algorithm than not at all.
                    stretch: stretch === "soundtouch" ? "signalsmith" : stretch,
                    hifiganMelStretch,
                    applyPitchEdit,
                    midiPreview: true,
                },
                sources,
                control,
            );
        if (stretch === "soundtouch" && clip.playback_rate !== 1)
            note("with Signalsmith instead of SoundTouch");
        try {
            const { samples, unpitchedClips } = await mix(true);
            if (unpitchedClips > 0) note("without its pitch edit: the pitch is not analysed yet");
            return samples;
        } catch (e) {
            if (!(e instanceof Error) || !e.message.includes("unavailable")) throw e;
            note("without its pitch edit: its vocoder is not available");
            return (await mix(false)).samples;
        }
    }

    /** Evicts stems until `next` fits: first those nobody wants, oldest first. */
    private makeRoom(
        next: PlannedClip,
        wanted: readonly PlannedClip[],
        evictWanted: boolean,
    ): boolean {
        const size = next.frames * 2 * Float32Array.BYTES_PER_ELEMENT;
        const needed = new Set(wanted.map((c) => c.stem));
        const candidates = [...this.stems.keys()].filter((key) => !needed.has(key));
        if (evictWanted) {
            const nearer = new Set(wanted.slice(0, wanted.indexOf(next)).map((c) => c.stem));
            candidates.push(...[...needed].filter((key) => !nearer.has(key)).reverse());
        }
        for (const key of candidates) {
            if (this.bytes + size <= this.maxBytes) return true;
            this.bytes -= this.stems.get(key)?.byteLength ?? 0;
            this.stems.delete(key);
        }
        // What is heard next is rendered even when the limit is too small for it.
        return evictWanted || this.bytes + size <= this.maxBytes || this.bytes === 0;
    }
}
