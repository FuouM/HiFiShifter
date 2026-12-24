/**
 * The player on a clock and an output made of numbers: what is heard is added up from the queued
 * blocks and the fades of their layers.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/export-trace.json?raw";
import type { DspClient } from "../dsp/dspClient.ts";
import type { MixdownOptions } from "../dsp/dspModule.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { normalizeClipTakes } from "../kernel/timeline.ts";
import { decode } from "../serde/codec.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire } from "../serde/wire.ts";
import { backendForSession } from "../session/backend.ts";
import { Session } from "../session/session.ts";
import type { AudioOutput } from "./audioOutput.ts";
import { Player } from "./player.ts";

const RATE = 1000;
const TONE = "/a/tone.wav";

interface FakeLayer {
    from: number;
    fadeIn: number;
    end: number;
    fadeOut: number;
    blocks: { at: number; left: Float32Array }[];
}

let clock: number;
let layers: FakeLayer[];
let suspended: number;
const output: AudioOutput = {
    sampleRate: RATE,
    now: () => clock,
    latency: () => 0,
    layer(from, fadeIn) {
        const layer: FakeLayer = { from, fadeIn, end: Infinity, fadeOut: 0, blocks: [] };
        layers.push(layer);
        return {
            play: (left, _right, at) => layer.blocks.push({ at, left }),
            end: (at, fade) => Object.assign(layer, { end: at, fadeOut: fade }),
        };
    },
    resume: () => {},
    suspend: () => suspended++,
};

/** The output at a frame of the clock. */
function heard(frame: number): number {
    const t = frame / RATE;
    const ramp = (v: number) => Math.min(Math.max(v, 0), 1);
    return layers.reduce((sum, l) => {
        const gain = ramp((t - l.from) / l.fadeIn) * (1 - ramp((t - l.end) / (l.fadeOut || 1)));
        const block = l.blocks.find(({ at, left }) => {
            const i = frame - Math.round(at * RATE);
            return i >= 0 && i < left.length;
        });
        return sum + (block?.left[frame - Math.round(block.at * RATE)] ?? 0) * gain;
    }, 0);
}

let session: Session;
let player: Player;
let events: Record<string, unknown[]>;
let renders: { scene: TimelineState; options: MixdownOptions; signal?: AbortSignal }[];
let logged: string[];
/** Gives a stem of 0.5, or waits for `release`. */
let render: (options: MixdownOptions, signal?: AbortSignal) => Promise<Float32Array>;

const stem = (o: MixdownOptions) =>
    new Float32Array(2 * Math.round((o.endSec! - o.startSec!) * o.sampleRate)).fill(0.5);
const settle = async () => {
    for (let i = 0; i < 20; i++) await Promise.resolve();
    await new Promise((r) => setTimeout(r));
};
/** Lets time pass in ticks of 40 ms. */
async function pass(sec: number) {
    const until = clock + sec;
    while (clock < until - 1e-9) {
        clock = Math.min(clock + 0.04, until);
        player.tick();
        await settle();
    }
}
const invoke = (command: string, args?: Record<string, unknown>) =>
    backendForSession(session).invoke(command, args) as Promise<Record<string, unknown>>;
const publish = () => session.publishEdit();
const state = () => player.state();

beforeEach(() => {
    vi.spyOn(globalThis, "setInterval").mockReturnValue(0 as never);
    clock = 10;
    layers = [];
    suspended = 0;
    renders = [];
    logged = [];
    events = {};
    render = async (o) => stem(o);
    const client = {
        mixdown: async (
            scene: TimelineState,
            options: MixdownOptions,
            _sources: unknown,
            control: { signal?: AbortSignal },
        ) => {
            renders.push({ scene, options, signal: control.signal });
            return { samples: await render(options, control.signal), unpitchedClips: 0 };
        },
    } as unknown as DspClient;
    const fs = memoryFs({ flavor: "posix", cwd: "/", files: { [TONE]: new Uint8Array(8) } });
    player = new Player({ fs, client, openOutput: () => output, log: (l) => logged.push(l) });
    session = new Session({ fs, player, onTimelinePublished: () => player.timelineChanged() });
    player.attach(session);
    for (const name of ["track_meter", "playback_rendering_state"])
        session.listen(name, (payload) => (events[name] ??= []).push(payload));
    // Clips: a (lead) 0..0.25, b (dub, under lead) 0.2..0.5, c (bass) 0.5..0.75, e 0.3..0.4,
    // d on a muted track, lost without its file.
    const text = JSON.stringify(JSON.parse(fixtureText).timeline);
    session.timeline = decode(
        "TimelineState",
        parseJsonWire(text.replaceAll("<fixtures>/ts-port/channel/mono16.wav", TONE)),
    ) as TimelineState;
    normalizeClipTakes(session.timeline);
});

/** One clip of `sec` seconds on the first track. */
function oneClip(sec: number) {
    const tl = session.timeline;
    tl.clips = tl.clips.slice(0, 1);
    tl.clips[0].length_sec = sec;
    tl.clips[0].takes[0].source_end_sec = sec;
    tl.project_sec = sec;
    normalizeClipTakes(tl);
}

describe("transport", () => {
    it("plays to the end of the project and stays there", async () => {
        expect(await invoke("play_original")).toEqual({
            ok: true,
            playing: "original",
            start_sec: 0,
        });
        await settle();
        await pass(0.5);
        expect(await invoke("play_original")).toMatchObject({ noop: true });
        const start = 10 + state().positionSec;
        expect(state()).toMatchObject({ playing: true, waiting: false, durationSec: 1 });
        expect(state().positionSec).toBeCloseTo(0.47, 2);
        // a, then b and e over each other, then c.
        const at = (sec: number) => heard(Math.round((clock - state().positionSec + sec) * RATE));
        expect([0.1, 0.27, 0.35, 0.6, 0.8].map(at)).toEqual([0.5, 0.5, 1, 0.5, 0]);
        await pass(1);
        expect(await invoke("get_playback_state")).toMatchObject({
            is_playing: false,
            target: "original",
            base_sec: 0,
        });
        expect(state().positionSec).toBeGreaterThanOrEqual(1);
        expect(start).toBeLessThan(clock);
    });

    it("pauses, goes on from there, and starts where it was told to", async () => {
        await invoke("play_original");
        await settle();
        await pass(0.3);
        const { stopped_at_sec } = await invoke("stop_audio");
        expect(stopped_at_sec).toBeCloseTo(0.27, 2);
        expect(session.timeline.playhead_sec).toBe(stopped_at_sec);
        expect(heard(Math.round((clock + 0.02) * RATE))).toBe(0);
        expect(await invoke("stop_audio")).toEqual({ ok: true, stopped_at_sec: null });
        clock += 5;
        expect((await invoke("play_original")).start_sec).toBe(stopped_at_sec);
        await pass(0.1);
        expect(state().positionSec).toBeCloseTo((stopped_at_sec as number) + 0.07, 2);

        await invoke("set_transport", { playheadSec: 0.6 });
        expect(state()).toMatchObject({ playing: true, positionSec: 0.6 });
        await pass(0.1);
        expect(state().positionSec).toBeCloseTo(0.67, 2);
        expect(heard(Math.round(clock * RATE))).toBe(0.5);
    });

    it("says so when there is no player", async () => {
        const silent = new Session({ fs: session.host.fs });
        const reply = await backendForSession(silent).invoke("play_original", undefined);
        expect(reply).toEqual({ ok: false, error: "audio playback is not available" });
    });
});

describe("stems", () => {
    it("renders what is heard next first, and nothing that is not heard", async () => {
        await invoke("set_transport", { playheadSec: 0.45 });
        await invoke("play_original");
        await pass(0.04);
        expect(renders.map((r) => r.scene.clips[0].id)).toEqual(["b", "c"]);
        expect(renders[0].options).toMatchObject({ sampleRate: RATE, midiPreview: true });
        expect(logged).toEqual([]);
    });

    it("waits in place for a clip under the playhead", async () => {
        const waiting: (() => void)[] = [];
        render = (o) => new Promise((r) => waiting.push(() => r(stem(o))));
        await invoke("play_original");
        await pass(0.4);
        expect(state()).toMatchObject({ playing: true, waiting: true, positionSec: 0 });
        expect(events.playback_rendering_state).toEqual([
            { active: true, progress: 0, target: "background", pass: 1 },
        ]);
        waiting.shift()!();
        await settle();
        expect(state().waiting).toBe(false);
        // b starts at 0.2 and is not there yet: the sound ends and the cursor stops before it.
        await pass(0.5);
        expect(state().waiting).toBe(true);
        const stuck = state().positionSec;
        expect(stuck).toBeGreaterThan(0);
        expect(stuck).toBeLessThanOrEqual(0.2);
        await pass(0.2);
        expect(state().positionSec).toBe(stuck);
        while (waiting.length > 0) {
            waiting.shift()!();
            await settle();
        }
        await pass(0.2);
        expect(state().positionSec).toBeGreaterThan(stuck);
        expect(events.playback_rendering_state.at(-1)).toMatchObject({ active: false });
    });

    it("plays an edit without a gap, and faders without rendering", async () => {
        oneClip(5);
        await invoke("play_original");
        await settle();
        await pass(1);
        session.timeline.tracks[0].volume = 0.5;
        publish();
        const edited = clock;
        await pass(1);
        expect(renders).toHaveLength(1);
        const levels = Array.from({ length: 300 }, (_, i) =>
            heard(Math.round((edited - 0.1) * RATE) + i),
        );
        expect(levels[0]).toBe(0.5);
        expect(levels.at(-1)).toBe(0.25);
        // One crossfade down, no dip and no bump.
        expect(levels.every((v, i) => i === 0 || v <= levels[i - 1] + 1e-6)).toBe(true);
        expect(state().positionSec).toBeCloseTo(1.97, 2);

        session.timeline.clips[0].fade_in_sec = 0.3;
        publish();
        await pass(0.1);
        expect(renders).toHaveLength(2);
        const queued = layers.length;
        session.timeline.clips[0].color = "#ffffff";
        publish();
        await pass(0.1);
        expect([renders.length, layers.length]).toEqual([2, queued]);
    });

    it("gives up a long render that an edit made useless", async () => {
        oneClip(5);
        render = (o, signal) =>
            new Promise((resolve, reject) => {
                if (renders.length > 1) resolve(stem(o));
                signal!.addEventListener("abort", () => reject(new Error("export_cancelled")));
            });
        await invoke("play_original");
        await settle();
        const now = performance.now();
        vi.spyOn(performance, "now").mockReturnValue(now + 1000);
        session.timeline.clips[0].fade_in_sec = 0.3;
        publish();
        await pass(0.2);
        expect(renders.map((r) => r.signal!.aborted)).toEqual([true, false]);
        expect(state().waiting).toBe(false);
        expect(logged).toEqual([]);
    });

    it("skips a clip that can't be rendered, and tries again at the next play", async () => {
        oneClip(1);
        render = async () => {
            throw new Error("broken");
        };
        await invoke("play_original");
        await pass(0.2);
        expect(state().waiting).toBe(false);
        expect(logged).toEqual(["clip a can't be played: broken"]);
        await invoke("stop_audio");
        render = async (o) => stem(o);
        await invoke("play_original");
        await pass(0.2);
        expect(heard(Math.round(clock * RATE))).toBe(0.5);
    });

    it("plays a clip dry when its vocoder is missing", async () => {
        oneClip(1);
        render = async (o) => {
            if (o.applyPitchEdit) throw new Error("host pitch processor unavailable");
            return stem(o);
        };
        await invoke("play_original");
        await pass(0.2);
        expect(heard(Math.round(clock * RATE))).toBe(0.5);
        expect(logged[0]).toMatch(/without its pitch edit/);
    });

    it("renders ahead of a play until it is cancelled", async () => {
        // a and c are the same audio at different places: one stem.
        expect(await invoke("start_background_render")).toEqual({ ok: true, rendering: 4 });
        expect(await invoke("start_background_render")).toMatchObject({ skipped: true });
        expect(await invoke("cancel_background_render")).toEqual({ ok: true, was_active: true });
        await settle();
        expect(renders).toHaveLength(1);
        expect(await invoke("start_background_render")).toEqual({ ok: true, rendering: 3 });
        await settle();
        expect(await invoke("start_background_render")).toEqual({ ok: true, rendering: 0 });
        expect(events.playback_rendering_state.at(-1)).toMatchObject({ active: false });
    });
});

it("sends the peaks of what is heard, and zeros when it stops", async () => {
    session.timeline.tracks[3].volume = 4;
    await invoke("play_original");
    await pass(0.62);
    const last = () =>
        Object.fromEntries(
            (
                events.track_meter.at(-1) as {
                    tracks: { trackId: string; peakLinear: number }[];
                }
            ).tracks.map(({ trackId, ...rest }) => [trackId, rest]),
        );
    expect(last()).toMatchObject({
        lead: { peakLinear: 0, maxPeakLinear: 0.5, clipped: false },
        bass: { peakLinear: 2, maxPeakLinear: 2, clipped: true },
    });
    await invoke("stop_audio");
    expect(last().bass).toEqual({ peakLinear: 0, maxPeakLinear: 2, clipped: true });
});

it("clicks while the metronome is on", async () => {
    session.timeline.clips = [];
    session.timeline.project_sec = 5;
    await invoke("play_original");
    await pass(0.2);
    const metronome = { enabled: true, gain: 1, mode: "beat", accent: true, sound: "beep" };
    await invoke("set_metronome", metronome);
    await pass(1);
    const loud = (sec: number) => {
        const at = Math.round((clock - state().positionSec + sec) * RATE);
        return Math.max(...Array.from({ length: 30 }, (_, i) => Math.abs(heard(at + i))));
    };
    // 120 BPM; the click at 0 was over when it was switched on.
    expect([loud(0), loud(0.5), loud(1)].map((v) => v > 0.1)).toEqual([false, true, true]);
});
