/**
 * Pitch analysis of the session's clips: the jobs of `pitch_analysis/clip_jobs.rs`, the cache
 * of `cache.rs`, and what `audio_engine` does about both when the timeline changes. The curves
 * come from FCPE through the DSP Worker; `kernel/pitchOrig.ts` makes the roots' lines of them.
 */

import { DEFAULT_FRAME_PERIOD_MS } from "../kernel/defaults.ts";
import { PathOps, type HostFs } from "../kernel/host.ts";
import { clipCurveFromSource, clipPitchData, clipPitchDataKey } from "../kernel/pitchCurve.ts";
import {
    clipIsAnalysisCandidate,
    clipPitchCacheKey,
    reassemblePitchOrig,
    updatePitchOrig,
    type PitchEnv,
} from "../kernel/pitchOrig.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import type { Clip, TimelineState } from "../serde/kernelSchema.gen.ts";
import type { PitchAnalysisProgress, Session, SessionHost } from "../session/session.ts";
import { EXPORT_CANCELLED, type DspClient } from "./dspClient.ts";
import { sourceRefs } from "./dspHost.ts";
import type { ModelName, ModelRunner } from "./models.ts";

export interface PitchAnalysisOptions {
    fs: HostFs;
    /** Must have the same models. */
    client: DspClient;
    models: ModelRunner;
    log(line: string): void;
    /** A root's original line changed: what sounds may be out of date. */
    onLineChanged?(): void;
}

export type PitchHooks = Pick<
    SessionHost,
    | "schedulePitchOrig"
    | "clipSourcePitch"
    | "clipPitchMidi"
    | "clipExportPitch"
    | "assembleRootPitch"
    | "pitchBackendAvailable"
    | "pitchAnalysisProgress"
    | "clearPitchAnalysis"
>;

interface Job {
    key: string;
    clip: Clip;
    root: string;
}

export class PitchAnalysis {
    private readonly options: PitchAnalysisOptions;
    private source: Session | null = null;
    private readonly models = new Set<ModelName>();

    /** Content key -> MIDI pitch per frame of the whole source; `null`: there is none. */
    private readonly curves = new Map<string, Float32Array | null>();
    private readonly running = new Map<string, Promise<Float32Array | null>>();
    /** Ends the work for a project that is gone. */
    private project = new AbortController();

    private readonly queue: Job[] = [];
    private progress: PitchAnalysisProgress | null = null;

    /** What the UI was sent: clip id -> `clipPitchDataKey`. */
    private sent = new Map<string, string>();
    private refreshing = false;

    private readonly env: PitchEnv;

    constructor(options: PitchAnalysisOptions) {
        this.options = options;
        // A getter reads the settings of the moment.
        const melStretch = () => this.source?.stretchSettings().hifiganMelStretch ?? true;
        const { models } = this;
        this.env = {
            get fcpe() {
                return models.has("fcpe");
            },
            engine: (engine) => engine === "world" || models.has(engine),
            get melStretch() {
                return melStretch();
            },
        };
    }

    /** Resolves when it is known which models there are. */
    async attach(session: Session): Promise<void> {
        this.source = session;
        for (const { name } of await this.options.models.available()) this.models.add(name);
        this.timelineChanged();
    }

    /** For every published timeline (`handle_update_timeline`). */
    timelineChanged(): void {
        if (this.refreshing) return;
        this.refreshing = true;
        // After the command that changed it, and once for all its changes.
        setTimeout(() => {
            this.refreshing = false;
            this.refresh();
        });
    }

    /** The hooks, to spread into a `SessionHost`. */
    hooks(): PitchHooks {
        return {
            schedulePitchOrig: (root) => this.updateLine(root),
            clipSourcePitch: (clip) => this.sourcePitch(clip),
            clipPitchMidi: async (clip, framePeriodMs) => {
                const curve = await this.analyse(clip, framePeriodMs);
                return curve && Array.from(curve);
            },
            clipExportPitch: async (clip, framePeriodMs) => {
                const curve = await this.analyse(clip, framePeriodMs);
                return curve && clipCurveFromSource(clip, curve, framePeriodMs);
            },
            assembleRootPitch: (tl, root) =>
                reassemblePitchOrig(tl, root, this.env, this.sourcePitch),
            pitchBackendAvailable: (engine) => this.env.engine(engine),
            pitchAnalysisProgress: () => this.progress,
            clearPitchAnalysis: () => this.clear(),
        };
    }

    /** `clear_pitch_analysis_state`: another project. */
    private clear(): void {
        this.project.abort();
        this.project = new AbortController();
        this.curves.clear();
        this.running.clear();
        this.queue.length = 0;
        this.progress = null;
        this.sent.clear();
    }

    private readonly sourcePitch = (clip: Clip): Float32Array | null =>
        this.curves.get(clipPitchCacheKey(clip) ?? "") ?? null;

    // ── The timeline ─────────────────────────────────────────────────────────────────────

    private refresh(): void {
        const session = this.source;
        if (session === null) return;
        const tl = session.timeline;
        this.schedule(tl);
        const sent = new Map<string, string>();
        for (const clip of tl.clips) {
            const key = clipPitchDataKey(clip);
            sent.set(clip.id, key);
            if (this.sent.get(clip.id) !== key) this.sendClip(clip);
        }
        this.sent = sent;
        const roots = new Set(tl.clips.map((c) => resolveRootTrackId(tl, c.track_id)));
        for (const root of roots) if (root !== null) this.updateLine(root);
    }

    private sendClip(clip: Clip): void {
        const data = clipPitchData(clip, this.sourcePitch(clip), DEFAULT_FRAME_PERIOD_MS);
        if (data !== null) this.source?.emit("clip_pitch_data", data);
    }

    /** `maybe_schedule_pitch_orig`: whether the root still waits for an analysis. */
    private updateLine(root: string): boolean {
        const session = this.source;
        if (session === null) return false;
        const update = updatePitchOrig(session.timeline, root, this.env, this.sourcePitch);
        if (update.changed) {
            session.emit("pitch_orig_updated", { rootTrackId: root });
            this.options.onLineChanged?.();
        }
        return update.pending;
    }

    // ── Jobs ─────────────────────────────────────────────────────────────────────────────

    /** `schedule_clip_pitch_jobs`. */
    private schedule(tl: TimelineState): void {
        const jobs = new Map<string, Job>();
        const queued = new Set(this.queue.map((job) => job.key));
        for (const clip of tl.clips) {
            if (!clip.source_path || !clipIsAnalysisCandidate(tl, clip, this.env)) continue;
            const key = clipPitchCacheKey(clip);
            if (key === null || this.curves.has(key) || this.running.has(key)) continue;
            if (jobs.has(key) || queued.has(key)) continue;
            jobs.set(key, {
                key,
                clip: structuredClone(clip),
                root: resolveRootTrackId(tl, clip.track_id) ?? "",
            });
        }
        const [first] = jobs.values();
        if (first === undefined) return;
        this.queue.push(...jobs.values());
        const { progress } = this;
        if (progress !== null) {
            progress.totalClips += jobs.size;
            return;
        }
        this.progress = { currentClipName: null, completedClips: 0, totalClips: jobs.size };
        this.source?.emit("pitch_orig_analysis_started", { rootTrackId: first.root, key: "" });
        this.sendProgress(first.root, first.clip.name);
        void this.work(this.project.signal);
    }

    private async work(project: AbortSignal): Promise<void> {
        for (;;) {
            const job = this.queue.shift();
            if (job === undefined || this.progress === null) break;
            this.progress.currentClipName = job.clip.name;
            const curve = await this.analyse(job.clip, DEFAULT_FRAME_PERIOD_MS);
            if (project.aborted) return;
            this.progress.completedClips++;
            this.progress.currentClipName = null;
            this.sendProgress(job.root, null);
            if (curve !== null) this.analysed(job.key);
        }
        this.progress = null;
    }

    private sendProgress(rootTrackId: string, currentClipName: string | null): void {
        const { completedClips, totalClips } = this.progress!;
        this.source?.emit("pitch_orig_analysis_progress", {
            rootTrackId,
            progress: completedClips / totalClips,
            currentClipName,
            completedClips,
            totalClips,
        });
    }

    /** `handle_clip_pitch_ready` for every clip with this source. */
    private analysed(key: string): void {
        const tl = this.source!.timeline;
        const roots = new Set<string>();
        for (const clip of tl.clips) {
            if (clipPitchCacheKey(clip) !== key) continue;
            this.sendClip(clip);
            const root = resolveRootTrackId(tl, clip.track_id);
            if (root !== null) roots.add(root);
        }
        for (const root of roots) this.updateLine(root);
    }

    /** The pitch of the clip's whole source, from the cache or now. */
    private analyse(clip: Clip, framePeriodMs: number): Promise<Float32Array | null> {
        const key = clipPitchCacheKey(clip, framePeriodMs);
        if (key === null || !this.env.fcpe) return Promise.resolve(null);
        const known = this.curves.get(key);
        if (known !== undefined) return Promise.resolve(known);
        let running = this.running.get(key);
        if (running === undefined) {
            const project = this.project.signal;
            running = this.run(clip, framePeriodMs, project).then((curve) => {
                if (project.aborted) return null;
                this.running.delete(key);
                this.curves.set(key, curve);
                return curve;
            });
            this.running.set(key, running);
        }
        return running;
    }

    private async run(
        clip: Clip,
        framePeriodMs: number,
        signal: AbortSignal,
    ): Promise<Float32Array | null> {
        const { fs, client, log } = this.options;
        try {
            const [source] = await sourceRefs(fs, new PathOps(fs.flavor), [clip]);
            if (source === undefined || source.version === "missing") return null;
            const { midi } = await client.analyze(source, framePeriodMs, { signal });
            return midi.length > 0 ? midi : null;
        } catch (e) {
            const message = e instanceof Error ? e.message : String(e);
            if (message !== EXPORT_CANCELLED)
                log(`the pitch of clip ${clip.id} can't be analysed: ${message}`);
            return null;
        }
    }
}
