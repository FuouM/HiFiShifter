/**
 * Timeline playback, the TS side of `audio_engine`: the transport, and a scheduler that mixes
 * blocks a little ahead of the output's clock.
 *
 * The position is absolute (frames from project zero) and stays where playback stopped. While a
 * clip under the playhead has no stem yet, playback waits in place: it counts as playing, but
 * the position stands still. An edit during playback replaces the blocks that are not heard yet,
 * with a short crossfade.
 */

import { clickSchedule, gridStepBeats, tempoSegments } from "../kernel/metronome.ts";
import type { MetronomeVoice } from "../kernel/metronome.ts";
import type { HostPlayer, PlayerState, Session } from "../session/session.ts";
import type { AudioOutput, OutputLayer } from "./audioOutput.ts";
import { clipsBetween, mixBlock } from "./blockMixer.ts";
import { StemCache, type StemCacheOptions, type StemRequest } from "./stemCache.ts";
import { planStems, type PlannedClip } from "./stemPlan.ts";

const BLOCK_SEC = 0.1;
/** Mixed ahead of the clock: a page in the background gets a timer only once per second. */
const AHEAD_SEC = 1.5;
/** With less than this queued and the next clip not rendered, playback waits. */
const LOW_SEC = 0.06;
const START_DELAY_SEC = 0.03;
const FADE_SEC = 0.01;
const TICK_MS = 40;
const SUSPEND_AFTER_MS = 200;
/** Stems are rendered this far ahead of the playhead while playing. */
const STEMS_AHEAD_SEC = 60;
/** The metronome goes on for this long after the project (`refresh_metronome_schedule`). */
const CLICKS_AFTER_END_SEC = 2;

export interface PlayerOptions extends StemCacheOptions {
    /** Opens the output at the first play. */
    openOutput(): AudioOutput;
}

interface Meter {
    peak: number;
    max: number;
    clipped: boolean;
}

/** A stretch of playback without interruption. */
interface Run {
    layer: OutputLayer;
    /** `frame` is heard at `time` of the output's clock. */
    time: number;
    frame: number;
    /** The next frame to mix. */
    mixed: number;
}

export class Player implements HostPlayer {
    private readonly options: PlayerOptions;
    private readonly cache: StemCache;
    private source: Session | null = null;
    private output: AudioOutput | null = null;
    private timer: ReturnType<typeof setInterval> | null = null;

    private playing = false;
    private target: "original" | null = null;
    /** The position while no `run` is under way, in seconds. */
    private restSec = 0;
    private run: Run | null = null;
    /** Where the user pressed play; earlier clicks of the metronome don't sound. */
    private sinceFrame = 0;

    private dirty = true;
    /** The plan or the metronome is not what the queued blocks were mixed from. */
    private changed = false;
    private request: StemRequest | null = null;
    private signature = "";
    private metronome: MetronomeVoice | null = null;

    private readonly meters = new Map<string, Meter>();
    private peaks: { time: number; peaks: Map<string, number> }[] = [];

    private prerendering = false;
    private pumping = false;
    private pass = 0;
    private passDone = 0;
    private passActive = false;

    constructor(options: PlayerOptions) {
        this.options = options;
        this.cache = new StemCache(options);
    }

    /** The session to play. Its host must pass `timelineChanged` as `onTimelinePublished`. */
    attach(session: Session): void {
        this.source = session;
        this.dirty = true;
    }

    timelineChanged(): void {
        this.dirty = true;
    }

    // ── Transport ────────────────────────────────────────────────────────────────────────

    play(): void {
        this.output ??= this.options.openOutput();
        this.output.resume();
        this.target = "original";
        this.playing = true;
        this.sinceFrame = Math.round(this.restSec * this.output.sampleRate);
        this.meters.clear();
        this.cache.retryFailed();
        this.timer ??= setInterval(() => this.tick(), TICK_MS);
        this.tick();
    }

    stop(): void {
        this.halt();
        this.target = null;
    }

    private halt(): void {
        this.rest();
        this.playing = false;
        if (this.timer !== null) clearInterval(this.timer);
        this.timer = null;
        this.meter(true);
        // After the fade: a suspended output would play the rest of it at the next start.
        setTimeout(() => {
            if (!this.playing) this.output?.suspend();
        }, SUSPEND_AFTER_MS);
    }

    seek(sec: number): void {
        this.rest();
        this.restSec = Math.max(sec, 0);
        if (this.output !== null)
            this.sinceFrame = Math.round(this.restSec * this.output.sampleRate);
        if (this.playing) this.tick();
    }

    state(): PlayerState {
        return {
            playing: this.playing,
            waiting: this.playing && this.run === null,
            target: this.target,
            positionSec: this.positionSec(),
            durationSec: Math.max(this.source?.timeline.project_sec ?? 0, 0),
        };
    }

    private positionSec(): number {
        const { run, output } = this;
        if (run === null || output === null) return this.restSec;
        const heard = output.now() - output.latency() - run.time;
        // Not past what was queued, however late the next tick is.
        return Math.min(
            run.frame / output.sampleRate + Math.max(heard, 0),
            run.mixed / output.sampleRate,
        );
    }

    /** Ends the run and leaves the position where it is. */
    private rest(): void {
        const { run, output } = this;
        if (run === null || output === null) return;
        this.restSec = this.positionSec();
        run.layer.end(output.now(), FADE_SEC);
        this.run = null;
        this.peaks = [];
    }

    // ── Scheduler ────────────────────────────────────────────────────────────────────────

    /** Runs on a timer while playing; tests call it. */
    tick(): void {
        const { output } = this;
        if (!this.playing || output === null || this.source === null) return;
        const { sampleRate } = output;
        this.replan(sampleRate);
        const { plan } = this.request!;
        if (this.positionSec() * sampleRate >= plan.durationFrames) {
            // The end of the project: the position stays there.
            this.halt();
            return;
        }
        if (this.changed && this.run !== null) this.cut(output, this.run);
        this.changed = false;
        if (this.run === null) this.start(output);
        if (this.run !== null) this.mixAhead(output, this.run);
        this.meter(false);
        void this.pump();
    }

    /** Whether every clip that sounds in the block has its stem. */
    private ready(from: number, frames: number): boolean {
        return clipsBetween(this.request!.plan, from, from + frames).every((c) =>
            this.cache.stems.has(c.stem),
        );
    }

    private start(output: AudioOutput): void {
        const frame = Math.round(this.restSec * output.sampleRate);
        if (!this.ready(frame, Math.round(BLOCK_SEC * output.sampleRate))) return;
        // On a whole frame of the clock, or the output would interpolate between samples.
        const at = Math.ceil((output.now() + START_DELAY_SEC) * output.sampleRate);
        const time = at / output.sampleRate;
        this.run = { layer: output.layer(time, FADE_SEC), time, frame, mixed: frame };
    }

    /** From a moment ahead on, plays the new plan instead of what is queued. */
    private cut(output: AudioOutput, run: Run): void {
        const { sampleRate } = output;
        const elapsed = Math.ceil((output.now() + START_DELAY_SEC - run.time) * sampleRate);
        if (elapsed <= 0) {
            this.rest();
            return;
        }
        const frame = run.frame + elapsed;
        if (frame >= run.mixed) return;
        const time = run.time + elapsed / sampleRate;
        run.layer.end(time, FADE_SEC);
        run.layer = output.layer(time, FADE_SEC);
        run.mixed = frame;
        this.peaks = this.peaks.filter((p) => p.time < time);
    }

    private mixAhead(output: AudioOutput, run: Run): void {
        const { sampleRate } = output;
        const { plan } = this.request!;
        const block = Math.round(BLOCK_SEC * sampleRate);
        const now = run.frame + (output.now() - run.time) * sampleRate;
        const until = Math.min(now + AHEAD_SEC * sampleRate, plan.durationFrames);
        while (run.mixed < until) {
            const frames = Math.min(block, plan.durationFrames - run.mixed);
            if (!this.ready(run.mixed, frames)) {
                // Wait only when the sound that is queued runs out.
                if (run.mixed - now < LOW_SEC * sampleRate) this.rest();
                return;
            }
            const { stems } = this.cache;
            const { left, right, peaks } = mixBlock(
                plan,
                stems,
                this.metronome,
                run.mixed,
                frames,
                this.sinceFrame,
            );
            const time = run.time + (run.mixed - run.frame) / sampleRate;
            run.layer.play(
                left as Float32Array<ArrayBuffer>,
                right as Float32Array<ArrayBuffer>,
                time,
            );
            this.peaks.push({ time, peaks });
            run.mixed += frames;
        }
    }

    // ── Plan ─────────────────────────────────────────────────────────────────────────────

    /** Brings the plan and the metronome up to date. */
    private replan(sampleRate: number): void {
        const session = this.source!;
        const { settings, project, timeline } = session;
        const { algorithm, hifiganMelStretch } = session.stretchSettings();
        const stretch = algorithm.toLowerCase() as Lowercase<typeof algorithm>;
        const stretches = `${stretch} ${hifiganMelStretch}`;
        const clicks = JSON.stringify([
            settings.metronome,
            settings.swingPercent,
            [project.beatsPerBar, project.gridSize],
            [timeline.bpm, timeline.tempo_map, timeline.project_sec],
        ]);
        const engine = `${sampleRate} ${stretches}`;
        if (!this.dirty && this.signature.startsWith(`${engine}\n${clicks}\n`)) return;
        this.dirty = false;
        const plan = planStems(timeline, sampleRate, stretches);
        this.request = { plan, timeline, stretch, hifiganMelStretch };
        this.cache.dropStale(plan);
        const signature = `${engine}\n${clicks}\n${JSON.stringify(plan)}`;
        if (signature === this.signature) return;
        this.signature = signature;
        this.metronome = this.metronomeVoice(sampleRate);
        this.changed = true;
    }

    private metronomeVoice(sampleRate: number): MetronomeVoice | null {
        const { settings, project, timeline } = this.source!;
        const { enabled, gain, mode, accent, sound } = settings.metronome;
        if (!enabled) return null;
        const sec = timeline.project_sec + CLICKS_AFTER_END_SEC;
        const { bpm, tempo_map } = timeline;
        const segments = tempoSegments(bpm, tempo_map, project.beatsPerBar, sec);
        const step = { bar: 0, beat: 1, grid: gridStepBeats(project.gridSize) ?? 1 }[mode];
        const clicks = clickSchedule(segments, step, sampleRate, sec, settings.swingPercent);
        return { clicks, sound, gain, accent };
    }

    // ── Stems ────────────────────────────────────────────────────────────────────────────

    /** `start_background_render`: renders every stem, as far as the memory goes. */
    prerender(): { rendering: number } | { skipped: true } {
        if (this.prerendering) return { skipped: true };
        // Without an output its rate is unknown, and stems of another rate are useless.
        this.output ??= this.options.openOutput();
        this.replan(this.output.sampleRate);
        const rendering = this.missing(this.wanted(true));
        this.prerendering = rendering > 0;
        void this.pump();
        return { rendering };
    }

    cancelPrerender(): boolean {
        const active = this.prerendering;
        this.prerendering = false;
        return active;
    }

    /** How many stems these clips still need; equal clips share one. */
    private missing(clips: readonly PlannedClip[]): number {
        return new Set(clips.map((c) => c.stem).filter((s) => !this.cache.stems.has(s))).size;
    }

    /** The clips to render, the one that is heard next first. */
    private wanted(all: boolean): PlannedClip[] {
        const { clips, sampleRate } = this.request!.plan;
        const position = this.positionSec() * sampleRate;
        const horizon = position + STEMS_AHEAD_SEC * sampleRate;
        const distance = (c: PlannedClip) =>
            c.startFrame + c.frames > position
                ? Math.max(c.startFrame - position, 0)
                : Number.MAX_SAFE_INTEGER / 2 - c.startFrame;
        return clips
            .filter((c) => all || (c.startFrame < horizon && c.startFrame + c.frames > position))
            .sort((a, b) => distance(a) - distance(b));
    }

    /** Renders one missing stem after the other while someone needs them. */
    private async pump(): Promise<void> {
        if (this.pumping) return;
        this.pumping = true;
        for (;;) {
            // An edit while the last stem was rendering: its clip may be another one now.
            this.replan(this.output!.sampleRate);
            const soon = this.playing ? this.wanted(false) : [];
            const urgent = this.missing(soon) > 0;
            const wanted = urgent || !this.prerendering ? soon : this.wanted(true);
            const missing = this.missing(wanted);
            if (missing === 0) break;
            this.reportPass(missing);
            if (!(await this.cache.renderNext(this.request!, wanted, urgent))) break;
            this.passDone++;
            // Playback may be waiting for it.
            if (this.playing && this.run === null) this.tick();
        }
        this.pumping = false;
        this.prerendering = false;
        this.reportPass(0);
    }

    /** `playback_rendering_state` for the status bar. */
    private reportPass(missing: number): void {
        const active = missing > 0;
        if (!active && !this.passActive) return;
        if (active && !this.passActive) {
            this.pass++;
            this.passDone = 0;
        }
        this.passActive = active;
        this.source?.emit("playback_rendering_state", {
            active,
            progress: active ? this.passDone / (this.passDone + missing) : 1,
            target: "background",
            pass: this.pass,
        });
    }

    // ── Meters ───────────────────────────────────────────────────────────────────────────

    /** Sends `track_meter` for the blocks heard since the last call; `idle` drops to zero. */
    private meter(idle: boolean): void {
        const now = this.output === null ? 0 : this.output.now() - this.output.latency();
        const heard = idle ? [] : this.peaks.filter((p) => p.time <= now);
        if (!idle && heard.length === 0) return;
        this.peaks = this.peaks.filter((p) => p.time > now);
        const tracks = (this.request?.plan.trackIds ?? []).map((trackId) => {
            const peak = Math.max(0, ...heard.map((h) => h.peaks.get(trackId) ?? 0));
            const last = this.meters.get(trackId);
            const max = Math.max(last?.max ?? 0, peak);
            const clipped = last?.clipped === true || peak >= 1;
            this.meters.set(trackId, { peak, max, clipped });
            return { trackId, peakLinear: peak, maxPeakLinear: max, clipped };
        });
        this.source?.emit("track_meter", { tracks });
    }
}
