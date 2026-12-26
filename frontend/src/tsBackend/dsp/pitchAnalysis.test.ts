/** The pitch analysis of a session: jobs, events and lines, with a stand-in for FCPE. */

import { beforeEach, describe, expect, it, vi } from "vitest";

import { syncTakeFromFlat } from "../kernel/clip.ts";
import { memoryFs, type MemoryFs } from "../kernel/memoryFs.ts";
import { clipPitchSourceNotes } from "../kernel/pitchReference.ts";
import { seed } from "../kernel/testing/parityTrace.ts";
import type { Clip } from "../serde/kernelSchema.gen.ts";
import { COMMAND_HANDLERS } from "../session/commands.ts";
import { Session } from "../session/session.ts";
import { PitchAnalysis } from "./pitchAnalysis.ts";
import { standInModels, testClient } from "./testing.ts";
import { float32Wav } from "./wavWriter.ts";

const RATE = 16_000;
const TONE = "/audio/tone.wav";
const EVENTS = [
    "pitch_orig_analysis_started",
    "pitch_orig_analysis_progress",
    "clip_pitch_data",
    "pitch_orig_updated",
];

let fs: MemoryFs;
let events: [string, Record<string, unknown>][];
let logged: string[];
let lines: number;
let session: Session;
let analysis: PitchAnalysis;
const seen = (event: string) => events.filter(([name]) => name === event).map(([, p]) => p);
const settled = () =>
    vi.waitFor(() => {
        expect(seen("pitch_orig_analysis_started").length).toBeGreaterThan(0);
        expect(session.host.pitchAnalysisProgress!()).toBeNull();
    });
const clip = (id: string) => session.timeline.clips.find((c) => c.id === id)!;

/** The seed with `clip_audio` and `clip_loop` on the Compose root `track_bus`, both on the tone. */
async function open(models = standInModels(220)) {
    analysis = new PitchAnalysis({
        fs,
        client: testClient(models),
        models,
        log: (line) => logged.push(line),
        onLineChanged: () => lines++,
    });
    session = new Session({
        fs,
        onTimelinePublished: () => analysis.timelineChanged(),
        ...analysis.hooks(),
    });
    session.timeline = await seed();
    const tl = session.timeline;
    tl.tracks.find((t) => t.id === "track_bus")!.compose_enabled = true;
    const play = (c: Clip, path: string) => {
        c.source_path = path;
        c.content_identity = c.content_id = null;
        c.source_start_sec = 0;
        c.source_end_sec = c.duration_sec = 1;
        c.playback_rate = 1;
        c.reversed = c.loop_enabled = false;
        syncTakeFromFlat(c);
    };
    play(clip("clip_audio"), TONE);
    play(clip("clip_loop"), TONE);
    clip("clip_loop").start_sec = 8;
    for (const event of EVENTS)
        session.listen(event, (p) => events.push([event, p as Record<string, unknown>]));
    return models;
}

beforeEach(() => {
    [events, logged, lines] = [[], [], 0];
    fs = memoryFs({ flavor: "posix", cwd: "/" });
    const tone = Float32Array.from(
        { length: RATE },
        (_, i) => 0.5 * Math.sin((2 * Math.PI * 220 * i) / RATE),
    );
    fs.writeFile(TONE, float32Wav(tone, RATE, 1));
});

describe("PitchAnalysis", () => {
    it("analyses a source once and publishes the line of its root", async () => {
        const models = await open();
        await analysis.attach(session);
        expect(session.host.schedulePitchOrig!("track_bus")).toBe(true);
        await settled();
        expect(models.runs).toEqual(["fcpe"]);
        expect(seen("pitch_orig_analysis_started")).toEqual([
            { rootTrackId: "track_bus", key: "" },
        ]);
        expect(seen("pitch_orig_analysis_progress").map((p) => p.progress)).toEqual([0, 1]);
        const sent = seen("clip_pitch_data").map((p) => p.clipId);
        expect(sent).toEqual(expect.arrayContaining(["clip_audio", "clip_loop"]));
        expect(session.host.schedulePitchOrig!("track_bus")).toBe(false);
        const { pitch_orig, pitch_assembly_partial } =
            session.timeline.params_by_root_track.track_bus;
        expect(pitch_orig[clip("clip_audio").start_sec * 200 + 50]).toBeCloseTo(57, 3);
        expect(pitch_assembly_partial).toBe(false);
        expect(lines).toBeGreaterThan(0);

        const reply = COMMAND_HANDLERS.get_clip_pitch_data(session, {
            clipIds: ["clip_audio", "gone"],
        }) as { payloads: { clipId: string; midiCurve: number[] }[] };
        expect(reply.payloads.map((p) => p.clipId)).toEqual(["clip_audio"]);
        expect(reply.payloads[0].midiCurve[50]).toBeCloseTo(57, 3);
        expect(COMMAND_HANDLERS.get_pitch_analysis_progress(session, undefined)).toBeNull();
    });

    it("sends only the changed clips after an edit, without a new analysis", async () => {
        const models = await open();
        await analysis.attach(session);
        await settled();
        events = [];
        clip("clip_audio").start_sec = 3;
        analysis.timelineChanged();
        analysis.timelineChanged();
        await vi.waitFor(() => expect(events.length).toBeGreaterThan(0));
        expect(seen("clip_pitch_data").map((p) => p.clipId)).toEqual(["clip_audio"]);
        expect(seen("pitch_orig_updated")).toEqual([{ rootTrackId: "track_bus" }]);
        expect(models.runs.length).toBe(1);
        expect(session.timeline.params_by_root_track.track_bus.pitch_orig[650]).toBeCloseTo(57, 3);
    });

    it("gives up a source that can't be analysed, and goes on with the next", async () => {
        await open();
        fs.writeFile("/audio/broken.wav", new Uint8Array(100));
        clip("clip_audio").source_path = "/audio/broken.wav";
        await analysis.attach(session);
        await settled();
        expect(logged).toHaveLength(1);
        expect(logged[0]).toContain("clip_audio");
        expect(session.host.clipSourcePitch!(clip("clip_loop"))?.[50]).toBeCloseTo(57, 3);
        events = [];
        analysis.timelineChanged();
        await new Promise((resolve) => setTimeout(resolve, 20));
        expect(seen("pitch_orig_analysis_started")).toEqual([]);
    });

    it("drops the work for a project that was closed", async () => {
        let release = () => {};
        const held = new Promise<void>((resolve) => (release = resolve));
        const models = await open(standInModels(220, () => held));
        await analysis.attach(session);
        await vi.waitFor(() => expect(models.runs.length).toBe(1));
        expect(COMMAND_HANDLERS.get_pitch_analysis_progress(session, undefined)).toMatchObject({
            completedClips: 0,
            totalClips: 1,
        });
        COMMAND_HANDLERS.new_project(session, undefined);
        events = [];
        release();
        await new Promise((resolve) => setTimeout(resolve, 50));
        expect(session.host.pitchAnalysisProgress!()).toBeNull();
        expect(events).toEqual([]);
        expect(logged).toEqual([]);
    });

    it("does nothing without FCPE", async () => {
        const models = await open({ ...standInModels(220), available: async () => [] });
        await analysis.attach(session);
        await new Promise((resolve) => setTimeout(resolve, 20));
        expect(models.runs).toEqual([]);
        expect(seen("pitch_orig_analysis_started")).toEqual([]);
        expect(session.host.pitchBackendAvailable!("world")).toBe(true);
        expect(session.host.pitchBackendAvailable!("nsf_hifigan")).toBe(false);
        expect(await session.host.clipPitchMidi!(clip("clip_audio"), 5)).toBeNull();
    });

    it("turns an audio clip into pitch-reference notes", async () => {
        await open();
        await analysis.attach(session);
        await COMMAND_HANDLERS.convert_clips_to_pitch_reference(session, {
            clipIds: ["clip_audio"],
        });
        expect(clipPitchSourceNotes(clip("clip_audio"))?.[0].note).toBeCloseTo(57, 3);
    });
});
