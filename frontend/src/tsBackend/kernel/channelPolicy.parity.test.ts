/**
 * Replays `ts-port/channel-policy.json` (written by the kernel's `tests/ts_port_channel_policy.rs`
 * over the WAVs of `ts-port/channel/`): fake-stereo verdicts, option signatures, the grouped
 * scan, its resolutions and the policy on takes must come out the same.
 *
 * The 8-bit WAV is one hound refuses, so the kernel decodes it with Symphonia; here a small
 * 8-bit decoder stands in as the host's `readAudioWindows` (exact seeks, a sequential pass that
 * stops at its limit). Its L/R are identical, so only the window planning shows in the result.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/channel-policy.json?raw";
import type { ChannelDecisionRecord } from "../serde/kernelTypes.gen.ts";
import {
    applyPolicyToClips,
    type ChannelImportPolicy,
    type ChannelResolution,
    DEFAULT_CHANNEL_IMPORT_POLICY,
    precomputeDecisionsGrouped,
    type ScanRequest,
    scanSourcesGrouped,
} from "./channelPolicy.ts";
import { memoryFs, type MemoryFs } from "./memoryFs.ts";
import {
    DEFAULT_DETECT_OPTIONS,
    type DetectOptions,
    detectSignature,
    normalizeDetectOptions,
    quantizeRegion,
    type ReadAudioWindows,
    type Region,
    VerdictCache,
    type VerdictDetail,
    verdictForRegions,
} from "./stereoDetect.ts";
import { FIXTURES, seed } from "./testing/parityTrace.ts";

type Op = Record<string, unknown> & { op: string };
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: unknown[] };
const DIR = `${FIXTURES}/ts-port/channel`;

/** Symphonia's stand-in for 8-bit PCM WAVs: u8 samples centred on 128. */
function eightBitDecoder(fs: MemoryFs): ReadAudioWindows {
    return async (path, windows, mode) => {
        const size = (await fs.stat(path))?.size ?? 0;
        const bytes = await fs.readRange(path, 0, size);
        if (bytes === null) return null;
        const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
        if (view.getUint16(20, true) !== 1 || view.getUint16(34, true) !== 8) return null;
        const channels = view.getUint16(22, true);
        const data = 44;
        const frames = view.getUint32(40, true) / channels;
        const pcm = windows.map(([start, len]) => {
            const end = Math.min(start + len, frames);
            if (mode.kind === "sequential" && start + len > mode.decodeLimit) return null;
            const samples: number[] = [];
            for (let i = start * channels; i < end * channels; i++)
                samples.push((bytes[data + i] - 128) / 128);
            return { samples, channels };
        });
        return { pcm, starts: windows.map(([start]) => start) };
    };
}

async function fixtureFs(): Promise<MemoryFs> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readdirSync(path: string): string[];
        readFileSync(path: string): Uint8Array;
    };
    const root = new URL(
        "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/channel/",
        import.meta.url,
    ).pathname;
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    for (const name of nodeFs.readdirSync(root))
        if (name.endsWith(".wav"))
            fs.writeFile(`${DIR}/${name}`, new Uint8Array(nodeFs.readFileSync(root + name)));
    return Object.assign(fs, { readAudioWindows: eightBitDecoder(fs) });
}

const num = (v: unknown): number =>
    v === "NaN" ? NaN : v === "inf" ? Infinity : v === "-inf" ? -Infinity : (v as number);

function opts(v: Record<string, unknown>): DetectOptions {
    const d = DEFAULT_DETECT_OPTIONS;
    return {
        windowSec: "windowSec" in v ? num(v.windowSec) : d.windowSec,
        windowCount: "windowCount" in v ? (v.windowCount as number) : d.windowCount,
        tolerance: "tolerance" in v ? Math.fround(num(v.tolerance)) : d.tolerance,
        containerBudgetSec:
            "containerBudgetSec" in v ? num(v.containerBudgetSec) : d.containerBudgetSec,
    };
}

function policy(v: Record<string, unknown>): ChannelImportPolicy {
    return {
        ...DEFAULT_CHANNEL_IMPORT_POLICY,
        ...("mode" in v ? { mode: v.mode as string } : {}),
        ...("monoTargetMode" in v ? { monoTargetMode: v.monoTargetMode as number } : {}),
        ...("windowCount" in v ? { windowCount: v.windowCount as number } : {}),
        ...("tolerance" in v ? { tolerance: Math.fround(num(v.tolerance)) } : {}),
    };
}

const region = (v: unknown): Region => (Array.isArray(v) ? [num(v[0]), num(v[1])] : null);
const file = (f: unknown) => (typeof f === "string" ? `${DIR}/${f}` : null);

function requests(v: unknown): ScanRequest[] {
    return (v as Array<Record<string, unknown>>).map((r) => ({
        sourcePath: file(r.file),
        sourceChannels: (r.channels as number | null) ?? null,
        region: region(r.region),
    }));
}

const detail = (d: VerdictDetail) => [d.verdict, d.framesCompared, d.violatingFrames, d.maxAbsDiff];

const record = (r: ChannelDecisionRecord | null) =>
    r === null
        ? null
        : [
              r.origin,
              r.verdict,
              r.chosen_mode,
              r.fingerprint?.toString() ?? null,
              r.policy_sig.toString(),
              r.region_q,
          ];

const resolution = (r: ChannelResolution) => ({ mode: r.mode, record: record(r.record) });

async function run(fs: MemoryFs, cache: VerdictCache, op: Op): Promise<unknown> {
    const env = { fs, cache };
    switch (op.op) {
        case "sig": {
            const o = opts(op.opts as Record<string, unknown>);
            const n = normalizeDetectOptions(o);
            return {
                sig: detectSignature(o).toString(),
                normalized: [n.windowSec, n.windowCount, n.tolerance, n.containerBudgetSec],
            };
        }
        case "quantize":
            return (op.regions as unknown[]).map((r) => quantizeRegion(region(r)));
        case "verdicts": {
            const regions = (op.regions as unknown[]).map(region);
            const details = await verdictForRegions(
                fs,
                file(op.file)!,
                regions,
                opts(op.opts as Record<string, unknown>),
                cache,
            );
            return details.map(detail);
        }
        case "scan":
            return scanSourcesGrouped(
                env,
                requests(op.requests),
                DEFAULT_CHANNEL_IMPORT_POLICY,
                opts(op.opts as Record<string, unknown>),
            );
        case "grouped": {
            const out = await precomputeDecisionsGrouped(
                env,
                requests(op.requests),
                policy(op.policy as Record<string, unknown>),
            );
            return out.map(resolution);
        }
        case "takes": {
            const base = await seed();
            const clip = structuredClone(base.clips[0]);
            const template = clip.takes[0];
            clip.takes = (op.takes as Array<Record<string, unknown>>).map((t) => ({
                ...structuredClone(template),
                source_path: file(t.file),
                source_start_sec: num(t.start),
                source_end_sec: num(t.end),
                source_channels: (t.channels as number | null) ?? null,
                source_file_fingerprint:
                    typeof t.fingerprint === "string" ? BigInt(t.fingerprint) : null,
                channel_mode: t.mode as number,
                channel_decision: null,
            }));
            const changed = await applyPolicyToClips(
                env,
                [clip],
                policy(op.policy as Record<string, unknown>),
            );
            return {
                changed,
                takes: clip.takes.map((t) => [t.channel_mode, record(t.channel_decision)]),
            };
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("channel import policy", () => {
    it("replays the kernel's verdicts, scans and decisions", async () => {
        const fs = await fixtureFs();
        const cache = new VerdictCache();
        for (const [i, op] of fixture.script.entries()) {
            const actual = JSON.parse(JSON.stringify(await run(fs, cache, op))) as unknown;
            expect(actual, `step ${i} (${op.op} ${String(op.file ?? "")})`).toEqual(
                fixture.trace[i],
            );
        }
        // Decisive verdicts were cached; a second pass, served from the cache, agrees.
        expect(cache.size).toBeGreaterThan(0);
        for (const [i, op] of fixture.script.entries()) {
            const again = JSON.parse(JSON.stringify(await run(fs, cache, op))) as unknown;
            expect(again, `cached step ${i}`).toEqual(fixture.trace[i]);
        }
    });
});
