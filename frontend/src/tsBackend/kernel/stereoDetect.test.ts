/**
 * Edges of `stereoDetect.ts` the kernel fixture can't show: the f32 difference, a verdict that
 * stays retryable, hound's whole-frame rule, and the session's choice between the host's policy
 * and the port. The verdicts themselves are pinned by `channelPolicy.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import { Session } from "../session/session.ts";
import type { Clip } from "../serde/kernelTypes.gen.ts";
import { DEFAULT_CHANNEL_IMPORT_POLICY } from "./channelPolicy.ts";
import { memoryFs } from "./memoryFs.ts";
import {
    DEFAULT_DETECT_OPTIONS,
    type ReadAudioWindows,
    VerdictCache,
    verdictForFile,
} from "./stereoDetect.ts";
import { FIXTURES, seed } from "./testing/parityTrace.ts";

/** A stereo WAV header for `frames` frames of `bits`-bit PCM, `extra` bytes of data appended. */
function wav(frames: number, bits: number, fill: (i: number) => number, extra = 0): Uint8Array {
    const width = bits / 8;
    const dataLen = frames * 2 * width + extra;
    const out = new Uint8Array(44 + dataLen);
    const v = new DataView(out.buffer);
    const tag = (at: number, s: string) =>
        [...s].forEach((c, i) => (out[at + i] = c.charCodeAt(0)));
    tag(0, "RIFF");
    v.setUint32(4, 36 + dataLen, true);
    tag(8, "WAVE");
    tag(12, "fmt ");
    v.setUint32(16, 16, true);
    v.setUint16(20, 1, true);
    v.setUint16(22, 2, true);
    v.setUint32(24, 8000, true);
    v.setUint32(28, 8000 * 2 * width, true);
    v.setUint16(32, 2 * width, true);
    v.setUint16(34, bits, true);
    tag(36, "data");
    v.setUint32(40, dataLen, true);
    for (let i = 0; i < frames * 2; i++)
        if (bits === 16) v.setInt16(44 + i * 2, fill(i), true);
        else out[44 + i] = fill(i);
    return out;
}

/** A decoder that answers every window with the given L/R pair. */
const constantDecoder =
    (l: number, r: number): ReadAudioWindows =>
    async (_path, windows) => ({
        pcm: windows.map(([, len]) => ({
            samples: Array.from({ length: len * 2 }, (_, i) => (i % 2 === 0 ? l : r)),
            channels: 2,
        })),
        starts: windows.map(([start]) => start),
    });

describe("fake-stereo detection", () => {
    it("compares L and R as f32", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        fs.writeFile(
            "/a/x8.wav",
            wav(100, 8, () => 128),
        );
        // 1 - (-2^-30) rounds to exactly 1 in f32: within a tolerance of 1.
        const host = Object.assign(fs, { readAudioWindows: constantDecoder(1, -(2 ** -30)) });
        const detail = await verdictForFile(
            host,
            "/a/x8.wav",
            null,
            {
                ...DEFAULT_DETECT_OPTIONS,
                tolerance: 1,
            },
            new VerdictCache(),
        );
        expect(detail).toEqual({
            verdict: "fake_stereo",
            framesCompared: 100,
            violatingFrames: 0,
            maxAbsDiff: 1,
        });
    });

    it("never caches an undecided verdict, so a later look can decide", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        fs.writeFile(
            "/a/x8.wav",
            wav(100, 8, () => 128),
        );
        const cache = new VerdictCache();
        // Without a decoder the 8-bit container is undecided.
        expect(
            (await verdictForFile(fs, "/a/x8.wav", null, DEFAULT_DETECT_OPTIONS, cache)).verdict,
        ).toBe("unknown");
        expect(cache.size).toBe(0);
        const host = Object.assign(fs, { readAudioWindows: constantDecoder(0.5, 0.5) });
        expect(
            (await verdictForFile(host, "/a/x8.wav", null, DEFAULT_DETECT_OPTIONS, cache)).verdict,
        ).toBe("fake_stereo");
        expect(cache.size).toBe(1);
        // Now cached: a decoder that would say otherwise isn't asked.
        const other = Object.assign(fs, { readAudioWindows: constantDecoder(0.5, -0.5) });
        expect(
            (await verdictForFile(other, "/a/x8.wav", null, DEFAULT_DETECT_OPTIONS, cache)).verdict,
        ).toBe("fake_stereo");
    });

    it("refuses a 16-bit data chunk that isn't whole frames, as hound does", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        fs.writeFile(
            "/a/whole.wav",
            wav(100, 16, () => 1000),
        );
        fs.writeFile(
            "/a/ragged.wav",
            wav(100, 16, () => 1000, 2),
        );
        const opts = DEFAULT_DETECT_OPTIONS;
        expect(
            (await verdictForFile(fs, "/a/whole.wav", null, opts, new VerdictCache())).verdict,
        ).toBe("fake_stereo");
        // hound refuses it; with no media decoder the file stays undecided.
        expect(
            (await verdictForFile(fs, "/a/ragged.wav", null, opts, new VerdictCache())).verdict,
        ).toBe("unknown");
    });
});

describe("Session.applyChannelPolicy", () => {
    async function fakeStereoClip(fs: ReturnType<typeof memoryFs>): Promise<Clip> {
        fs.writeFile(
            `${FIXTURES}/x/fake.wav`,
            wav(8000, 16, (i) => Math.round(1000 * Math.sin(Math.floor(i / 2)))),
        );
        const clip = structuredClone((await seed()).clips[0]);
        clip.takes = [
            {
                ...clip.takes[0],
                source_path: `${FIXTURES}/x/fake.wav`,
                source_start_sec: 0,
                source_end_sec: 1,
                source_channels: null,
                channel_mode: 0,
                channel_decision: null,
            },
        ];
        return clip;
    }

    it("runs the port with the session's policy", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        const clip = await fakeStereoClip(fs);
        const session = new Session(
            { fs },
            { channelImportPolicy: { ...DEFAULT_CHANNEL_IMPORT_POLICY, monoTargetMode: 3 } },
        );
        expect(await session.applyChannelPolicy([clip])).toBe(1);
        expect(clip.takes[0].channel_mode).toBe(3);
        expect(clip.takes[0].channel_decision?.verdict).toBe(2);

        const off = await fakeStereoClip(fs);
        const quiet = new Session(
            { fs },
            { channelImportPolicy: { ...DEFAULT_CHANNEL_IMPORT_POLICY, mode: "off" } },
        );
        expect(await quiet.applyChannelPolicy([off])).toBe(0);
        expect(off.takes[0].channel_decision).toBeNull();
    });

    it("defers to the host's policy when it has one", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        const clip = await fakeStereoClip(fs);
        const seen: Clip[][] = [];
        const session = new Session({
            fs,
            applyChannelPolicy: async (clips) => {
                seen.push(clips);
                return 7;
            },
        });
        expect(await session.applyChannelPolicy([clip])).toBe(7);
        expect(seen).toEqual([[clip]]);
        expect(clip.takes[0].channel_mode).toBe(0);
    });
});
