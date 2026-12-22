/**
 * Port of `channel_policy.rs`, `channel_decision.rs` and `config/settings/channel_import.rs`:
 * the media-import channel policy (`ui.channelImportPolicy`) turned into a take's
 * `channel_mode` plus a decision record. Fake-stereo detection is `stereoDetect.ts`.
 *
 * The kernel runs the decoding part outside the timeline lock; here it is simply awaited
 * before the takes are touched.
 */

import type { ChannelDecisionRecord, Clip, ClipTake } from "../serde/kernelTypes.gen.ts";
import { normalizeChannelModeRaw } from "./channelMode.ts";
import type { HostFs } from "./host.ts";
import { f32 } from "./numeric.ts";
import {
    DEFAULT_CONTAINER_BUDGET_SEC,
    DEFAULT_TOLERANCE,
    detectSignature,
    IMPORT_CONTAINER_BUDGET_SEC,
    normalizeDetectOptions,
    quantizeRegion,
    type DetectOptions,
    type Region,
    VERDICT_CACHE,
    type VerdictCache,
    verdictForRegions,
    withContainerBudget,
} from "./stereoDetect.ts";

// ── Policy (config) ──────────────────────────────────────────────────────────────────────

export type ChannelImportMode = "smart" | "alwaysMono" | "off";

/** `ChannelImportPolicy`, camelCase as in `ui.channelImportPolicy`. */
export interface ChannelImportPolicy {
    mode: string;
    windowSec: number;
    windowCount: number;
    tolerance: number;
    /** 2 mix, 3 left, 4 right. */
    monoTargetMode: number;
    toleranceVersion: number;
}

export const CHANNEL_TOLERANCE_VERSION = 1;

export const DEFAULT_CHANNEL_IMPORT_POLICY: ChannelImportPolicy = {
    mode: "smart",
    windowSec: 0.25,
    windowCount: 12,
    tolerance: DEFAULT_TOLERANCE,
    monoTargetMode: 2,
    toleranceVersion: CHANNEL_TOLERANCE_VERSION,
};

/** `ChannelImportPolicy::normalized`. */
export function normalizePolicy(p: ChannelImportPolicy): ChannelImportPolicy {
    const tolerance = f32(p.tolerance);
    return {
        mode: p.mode === "smart" || p.mode === "alwaysMono" || p.mode === "off" ? p.mode : "smart",
        windowSec: Number.isFinite(p.windowSec) ? Math.min(Math.max(p.windowSec, 0.05), 5.0) : 0.25,
        windowCount: Math.min(p.windowCount, 256),
        tolerance: Number.isFinite(tolerance)
            ? Math.min(Math.max(tolerance, 0), 1)
            : DEFAULT_TOLERANCE,
        monoTargetMode: p.monoTargetMode >= 2 && p.monoTargetMode <= 4 ? p.monoTargetMode : 2,
        toleranceVersion: p.toleranceVersion,
    };
}

/** `ChannelImportPolicy::detect_options`: the background-scan budget. */
export function policyDetectOptions(p: ChannelImportPolicy): DetectOptions {
    const n = normalizePolicy(p);
    return normalizeDetectOptions({
        windowSec: n.windowSec,
        windowCount: n.windowCount,
        tolerance: n.tolerance,
        containerBudgetSec: DEFAULT_CONTAINER_BUDGET_SEC,
    });
}

// ── Decision records ─────────────────────────────────────────────────────────────────────

export const ORIGIN_AUTO = 0;
export const ORIGIN_USER = 1;
export const VERDICT_MONO = 0;
export const VERDICT_TRUE_STEREO = 1;
export const VERDICT_FAKE_STEREO = 2;
export const VERDICT_PENDING = 3;
export const VERDICT_USER = 4;
export const VERDICT_FORCED_MONO = 5;

/** `ChannelDecisionRecord::auto`. */
export function autoRecord(
    verdict: number,
    fingerprint: bigint | null,
    policySig: bigint,
    regionQ: [number, number] | null,
): ChannelDecisionRecord {
    return {
        origin: ORIGIN_AUTO,
        verdict,
        chosen_mode: null,
        fingerprint,
        policy_sig: policySig,
        region_q: regionQ,
    };
}

const sameRegionQ = (a: [number, number] | null, b: [number, number] | null) =>
    a === null || b === null ? a === b : a[0] === b[0] && a[1] === b[1];

/** `ChannelDecisionRecord::is_authoritative_for`. */
export function isAuthoritativeFor(
    r: ChannelDecisionRecord,
    fingerprint: bigint | null,
    policySig: bigint,
    regionQ: [number, number] | null,
): boolean {
    if (r.origin === ORIGIN_USER) return false;
    if (r.origin === ORIGIN_AUTO && r.verdict === VERDICT_PENDING) return false;
    if (r.fingerprint === null) return false;
    return (
        r.fingerprint === fingerprint &&
        r.policy_sig === policySig &&
        sameRegionQ(r.region_q, regionQ)
    );
}

/** `needs_auto_scan`: only a trusted user seal (with a chosen mode) or a still-valid verdict skips. */
export function needsAutoScan(
    r: ChannelDecisionRecord | null,
    fingerprint: bigint | null,
    policySig: bigint,
    regionQ: [number, number] | null,
): boolean {
    if (r === null) return true;
    const trustedUser = r.origin === ORIGIN_USER && r.chosen_mode !== null;
    return !trustedUser && !isAuthoritativeFor(r, fingerprint, policySig, regionQ);
}

// ── Outcomes ─────────────────────────────────────────────────────────────────────────────

/** `ChannelScanOutcome`, by its `as_str` names. */
export type ChannelScanOutcome =
    "policyOff" | "noSource" | "mono" | "forcedMono" | "fakeStereo" | "trueStereo" | "pending";

/** `DecisionContext`. */
export interface DecisionContext {
    fingerprint: bigint | null;
    policySig: bigint;
    regionQ: [number, number] | null;
}

/** `ChannelResolution`: the mode to write and the record to keep. */
export interface ChannelResolution {
    mode: number | null;
    record: ChannelDecisionRecord | null;
}

const NOOP: ChannelResolution = { mode: null, record: null };

/** `ChannelScanOutcome::resolution`: policy off writes nothing, not even a record. */
export function outcomeResolution(
    outcome: ChannelScanOutcome,
    policy: ChannelImportPolicy,
    ctx: DecisionContext,
): ChannelResolution {
    const p = normalizePolicy(policy);
    if (p.mode === "off") return NOOP;
    const record = (verdict: number) =>
        autoRecord(verdict, ctx.fingerprint, ctx.policySig, ctx.regionQ);
    switch (outcome) {
        case "policyOff":
        case "noSource":
            return NOOP;
        case "mono":
            return { mode: null, record: record(VERDICT_MONO) };
        case "forcedMono":
            return { mode: p.monoTargetMode, record: record(VERDICT_FORCED_MONO) };
        case "fakeStereo":
            return { mode: p.monoTargetMode, record: record(VERDICT_FAKE_STEREO) };
        case "trueStereo":
            return { mode: null, record: record(VERDICT_TRUE_STEREO) };
        case "pending":
            return { mode: null, record: record(VERDICT_PENDING) };
    }
}

/** What the policy needs besides the file system. */
export interface ChannelPolicyEnv {
    fs: HostFs;
    cache?: VerdictCache;
}

/** One O(1) header probe; `null` = unknown (pending, never "mono"). */
async function probeChannels(env: ChannelPolicyEnv, path: string, known: number | null) {
    if (known !== null && known > 0) return known;
    const header = (await env.fs.audioHeader?.(path)) ?? null;
    return header !== null && header.channels > 0 ? header.channels : null;
}

const fromVerdict = (v: string): ChannelScanOutcome =>
    v === "fake_stereo"
        ? "fakeStereo"
        : v === "mono"
          ? "mono"
          : v === "true_stereo"
            ? "trueStereo"
            : "pending";

/** `scan_source_with_opts`. */
export async function scanSource(
    env: ChannelPolicyEnv,
    sourcePath: string | null,
    sourceChannels: number | null,
    region: Region,
    policy: ChannelImportPolicy,
    opts: DetectOptions = policyDetectOptions(policy),
): Promise<ChannelScanOutcome> {
    const p = normalizePolicy(policy);
    if (p.mode === "off") return "policyOff";
    if (sourcePath === null) return "noSource";
    const channels = await probeChannels(env, sourcePath, sourceChannels);
    if (channels === null) return "pending";
    if (channels < 2) return "mono";
    if (p.mode !== "smart") return "forcedMono";
    const [detail] = await verdictForRegions(
        env.fs,
        sourcePath,
        [region],
        opts,
        env.cache ?? VERDICT_CACHE,
    );
    return fromVerdict(detail?.verdict ?? "unknown");
}

/** `precompute_decision` (interactive budget unless `opts` is given). */
export async function precomputeDecision(
    env: ChannelPolicyEnv,
    sourcePath: string | null,
    sourceChannels: number | null,
    region: Region,
    policy: ChannelImportPolicy,
    opts: DetectOptions = withContainerBudget(
        policyDetectOptions(policy),
        IMPORT_CONTAINER_BUDGET_SEC,
    ),
): Promise<ChannelResolution> {
    const ctx = {
        fingerprint: null,
        policySig: detectSignature(opts),
        regionQ: quantizeRegion(region),
    };
    const outcome = await scanSource(env, sourcePath, sourceChannels, region, policy, opts);
    return outcomeResolution(outcome, policy, ctx);
}

/** `ScanRequest`. */
export interface ScanRequest {
    sourcePath: string | null;
    sourceChannels: number | null;
    region: Region;
}

/**
 * `scan_sources_grouped_with_opts`: per-request outcomes, each file decoded once (identical
 * regions decided once). Same semantics as `scanSource` per request.
 */
export async function scanSourcesGrouped(
    env: ChannelPolicyEnv,
    requests: readonly ScanRequest[],
    policy: ChannelImportPolicy,
    opts: DetectOptions = policyDetectOptions(policy),
): Promise<ChannelScanOutcome[]> {
    const p = normalizePolicy(policy);
    const outcomes: ChannelScanOutcome[] = requests.map(() => "policyOff");
    if (p.mode === "off" || requests.length === 0) return outcomes;
    const resolved: Array<ChannelScanOutcome | null> = [];
    const groups: Array<[string, number[]]> = [];
    for (const [index, request] of requests.entries()) {
        if (p.mode !== "smart") {
            resolved.push(request.sourcePath !== null ? "forcedMono" : "noSource");
            continue;
        }
        const path = request.sourcePath;
        if (path === null) {
            resolved.push("noSource");
            continue;
        }
        const channels = await probeChannels(env, path, request.sourceChannels);
        if (channels === null || channels < 2) {
            resolved.push(channels === null ? "pending" : "mono");
            continue;
        }
        const group = groups.find(([key]) => key === path);
        if (group !== undefined) group[1].push(index);
        else groups.push([path, [index]]);
        resolved.push(null);
    }
    for (const [path, members] of groups) {
        // Unique regions by bit pattern (`None` and (0, 0) share a key, as in the kernel).
        const unique: Region[] = [];
        const slots = new Map<string, number>();
        const memberSlot = members.map((m) => {
            const region = requests[m].region;
            const key = region === null ? "0,0" : `${bits(region[0])},${bits(region[1])}`;
            let slot = slots.get(key);
            if (slot === undefined) {
                slot = unique.length;
                slots.set(key, slot);
                unique.push(region);
            }
            return slot;
        });
        const verdicts = await verdictForRegions(
            env.fs,
            path,
            unique,
            opts,
            env.cache ?? VERDICT_CACHE,
        );
        members.forEach((m, pos) => {
            outcomes[m] = fromVerdict(verdicts[memberSlot[pos]].verdict);
        });
    }
    resolved.forEach((o, i) => {
        if (o !== null) outcomes[i] = o;
    });
    return outcomes;
}

/** `f64::to_bits` as a decimal string (0.0 is "0", like a missing region's key part). */
function bits(v: number): string {
    const view = new DataView(new ArrayBuffer(8));
    view.setFloat64(0, v, true);
    return view.getBigUint64(0, true).toString();
}

/** `precompute_decisions_grouped` (interactive budget unless `opts` is given). */
export async function precomputeDecisionsGrouped(
    env: ChannelPolicyEnv,
    requests: readonly ScanRequest[],
    policy: ChannelImportPolicy,
    opts: DetectOptions = withContainerBudget(
        policyDetectOptions(policy),
        IMPORT_CONTAINER_BUDGET_SEC,
    ),
): Promise<ChannelResolution[]> {
    const outcomes = await scanSourcesGrouped(env, requests, policy, opts);
    const sig = detectSignature(opts);
    return outcomes.map((o, i) =>
        outcomeResolution(o, policy, {
            fingerprint: null,
            policySig: sig,
            regionQ: quantizeRegion(requests[i].region),
        }),
    );
}

/** `take_consumption_region`: the heard source range, `null` (whole file) when invalid. */
export function takeConsumptionRegion(take: ClipTake): Region {
    const { source_start_sec: start, source_end_sec: end } = take;
    return Number.isFinite(start) && Number.isFinite(end) && end > start ? [start, end] : null;
}

/** `precompute_take_decision`: the take's region and persisted fingerprint, background budget. */
export async function precomputeTakeDecision(
    env: ChannelPolicyEnv,
    take: ClipTake,
    policy: ChannelImportPolicy,
): Promise<ChannelResolution> {
    const opts = policyDetectOptions(policy);
    const region = takeConsumptionRegion(take);
    const ctx = {
        fingerprint: take.source_file_fingerprint,
        policySig: detectSignature(opts),
        regionQ: quantizeRegion(region),
    };
    const outcome = await scanSource(env, take.source_path, take.source_channels, region, policy);
    return outcomeResolution(outcome, policy, ctx);
}

const sameRecord = (a: ChannelDecisionRecord | null, b: ChannelDecisionRecord) =>
    a !== null &&
    a.origin === b.origin &&
    a.verdict === b.verdict &&
    a.chosen_mode === b.chosen_mode &&
    a.fingerprint === b.fingerprint &&
    a.policy_sig === b.policy_sig &&
    sameRegionQ(a.region_q, b.region_q);

/** `apply_resolution`: mode and record changes reported apart (only the mode invalidates). */
export function applyResolution(
    take: ClipTake,
    resolution: ChannelResolution,
): { modeChanged: boolean; recordChanged: boolean } {
    const applied = { modeChanged: false, recordChanged: false };
    if (resolution.mode !== null) {
        const mode = normalizeChannelModeRaw(resolution.mode);
        if (take.channel_mode !== mode) {
            take.channel_mode = mode;
            applied.modeChanged = true;
        }
    }
    if (resolution.record !== null && !sameRecord(take.channel_decision, resolution.record)) {
        take.channel_decision = { ...resolution.record };
        applied.recordChanged = true;
    }
    return applied;
}

/** `resolution_changes_mode`. */
export function resolutionChangesMode(take: ClipTake, resolution: ChannelResolution): boolean {
    return (
        resolution.mode !== null && normalizeChannelModeRaw(resolution.mode) !== take.channel_mode
    );
}

/** `resolve_clip_takes_channel_mode`: decides every take; returns how many changed mode. */
export async function resolveClipTakesChannelMode(
    env: ChannelPolicyEnv,
    clip: Clip,
    policy: ChannelImportPolicy,
): Promise<number> {
    const resolutions: ChannelResolution[] = [];
    for (const take of clip.takes)
        resolutions.push(await precomputeTakeDecision(env, take, policy));
    let changed = 0;
    clip.takes.forEach((take, i) => {
        if (applyResolution(take, resolutions[i]).modeChanged) changed += 1;
    });
    return changed;
}

/**
 * `apply_policy_to_clips`: the policy on freshly imported clips without channel authority
 * (never REAPER, which carries `CHANMODE`); returns the number of takes that changed mode.
 */
export async function applyPolicyToClips(
    env: ChannelPolicyEnv,
    clips: Clip[],
    policy: ChannelImportPolicy,
): Promise<number> {
    if (normalizePolicy(policy).mode === "off") return 0;
    let changed = 0;
    for (const clip of clips) changed += await resolveClipTakesChannelMode(env, clip, policy);
    return changed;
}
