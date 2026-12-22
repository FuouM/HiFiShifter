/**
 * Port of src-tauri `commands/channel_scan.rs` without its threads: the candidate collection,
 * the grouped decision and the write-back the fake-stereo scan command and the background
 * scan share. Cache invalidation and formant rescheduling after a fold are stage F.
 */

import type { Clip, ClipTake, TimelineState } from "../serde/kernelSchema.gen.ts";
import {
    applyResolution,
    type ChannelImportPolicy,
    type ChannelPolicyEnv,
    type ChannelResolution,
    type ChannelScanOutcome,
    needsAutoScan,
    normalizePolicy,
    ORIGIN_USER,
    outcomeResolution,
    policyDetectOptions,
    resolutionChangesMode,
    scanSourcesGrouped,
    takeConsumptionRegion,
} from "./channelPolicy.ts";
import { syncTakeFromFlat } from "./clip.ts";
import {
    detectSignature,
    quantizeRegion,
    type Region,
    type VerdictDetail,
    verdictForFile,
} from "./stereoDetect.ts";
import { applyTakeToClip, takeFromClip } from "./take.ts";

/** `ScanTarget`: what the decision needs of one candidate take. */
export interface ScanTarget {
    clipId: string;
    takeId: string;
    name: string;
    sourcePath: string | null;
    sourceChannels: number | null;
    region: Region;
    fingerprint: bigint | null;
    policySig: bigint;
}

/** `ScanEligibility`, with the payload's field names. */
export interface ScanEligibility {
    project_clips: number;
    matched_clips: number;
    takes_seen: number;
    skipped_no_source: number;
    skipped_user_seal: number;
    overrode_user_seal: number;
}

/** `ChannelImportPolicy::for_explicit_scan`: the user's tuning, detection forced on. */
export function policyForExplicitScan(policy: ChannelImportPolicy): ChannelImportPolicy {
    return { ...normalizePolicy(policy), mode: "smart" };
}

/** A clip without takes: its projection is the only take (`ClipTake::from_clip`). */
function scanTakes(clip: Clip): ClipTake[] {
    return clip.takes.length === 0 ? [takeFromClip(clip, null)] : clip.takes;
}

/** `take_audio_source`: the take's own path, else (active take only) the clip's. */
function takeAudioSource(clip: Clip, take: ClipTake): string | null {
    const own = take.source_path?.trim() ?? "";
    if (own.length > 0) return own;
    if (clip.active_take_id !== take.id) return null;
    const flat = clip.source_path?.trim() ?? "";
    return flat.length > 0 ? flat : null;
}

/**
 * `collect_targets`: candidate takes of `onlyClipIds` (else every clip). `includeSettled`
 * also takes decided ones; `respectUserSeal` skips user-sealed takes (else counts them).
 */
export function collectTargets(
    tl: TimelineState,
    onlyClipIds: ReadonlySet<string> | null,
    policy: ChannelImportPolicy,
    includeSettled: boolean,
    respectUserSeal: boolean,
): { targets: ScanTarget[]; eligibility: ScanEligibility } {
    const policySig = detectSignature(policyDetectOptions(policy));
    const targets: ScanTarget[] = [];
    const eligibility: ScanEligibility = {
        project_clips: tl.clips.length,
        matched_clips: 0,
        takes_seen: 0,
        skipped_no_source: 0,
        skipped_user_seal: 0,
        overrode_user_seal: 0,
    };
    for (const clip of tl.clips) {
        if (onlyClipIds !== null && !onlyClipIds.has(clip.id)) continue;
        eligibility.matched_clips += 1;
        for (const take of scanTakes(clip)) {
            eligibility.takes_seen += 1;
            const sourcePath = takeAudioSource(clip, take);
            if (sourcePath === null) {
                eligibility.skipped_no_source += 1;
                continue;
            }
            const record = take.channel_decision;
            if (record !== null && record.origin === ORIGIN_USER && record.chosen_mode !== null) {
                if (respectUserSeal) {
                    eligibility.skipped_user_seal += 1;
                    continue;
                }
                eligibility.overrode_user_seal += 1;
            }
            const region = takeConsumptionRegion(take);
            const regionQ = quantizeRegion(region);
            if (
                !includeSettled &&
                !needsAutoScan(record, take.source_file_fingerprint, policySig, regionQ)
            )
                continue;
            targets.push({
                clipId: clip.id,
                takeId: take.id,
                name: take.name,
                sourcePath,
                sourceChannels: take.source_channels,
                region,
                fingerprint: take.source_file_fingerprint,
                policySig,
            });
        }
    }
    return { targets, eligibility };
}

/** `PlannedTarget`. */
export interface PlannedTarget {
    target: ScanTarget;
    outcome: ChannelScanOutcome;
    resolution: ChannelResolution;
    /** Evidence, only with `wantDetails` and a true-stereo verdict. */
    detail: VerdictDetail | null;
}

/** `plan`: every candidate decided, each file decoded once. */
export async function planTargets(
    env: ChannelPolicyEnv,
    targets: ScanTarget[],
    policy: ChannelImportPolicy,
    wantDetails: boolean,
): Promise<PlannedTarget[]> {
    const opts = policyDetectOptions(policy);
    const outcomes = await scanSourcesGrouped(
        env,
        targets.map((t) => ({
            sourcePath: t.sourcePath,
            sourceChannels: t.sourceChannels,
            region: t.region,
        })),
        policy,
    );
    const planned: PlannedTarget[] = [];
    for (const [index, target] of targets.entries()) {
        const outcome = outcomes[index] ?? "pending";
        const detail =
            wantDetails && outcome === "trueStereo" && target.sourcePath !== null
                ? await verdictForFile(env.fs, target.sourcePath, target.region, opts, env.cache)
                : null;
        const resolution = outcomeResolution(outcome, policy, {
            fingerprint: target.fingerprint,
            policySig: target.policySig,
            regionQ: quantizeRegion(target.region),
        });
        planned.push({ target, outcome, resolution, detail });
    }
    return planned;
}

/** `ApplyStats`. */
export interface ApplyStats {
    folded: number;
    recorded: number;
    pending: number;
    /** `(clip, take, mode)` of every mode really written. */
    applied: [string, string, number][];
    /** Whether anything (mode or record) was written. */
    changed: boolean;
}

/**
 * `apply_planned` (the locked write-back). `checkpoint` runs once, before the first write,
 * when the batch changes a mode (the command's undo step; the background scan passes none).
 */
export function applyPlanned(
    tl: TimelineState,
    planned: readonly PlannedTarget[],
    checkpoint: (() => void) | null,
): ApplyStats {
    const stats: ApplyStats = { folded: 0, recorded: 0, pending: 0, applied: [], changed: false };
    if (checkpoint !== null) {
        const needs = planned.some((item) => {
            const clip = tl.clips.find((c) => c.id === item.target.clipId);
            if (clip === undefined) return false;
            const take =
                clip.takes.find((t) => t.id === item.target.takeId) ??
                (clip.takes.length === 0 ? takeFromClip(clip, null) : undefined);
            return take !== undefined && resolutionChangesMode(take, item.resolution);
        });
        if (needs) checkpoint();
    }
    for (const item of planned) {
        if (item.outcome === "pending") stats.pending += 1;
        const clip = tl.clips.find((c) => c.id === item.target.clipId);
        if (clip === undefined) continue;
        if (clip.takes.length === 0) syncTakeFromFlat(clip);
        const isActive = clip.active_take_id === item.target.takeId;
        const take = clip.takes.find((t) => t.id === item.target.takeId);
        if (take === undefined) continue;
        const applied = applyResolution(take, item.resolution);
        if (!applied.modeChanged && !applied.recordChanged) continue;
        stats.changed = true;
        if (applied.modeChanged) {
            stats.folded += 1;
            if (item.resolution.mode !== null)
                stats.applied.push([clip.id, item.target.takeId, item.resolution.mode]);
        }
        if (applied.recordChanged) stats.recorded += 1;
        if (isActive) applyTakeToClip(structuredClone(take), clip);
    }
    return stats;
}
