/**
 * Glue through the DSP Worker's protocol: a session on `createDspHost`, with the module served
 * on a `MessageChannel` instead of a Worker.
 */

import { beforeAll, beforeEach, describe, expect, it } from "vitest";

import mixText from "../../../../backend/hifishifter-dsp-wasm/tests/fixtures/mixdown-reference.json?raw";
import { emptyHistory, historyDepths } from "../kernel/history.ts";
import { memoryFs, type MemoryFs } from "../kernel/memoryFs.ts";
import { normalizeClipTakes } from "../kernel/timeline.ts";
import { readWavInfo } from "../kernel/wavHeader.ts";
import { decode } from "../serde/codec.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire } from "../serde/wire.ts";
import { glueClipsCommand } from "../session/glueCommands.ts";
import { Session } from "../session/session.ts";
import { DspClient } from "./dspClient.ts";
import { createDspHost } from "./dspHost.ts";
import { DspModule } from "./dspModule.ts";
import { serveDsp, type DspPort, type MixdownCall } from "./dspProtocol.ts";
import { float32Wav } from "./wavWriter.ts";

const RATE = 16_000;
const TONE = "/audio/tone.wav";
const sine = (hz: number, amplitude: number, frames: number) =>
    Float32Array.from(
        { length: frames },
        (_, i) => amplitude * Math.sin((2 * Math.PI * hz * i) / RATE),
    );
const rms = (v: Float32Array) => Math.sqrt(v.reduce((s, x) => s + x * x, 0) / v.length);

let wasm: WebAssembly.Module;
let fs: MemoryFs;
let calls: MixdownCall[];
let failures: string[];
let loads: number;
let breakNext: boolean;
let session: Session;

beforeAll(async () => {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readFileSync(path: string): Uint8Array<ArrayBuffer>;
    };
    const url = new URL(
        "../../../../backend/hifishifter-dsp-wasm/prebuilt/hifishifter_dsp_wasm.wasm",
        import.meta.url,
    );
    wasm = await WebAssembly.compile(nodeFs.readFileSync(url.pathname));
});

/** Two halves of the tone, the second at half gain, 0.25 s apart. */
function project(): TimelineState {
    const request = JSON.parse(mixText).scenes.pitch.request;
    const [clip] = request.timeline.clips;
    const half = (id: string, start: number, from: number, gain: number) => ({
        ...clip,
        id,
        start_sec: start,
        length_sec: 0.5,
        active_take_id: `${id}_t`,
        takes: [
            {
                ...clip.takes[0],
                id: `${id}_t`,
                source_path: TONE,
                source_start_sec: from,
                source_end_sec: from + 0.5,
                gain,
            },
        ],
    });
    request.timeline.project_sec = 4;
    request.timeline.clips = [half("one", 1, 0, 1), half("two", 1.75, 0.5, 0.5)];
    request.timeline.params_by_root_track = {};
    const tl = decode(
        "TimelineState",
        parseJsonWire(JSON.stringify(request.timeline)),
    ) as TimelineState;
    normalizeClipTakes(tl);
    return tl;
}

beforeEach(() => {
    calls = [];
    failures = [];
    loads = 0;
    breakNext = false;
    fs = memoryFs({ flavor: "posix", cwd: "/" });
    fs.writeFile(TONE, float32Wav(sine(220, 0.5, RATE), RATE, 1));
    const client = new DspClient(() => {
        const { port1, port2 } = new MessageChannel();
        serveDsp(port2 as unknown as DspPort, async () => {
            loads++;
            const module = await DspModule.load(wasm);
            if (breakNext) {
                breakNext = false;
                module.mixdownJson = () => {
                    throw new WebAssembly.RuntimeError("unreachable");
                };
            }
            return module;
        });
        port1.start();
        port2.start();
        return {
            postMessage: (message, transfer) => {
                calls.push(message as MixdownCall);
                port1.postMessage(message, transfer);
            },
            addEventListener: (type, listener) => port1.addEventListener(type, listener),
        };
    });
    session = new Session({
        fs,
        ...createDspHost({
            fs,
            client,
            tempDir: "/tmp",
            onBakeFailed: (e) => failures.push(e.message),
        }),
    });
    session.timeline = project();
});

const glue = () => glueClipsCommand(session, { clipIds: ["one", "two"] });

describe("glue on the DSP Worker", () => {
    it("bakes the selection into one clip with its audio", async () => {
        await glue();
        expect(failures).toEqual([]);
        expect(session.timeline.clips).toHaveLength(1);
        const [glued] = session.timeline.clips;
        expect([glued.start_sec, glued.length_sec]).toEqual([1, 1.25]);
        expect(glued.source_path).toMatch(/^\/tmp\/glue_.*\.wav$/);

        const bytes = (await fs.readRange(glued.source_path!, 0, 1e9))!;
        expect(readWavInfo(bytes, 0)).toMatchObject({ sample_rate: 44_100, channels: 2 });
        const samples = new Float32Array(bytes.slice(58).buffer);
        const at = (from: number, to: number) =>
            rms(samples.subarray(Math.round(from * 44_100) * 2, Math.round(to * 44_100) * 2));
        expect(at(0.1, 0.4)).toBeCloseTo(0.5 / Math.SQRT2, 2);
        expect(at(0.52, 0.73)).toBe(0);
        expect(at(0.85, 1.15)).toBeCloseTo(0.25 / Math.SQRT2, 2);
    });

    it("sends a source again only when its file changed", async () => {
        const again = async () => {
            session.timeline = project();
            await glue();
            return calls.at(-1)!.sources.length;
        };
        expect(await again()).toBe(1);
        expect(await again()).toBe(0);
        fs.writeFile(TONE, float32Wav(sine(330, 0.5, RATE), RATE, 1), 5);
        expect(await again()).toBe(1);
    });

    it("keeps the first clip's source when the audio can't be read", async () => {
        fs.removeFile(TONE);
        await glue();
        expect(failures).toEqual([`can't read ${TONE}`]);
        expect(session.timeline.clips.map((c) => c.source_path)).toEqual([TONE]);
    });

    it("refuses to bake a pitch edit that is not analysed, and changes nothing", async () => {
        const frames = 600;
        const { timeline } = JSON.parse(mixText).scenes.pitch.request;
        const edited = decode("TimelineState", parseJsonWire(JSON.stringify(timeline)));
        session.timeline.params_by_root_track = (edited as TimelineState).params_by_root_track;
        const [params] = Object.values(session.timeline.params_by_root_track);
        params.pitch_orig = [];
        params.pitch_edit = Array<number>(frames).fill(61);
        await expect(glue()).rejects.toThrow(/not analysed/);
        expect(session.timeline.clips).toHaveLength(2);
        expect(historyDepths(session.history)).toEqual(historyDepths(emptyHistory()));
    });

    it("does not glue clips that were edited during the bake", async () => {
        const glued = glue();
        session.timeline.clips[0].start_sec = 0.5;
        await expect(glued).rejects.toThrow(/changed/);
        expect(session.timeline.clips).toHaveLength(2);
    });

    it("starts a new module after the old one broke", async () => {
        breakNext = true;
        await glue();
        expect(failures).toEqual(["unreachable"]);
        session.timeline = project();
        await glue();
        expect(failures).toHaveLength(1);
        expect(loads).toBe(2);
        expect(calls.at(-1)!.sources).toHaveLength(1);
        expect(session.timeline.clips[0].source_path).toMatch(/glue_/);
    });

    it("needs SoundTouch only for a stretched clip", async () => {
        session.settings.defaultStretchAlgorithm = "Soundtouch";
        await glue();
        expect(failures).toEqual([]);
        session.timeline = project();
        const [take] = session.timeline.clips[0].takes;
        take.playback_rate = 1.25;
        normalizeClipTakes(session.timeline);
        await glue();
        expect(failures).toEqual(["SoundTouch is not in the wasm module"]);
    });
});
