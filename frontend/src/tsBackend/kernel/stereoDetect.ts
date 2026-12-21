/**
 * Port of `stereo_detect.rs`: whether a stereo source's L/R are effectively identical (fake
 * stereo, foldable to mono without loss), with the verdict cache.
 *
 * WAV files hound can read are sampled here, window by window, through `HostFs.readRange`
 * (the same seek and sample iteration as hound). Other containers are decoded by the host
 * (`HostFs.readAudioWindows`, Symphonia in the kernel); a host without it leaves them
 * undecided (`unknown`), which the policy treats as "unreadable this time".
 */

import { computeFileFingerprint } from "./fileMeta.ts";
import type { HostFs } from "./host.ts";
import { f32 } from "./numeric.ts";

export type ChannelVerdict = "mono" | "true_stereo" | "fake_stereo" | "unknown";

/** `DetectOptions`: sampling parameters (numbers only; the mode is the policy's). */
export interface DetectOptions {
    windowSec: number;
    /** Number of sampling windows; 0 scans the whole region. */
    windowCount: number;
    /** Per-sample absolute-difference tolerance (f32, full scale 1). */
    tolerance: number;
    /** Decode budget (seconds) for non-WAV containers; part of the signature. */
    containerBudgetSec: number;
}

/** Background scans and project migration: 30 minutes. */
export const DEFAULT_CONTAINER_BUDGET_SEC = 1800.0;
/** Paths where the user is waiting (import). */
export const IMPORT_CONTAINER_BUDGET_SEC = 30.0;
/** 1% of full scale (about -40 dBFS). */
export const DEFAULT_TOLERANCE = f32(0.01);

export const DEFAULT_DETECT_OPTIONS: DetectOptions = {
    windowSec: 0.25,
    windowCount: 12,
    tolerance: DEFAULT_TOLERANCE,
    containerBudgetSec: DEFAULT_CONTAINER_BUDGET_SEC,
};

const clampF = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), hi);

/** `DetectOptions::normalized`. */
export function normalizeDetectOptions(o: DetectOptions): DetectOptions {
    return {
        windowSec: Number.isFinite(o.windowSec) ? clampF(o.windowSec, 0.05, 5.0) : 0.25,
        windowCount: Math.min(o.windowCount, 256),
        tolerance: Number.isFinite(o.tolerance)
            ? clampF(f32(o.tolerance), 0.0, 1.0)
            : DEFAULT_TOLERANCE,
        containerBudgetSec: Number.isFinite(o.containerBudgetSec)
            ? clampF(o.containerBudgetSec, 0.0, DEFAULT_CONTAINER_BUDGET_SEC)
            : DEFAULT_CONTAINER_BUDGET_SEC,
    };
}

/** `DetectOptions::with_container_budget_sec`. */
export function withContainerBudget(o: DetectOptions, sec: number): DetectOptions {
    return normalizeDetectOptions({ ...o, containerBudgetSec: sec });
}

const FNV_OFFSET = 14695981039346656037n;
const FNV_PRIME = 1099511628211n;
const U64 = (1n << 64n) - 1n;

/** `DetectOptions::signature`: FNV-1a 64 over the normalized fields' bit patterns. */
export function detectSignature(o: DetectOptions): bigint {
    const n = normalizeDetectOptions(o);
    const bytes = new Uint8Array(28);
    const view = new DataView(bytes.buffer);
    view.setFloat64(0, n.windowSec, true);
    view.setBigUint64(8, BigInt(n.windowCount), true);
    view.setFloat32(16, n.tolerance, true);
    view.setFloat64(20, n.containerBudgetSec, true);
    let h = FNV_OFFSET;
    for (const b of bytes) h = ((h ^ BigInt(b)) * FNV_PRIME) & U64;
    return h;
}

// ── Pure detection core ──────────────────────────────────────────────────────────────────

/** `VerdictDetail`: the verdict and its evidence (cached together). */
export interface VerdictDetail {
    verdict: ChannelVerdict;
    framesCompared: number;
    violatingFrames: number;
    /** f32. */
    maxAbsDiff: number;
}

export const bareDetail = (verdict: ChannelVerdict): VerdictDetail => ({
    verdict,
    framesCompared: 0,
    violatingFrames: 0,
    maxAbsDiff: 0,
});

/** `DiffAcc`: per-frame |L-R| over tolerance vetoes folding. */
class DiffAcc {
    frames = 0;
    violating = 0;
    maxAbsDiff = 0;

    push(l: number, r: number, tolerance: number): void {
        this.frames += 1;
        const diff = Math.abs(f32(l - r));
        if (diff > tolerance) this.violating += 1;
        if (diff > this.maxAbsDiff) this.maxAbsDiff = diff;
    }
}

/** `compare_frames`: L/R of interleaved PCM over frames `[first, last)`. */
function compareFrames(
    pcm: ArrayLike<number>,
    channels: number,
    first: number,
    last: number,
    tolerance: number,
    acc: DiffAcc,
): void {
    for (let f = first; f < last; f++) {
        const base = f * channels;
        if (base + 1 >= pcm.length) break;
        acc.push(pcm[base], pcm[base + 1], tolerance);
    }
}

function finalize(acc: DiffAcc): VerdictDetail {
    return {
        verdict: acc.frames === 0 ? "unknown" : acc.violating === 0 ? "fake_stereo" : "true_stereo",
        framesCompared: acc.frames,
        violatingFrames: acc.violating,
        maxAbsDiff: acc.maxAbsDiff,
    };
}

/** `degrade_incomplete`: an incompletely examined region never folds. */
function degradeIncomplete(d: VerdictDetail): VerdictDetail {
    return d.verdict === "fake_stereo" ? bareDetail("unknown") : d;
}

/**
 * `sample_windows`: `[start, len]` frame windows within `frames`: one covering everything
 * (no sampling, or the windows would cover it anyway), else `windowCount` windows spread
 * evenly with the last right-aligned to the end.
 */
export function sampleWindows(
    frames: number,
    sampleRate: number,
    opts: DetectOptions,
): Array<[number, number]> {
    if (frames === 0) return [];
    if (opts.windowCount === 0) return [[0, frames]];
    const sr = sampleRate === 0 ? 44_100 : sampleRate;
    const win = Math.max(Math.round(opts.windowSec * sr), 1);
    const count = Math.max(opts.windowCount, 1);
    if (win >= frames || count === 1) return [[0, frames]];
    const span = frames - win;
    const out: Array<[number, number]> = [];
    let lastStart: number | null = null;
    for (let i = 0; i < count; i++) {
        const start = Math.floor((span * i) / (count - 1));
        if (lastStart === start) continue;
        lastStart = start;
        out.push([start, win]);
    }
    return out;
}

const roundAway = (v: number) => Math.sign(v) * Math.round(Math.abs(v));

/** `quantize_region`: source seconds to whole milliseconds; non-finite ends become 0. */
export function quantizeRegion(region: Region): [number, number] | null {
    if (region === null) return null;
    const q = (v: number) => (Number.isFinite(v) ? roundAway(v * 1000) + 0 : 0);
    return [q(region[0]), q(region[1])];
}

/** A source-domain seconds region; `null` is the whole file. */
export type Region = readonly [number, number] | null;

/** `resolve_region`: seconds to a frame range clamped to `[0, totalFrames]`. */
export function resolveRegion(
    region: Region,
    totalFrames: number,
    sampleRate: number,
): [number, number] {
    const sr = Math.max(sampleRate, 1);
    const [startSec, endSec] = region ?? [0, totalFrames / sr];
    const toFrame = (sec: number) =>
        Number.isFinite(sec) && sec > 0 ? Math.max(Math.round(sec * sr), 0) : 0;
    const start = Math.min(toFrame(startSec), totalFrames);
    const end = Math.max(Math.min(toFrame(endSec), totalFrames), start);
    return [start, end];
}

/**
 * `plan_region_windows`: absolute-frame windows for one region; windows past the file or
 * ending beyond the budget are dropped and mark the region truncated.
 */
export function planRegionWindows(
    regionStart: number,
    regionEnd: number,
    totalFrames: number,
    budgetFrames: number,
    sampleRate: number,
    opts: DetectOptions,
): { windows: Array<[number, number]>; truncated: boolean } {
    const regionFrames = Math.max(regionEnd - regionStart, 0);
    const windows: Array<[number, number]> = [];
    let truncated = false;
    if (regionFrames === 0) return { windows, truncated };
    for (const [offset, winLen] of sampleWindows(regionFrames, sampleRate, opts)) {
        const start = regionStart + offset;
        if (start >= totalFrames) {
            truncated = true;
            continue;
        }
        const len = Math.min(winLen, totalFrames - start);
        if (len === 0) continue;
        if (start + len > budgetFrames) {
            truncated = true;
            continue;
        }
        windows.push([start, len]);
    }
    return { windows, truncated };
}

// ── Verdict cache ────────────────────────────────────────────────────────────────────────

/** `VERDICT_CACHE_CAPACITY`: cleared wholesale when full. */
const VERDICT_CACHE_CAPACITY = 4096;

/** `VerdictKey` fields, as one string. */
function verdictKey(
    path: string,
    fingerprint: bigint,
    channels: number,
    sampleRate: number,
    region: Region,
    opts: DetectOptions,
): string {
    return JSON.stringify([
        path.replaceAll("\\", "/").toLowerCase(),
        fingerprint.toString(),
        channels,
        sampleRate,
        quantizeRegion(region),
        detectSignature(opts).toString(),
    ]);
}

/** The process-wide verdict cache (`verdict_cache`). */
export class VerdictCache {
    private readonly map = new Map<string, VerdictDetail>();

    get(key: string): VerdictDetail | undefined {
        return this.map.get(key);
    }

    put(key: string, detail: VerdictDetail): void {
        if (this.map.size >= VERDICT_CACHE_CAPACITY && !this.map.has(key)) this.map.clear();
        this.map.set(key, detail);
    }

    get size(): number {
        return this.map.size;
    }
}

export const VERDICT_CACHE = new VerdictCache();

// ── Media files ──────────────────────────────────────────────────────────────────────────

/** Decoded PCM windows from the host's media decoder. */
export interface AudioWindows {
    /** Per requested window: interleaved samples and their channel count, or `null`. */
    pcm: Array<{ samples: ArrayLike<number>; channels: number } | null>;
    /** Seek mode: the frame each window actually started at (`null` = not reached). */
    starts?: Array<number | null>;
}

/**
 * The host's media decoder (`media::visit_media_audio_windows{,_by_seek}`):
 * - `seek`: seek to each window, decoding at most `decodeCap` frames per window; `null` when
 *   seeking isn't possible;
 * - `sequential`: decode from the start up to `decodeLimit` frames, harvesting windows on the
 *   way; windows not reached stay `null` (`null` overall when nothing decodes).
 */
export type ReadAudioWindows = (
    path: string,
    windows: ReadonlyArray<readonly [number, number]>,
    mode: { kind: "seek"; decodeCap: number } | { kind: "sequential"; decodeLimit: number },
) => Promise<AudioWindows | null>;

/** `verdict_for_file_detailed`. */
export async function verdictForFile(
    fs: HostFs,
    path: string,
    region: Region,
    opts: DetectOptions,
    cache: VerdictCache = VERDICT_CACHE,
): Promise<VerdictDetail> {
    const [detail] = await verdictForRegions(fs, path, [region], opts, cache);
    return detail ?? bareDetail("unknown");
}

/**
 * `verdict_for_regions_detailed`: one verdict per region of one file, sharing the I/O; cache
 * hits first, decisive verdicts cached (never with an unreadable fingerprint or header).
 */
export async function verdictForRegions(
    fs: HostFs,
    path: string,
    regions: readonly Region[],
    options: DetectOptions,
    cache: VerdictCache = VERDICT_CACHE,
): Promise<VerdictDetail[]> {
    const opts = normalizeDetectOptions(options);
    const out = regions.map(() => bareDetail("unknown"));
    if (regions.length === 0 || !(await fs.exists(path))) return out;

    const header = (await fs.audioHeader?.(path)) ?? null;
    const fingerprint = await computeFileFingerprint(fs, path);
    const keyOf =
        header !== null && fingerprint !== null
            ? (region: Region) =>
                  verdictKey(path, fingerprint, header.channels, header.sample_rate, region, opts)
            : null;

    const pendingIndices: number[] = [];
    const pendingRegions: Region[] = [];
    regions.forEach((region, i) => {
        const hit = keyOf === null ? undefined : cache.get(keyOf(region));
        if (hit !== undefined) out[i] = hit;
        else {
            pendingIndices.push(i);
            pendingRegions.push(region);
        }
    });
    if (pendingIndices.length === 0) return out;

    const details =
        (/\.wav$/i.test(path) ? await analyzeWavRegions(fs, path, pendingRegions, opts) : null) ??
        (await analyzeOtherContainerRegions(fs, path, pendingRegions, opts));

    pendingIndices.forEach((i, k) => {
        const detail = details[k] ?? bareDetail("unknown");
        out[i] = detail;
        if (detail.verdict !== "unknown" && keyOf !== null)
            cache.put(keyOf(pendingRegions[k]), detail);
    });
    return out;
}

// ── WAV (hound) ──────────────────────────────────────────────────────────────────────────

interface WavLayout {
    format: "int" | "float";
    channels: number;
    sampleRate: number;
    bits: number;
    bytesPerSample: number;
    dataOffset: number;
    numSamples: number;
}

const PCM_GUID_TAIL = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/** `WavReader::new`'s header checks (`read_wave_header`, `read_until_data`, the fmt forms). */
async function readWavLayout(fs: HostFs, path: string): Promise<WavLayout | null> {
    const head = await fs.readRange(path, 0, 12);
    const tag = (b: Uint8Array, at: number) => String.fromCharCode(...b.subarray(at, at + 4));
    if (head === null || head.length < 12 || tag(head, 0) !== "RIFF" || tag(head, 8) !== "WAVE")
        return null;
    let at = 12;
    let fmt: Omit<WavLayout, "dataOffset" | "numSamples"> | null = null;
    for (;;) {
        const chunk = await fs.readRange(path, at, 8);
        if (chunk === null || chunk.length < 8) return null;
        const len = new DataView(chunk.buffer, chunk.byteOffset).getUint32(4, true);
        const id = tag(chunk, 0);
        const body = at + 8;
        if (id === "fmt ") {
            const b = await fs.readRange(path, body, Math.min(len, 40));
            if (b === null || len < 16 || b.length < 16) return null;
            fmt = parseFmt(b, len);
            if (fmt === null) return null;
            // hound reads exactly the struct: an extensible chunk is 40 bytes whatever its
            // length says; other chunks are skipped without padding.
            at =
                body +
                (new DataView(b.buffer, b.byteOffset).getUint16(0, true) === 0xfffe ? 40 : len);
        } else if (id === "fact") {
            at = body + 4;
        } else if (id === "data") {
            if (fmt === null) return null;
            const numSamples = Math.floor(len / fmt.bytesPerSample);
            if (numSamples * fmt.bytesPerSample !== len || numSamples % fmt.channels !== 0)
                return null;
            return { ...fmt, dataOffset: body, numSamples };
        } else at = body + len;
    }
}

function parseFmt(b: Uint8Array, len: number): Omit<WavLayout, "dataOffset" | "numSamples"> | null {
    const view = new DataView(b.buffer, b.byteOffset, b.byteLength);
    const formatTag = view.getUint16(0, true);
    const channels = view.getUint16(2, true);
    const sampleRate = view.getUint32(4, true);
    const bytesPerSec = view.getUint32(8, true);
    const blockAlign = view.getUint16(12, true);
    let bits = view.getUint16(14, true);
    if (channels === 0) return null;
    const bytesPerSample = Math.floor(blockAlign / channels);
    if (bits > bytesPerSample * 8) return null;
    if (bytesPerSec !== blockAlign * sampleRate) return null;
    if (bits % 8 !== 0 || bits === 0) return null;
    let format: "int" | "float" = "int";
    if (formatTag === 1) {
        if (len !== 16 && len !== 18 && len !== 40) return null;
        if (len !== 16 && bits !== 8 && bits !== 16 && bits !== 24) return null;
    } else if (formatTag === 3) {
        if (len !== 16 && len !== 18) return null;
        if (len === 18 && (b.length < 18 || view.getUint16(16, true) !== 0)) return null;
        if (bits !== 32) return null;
        format = "float";
    } else if (formatTag === 0xfffe) {
        if (len < 40 || b.length < 40 || view.getUint16(16, true) !== 22) return null;
        const valid = view.getUint16(18, true);
        const sub = view.getUint16(24, true);
        if (!PCM_GUID_TAIL.every((v, i) => b[26 + i] === v) || (sub !== 1 && sub !== 3))
            return null;
        if (valid > 0) bits = valid;
        format = sub === 3 ? "float" : "int";
    } else return null;
    return { format, channels, sampleRate, bits, bytesPerSample };
}

/** hound's `Sample::read` for i16 / i32 / f32; `null` for the (bytes, bits) it refuses. */
function sampleReader(layout: WavLayout): ((v: DataView, at: number) => number) | null {
    const { format, bits, bytesPerSample: bytes } = layout;
    if (format === "float")
        return bytes === 4 && bits === 32 ? (v, at) => v.getFloat32(at, true) : null;
    if (bits === 16 && bytes === 2) {
        const scale = f32(1 / 32767);
        return (v, at) => f32(v.getInt16(at, true) * scale);
    }
    if (bits === 24 && (bytes === 3 || bytes === 4)) {
        const scale = f32(1 / (1 << 23));
        return (v, at) => {
            const raw = v.getUint8(at) | (v.getUint8(at + 1) << 8) | (v.getUint8(at + 2) << 16);
            return f32(((raw << 8) >> 8) * scale);
        };
    }
    if (bits === 32 && bytes === 4) {
        const scale = f32(1 / 2147483647);
        return (v, at) => f32(f32(v.getInt32(at, true)) * scale);
    }
    return null;
}

/**
 * `analyze_wav_regions`: `null` when hound can't open the file or its sample format (the
 * caller falls back to the container path).
 */
async function analyzeWavRegions(
    fs: HostFs,
    path: string,
    regions: readonly Region[],
    opts: DetectOptions,
): Promise<VerdictDetail[] | null> {
    const layout = await readWavLayout(fs, path);
    if (layout === null) return null;
    const { format, bits } = layout;
    const readable =
        (format === "int" && (bits === 16 || bits === 24 || bits === 32)) ||
        (format === "float" && bits === 32);
    if (!readable) return null;
    if (layout.channels < 2) return regions.map(() => bareDetail("mono"));
    const totalFrames = Math.floor(layout.numSamples / layout.channels);
    if (totalFrames === 0) return regions.map(() => bareDetail("unknown"));
    const reader = new WavCursor(fs, path, layout);
    const out: VerdictDetail[] = [];
    for (const region of regions)
        out.push(await analyzeWavRegion(reader, totalFrames, layout.sampleRate, region, opts));
    return out;
}

/** hound's reader position: `seek` moves by `bits / 8` bytes per sample, reads by the block. */
class WavCursor {
    private byte: number;
    private samplesRead = 0;
    private readonly read: ((v: DataView, at: number) => number) | null;
    private readonly fs: HostFs;
    private readonly path: string;
    readonly layout: WavLayout;

    constructor(fs: HostFs, path: string, layout: WavLayout) {
        this.fs = fs;
        this.path = path;
        this.layout = layout;
        this.byte = layout.dataOffset;
        this.read = sampleReader(layout);
    }

    seek(frame: number): void {
        const position = frame * this.layout.channels;
        this.byte += (position - this.samplesRead) * (this.layout.bits / 8);
        this.samplesRead = position;
    }

    /** `read_window`: up to `frames` frames, first two channels kept; `[]` on nothing read. */
    async window(frames: number): Promise<number[]> {
        const { channels, bytesPerSample, numSamples } = this.layout;
        const out: number[] = [];
        if (this.read === null) return out;
        const wanted = Math.min(frames * channels, Math.max(numSamples - this.samplesRead, 0));
        const bytes = await this.fs.readRange(this.path, this.byte, wanted * bytesPerSample);
        const view =
            bytes === null ? null : new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
        const available = view === null ? 0 : Math.floor(view.byteLength / bytesPerSample);
        let k = 0;
        // `iter_next`: None past the data, Err on a short read (the sample is still counted).
        const next = (): number | null | "err" => {
            if (this.samplesRead >= numSamples) return null;
            this.samplesRead += 1;
            this.byte += bytesPerSample;
            const i = k++;
            return i < available ? this.read!(view!, i * bytesPerSample) : "err";
        };
        for (let f = 0; f < frames; f++) {
            const l = next();
            if (l === null) break;
            const r = next();
            if (r === null || l === "err" || r === "err") break;
            for (let c = 2; c < channels; c++) if (next() === null) break;
            out.push(l, r);
        }
        return out;
    }
}

/** `analyze_wav_region`. */
async function analyzeWavRegion(
    reader: WavCursor,
    totalFrames: number,
    sampleRate: number,
    region: Region,
    opts: DetectOptions,
): Promise<VerdictDetail> {
    const [regionStart, regionEnd] = resolveRegion(region, totalFrames, sampleRate);
    const regionFrames = Math.max(regionEnd - regionStart, 0);
    if (regionFrames === 0) return bareDetail("unknown");
    const acc = new DiffAcc();
    let complete = true;
    for (const [offset, winLen] of sampleWindows(regionFrames, sampleRate, opts)) {
        const start = Math.min(regionStart + offset, Math.max(totalFrames - 1, 0));
        const len = Math.min(winLen, totalFrames - start);
        if (len === 0) continue;
        reader.seek(start);
        const scratch = await reader.window(len);
        if (scratch.length === 0) {
            complete = false;
            break;
        }
        compareFrames(scratch, 2, 0, scratch.length / 2, opts.tolerance, acc);
    }
    const detail = finalize(acc);
    return complete ? detail : degradeIncomplete(detail);
}

// ── Other containers (host decoder) ──────────────────────────────────────────────────────

interface ContainerPlan {
    windows: Array<[number, number]>;
    regionWindows: number[][];
    regionTruncated: boolean[];
}

/** `plan_container_regions`. */
function planContainerRegions(
    regions: readonly Region[],
    totalFrames: number,
    budgetFrames: number,
    sampleRate: number,
    opts: DetectOptions,
): ContainerPlan {
    const plan: ContainerPlan = { windows: [], regionWindows: [], regionTruncated: [] };
    for (const region of regions) {
        const [start, end] = resolveRegion(region, totalFrames, sampleRate);
        const planned = planRegionWindows(start, end, totalFrames, budgetFrames, sampleRate, opts);
        const indices: number[] = [];
        for (const w of planned.windows) {
            indices.push(plan.windows.length);
            plan.windows.push(w);
        }
        plan.regionWindows.push(indices);
        plan.regionTruncated.push(planned.truncated);
    }
    return plan;
}

/** `aggregate_region_windows`. */
function aggregateRegionWindows(
    plan: ContainerPlan,
    harvested: AudioWindows["pcm"],
    regionCount: number,
    tolerance: number,
): VerdictDetail[] {
    const out = Array.from({ length: regionCount }, () => bareDetail("unknown"));
    plan.regionWindows.forEach((indices, r) => {
        if (indices.length === 0) return;
        const acc = new DiffAcc();
        let complete = true;
        for (const w of indices) {
            const slot = harvested[w] ?? null;
            if (slot === null) complete = false;
            else {
                const ch = Math.max(slot.channels, 1);
                compareFrames(
                    slot.samples,
                    ch,
                    0,
                    Math.floor(slot.samples.length / ch),
                    tolerance,
                    acc,
                );
            }
        }
        const detail = finalize(acc);
        out[r] = complete && !plan.regionTruncated[r] ? detail : degradeIncomplete(detail);
    });
    return out;
}

/** `SEEK_PRIMING_SEC`: decoder warm-up after a seek. */
const SEEK_PRIMING_SEC = 0.3;

/** `analyze_container_regions_by_seek`: all windows land within one window length, or `null`. */
async function analyzeContainerRegionsBySeek(
    decode: ReadAudioWindows,
    path: string,
    regions: readonly Region[],
    opts: DetectOptions,
    totalFrames: number,
    sampleRate: number,
    budgetFrames: number,
): Promise<VerdictDetail[] | null> {
    const plan = planContainerRegions(
        regions,
        totalFrames,
        Number.MAX_SAFE_INTEGER,
        sampleRate,
        opts,
    );
    if (plan.windows.length === 0) return null;
    const windowFrames = Math.max(Math.round(opts.windowSec * sampleRate), 1);
    const primingFrames = Math.max(Math.round(SEEK_PRIMING_SEC * sampleRate), 1);
    if ((windowFrames + primingFrames) * plan.windows.length > budgetFrames) return null;
    const decodeCap = windowFrames + windowFrames + primingFrames * 2;
    const got = await decode(path, plan.windows, { kind: "seek", decodeCap });
    if (got === null) return null;
    for (let i = 0; i < plan.windows.length; i++) {
        const landed = got.starts?.[i] ?? null;
        if (landed === null || landed > plan.windows[i][0] + windowFrames) return null;
    }
    return aggregateRegionWindows(plan, got.pcm, regions.length, opts.tolerance);
}

/** `analyze_other_container_regions`: seek sampling first, else one bounded sequential pass. */
async function analyzeOtherContainerRegions(
    fs: HostFs,
    path: string,
    regions: readonly Region[],
    opts: DetectOptions,
): Promise<VerdictDetail[]> {
    const unknown = () => regions.map(() => bareDetail("unknown"));
    const header = (await fs.audioHeader?.(path)) ?? null;
    if (header === null) return unknown();
    if (header.channels < 2) return regions.map(() => bareDetail("mono"));
    const sampleRate = header.sample_rate === 0 ? 44_100 : header.sample_rate;
    const totalFrames =
        header.total_frames > 0
            ? header.total_frames
            : Number.isFinite(header.duration_sec) && header.duration_sec > 0
              ? Math.round(header.duration_sec * sampleRate)
              : 0;
    if (totalFrames === 0) return unknown();
    const decode = fs.readAudioWindows;
    if (decode === undefined) return unknown();
    const budgetFrames = Math.max(Math.round(opts.containerBudgetSec * sampleRate), 1);

    const bySeek = await analyzeContainerRegionsBySeek(
        (p, w, m) => decode.call(fs, p, w, m),
        path,
        regions,
        opts,
        totalFrames,
        sampleRate,
        budgetFrames,
    );
    if (bySeek !== null) return bySeek;

    const plan = planContainerRegions(regions, totalFrames, budgetFrames, sampleRate, opts);
    if (plan.windows.length === 0) return unknown();
    const decodeLimit = Math.min(Math.max(...plan.windows.map(([s, l]) => s + l)), budgetFrames);
    const got = await decode.call(fs, path, plan.windows, { kind: "sequential", decodeLimit });
    return aggregateRegionWindows(plan, got?.pcm ?? [], regions.length, opts.tolerance);
}
