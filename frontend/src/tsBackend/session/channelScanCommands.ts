/**
 * Port of `scan_and_convert_fake_stereo` (src-tauri `commands/timeline.rs`) and the background
 * pass of `channel_scan::request_channel_scan`, over `kernel/channelScan.ts`. The audio
 * engine's cache invalidation and the formant rebuild after a fold are stage F; the timeline
 * goes to `onTimelinePublished` when anything was written.
 */

import { type ChannelPolicyEnv } from "../kernel/channelPolicy.ts";
import {
    applyPlanned,
    collectTargets,
    planTargets,
    policyForExplicitScan,
} from "../kernel/channelScan.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import type { FakeStereoScanEntry, FakeStereoScanPayload } from "../serde/kernelSchema.gen.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import { bool, optionalStrings, type CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

const OP_TAKE_CHANNEL_MODE = "take_channel_mode";

const env = (session: Session): ChannelPolicyEnv => ({ fs: session.host.fs });

/**
 * `scan_and_convert_fake_stereo`: every take of `clipIds` (else of the project) decided with
 * detection on, user seals included; `dryRun` reports without writing.
 */
export async function scanAndConvertFakeStereo(
    session: Session,
    args: CommandArgs,
): Promise<unknown> {
    const dryRun = bool(args?.dryRun) ?? false;
    const ids = optionalStrings(args, "clipIds");
    const policy = policyForExplicitScan(session.settings.channelImportPolicy);
    const { targets, eligibility } = collectTargets(
        session.timeline,
        ids === null ? null : new Set(ids),
        policy,
        true,
        false,
    );
    const planned = await planTargets(env(session), targets, policy, true);
    const pendingFiles: string[] = [];
    const entries: FakeStereoScanEntry[] = planned.map((item) => {
        const path = item.target.sourcePath;
        if (item.outcome === "pending" && path !== null && !pendingFiles.includes(path))
            pendingFiles.push(path);
        const detail = item.detail?.verdict === "true_stereo" ? item.detail : null;
        return {
            clip_id: item.target.clipId,
            take_id: item.target.takeId,
            name: item.target.name,
            verdict: item.outcome,
            applied_mode: null,
            violating_ratio:
                detail === null
                    ? null
                    : detail.framesCompared === 0
                      ? 0
                      : detail.violatingFrames / detail.framesCompared,
            max_abs_diff: detail?.maxAbsDiff ?? null,
        };
    });
    const payload = (converted: number): unknown =>
        toIpcValue("FakeStereoScanPayload", {
            ok: true,
            scanned: planned.length,
            converted,
            pending: planned.filter((p) => p.outcome === "pending").length,
            entries,
            pending_files: pendingFiles.length > 0 ? pendingFiles : null,
            eligibility,
        } satisfies FakeStereoScanPayload);
    if (dryRun) return payload(planned.filter((p) => p.resolution.mode !== null).length);

    const tl = session.timeline;
    const stats = applyPlanned(tl, planned, () => session.checkpointTimeline(OP_TAKE_CHANNEL_MODE));
    for (const [clipId, takeId, mode] of stats.applied) {
        const entry = entries.find((e) => e.clip_id === clipId && e.take_id === takeId);
        if (entry !== undefined) entry.applied_mode = mode;
    }
    if (stats.changed) session.host.onTimelinePublished?.(tl);
    const roots = new Set<string>();
    for (const [clipId, takeId] of stats.applied) {
        const clip = tl.clips.find((c) => c.id === clipId);
        if (clip === undefined || clip.active_take_id !== takeId) continue;
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root !== null) roots.add(root);
    }
    for (const root of roots) session.host.schedulePitchOrig?.(root);
    return payload(stats.folded);
}

/** Takes decided per write-back of the background pass. */
const BATCH = 64;

/**
 * One background round of `request_channel_scan`: the takes still needing a decision
 * (user seals respected), decided and written back in batches of 64 with
 * `channel_scan_progress` events; abandoned when the timeline is replaced mid-pass (a
 * project switch). No undo step.
 */
export async function runChannelScanPass(session: Session): Promise<void> {
    const policy = session.settings.channelImportPolicy;
    const tl = session.timeline;
    const { targets } = collectTargets(tl, null, policy, false, true);
    const total = targets.length;
    if (total === 0) return;
    const totals = { folded: 0, pending: 0 };
    const progress = (done: number) =>
        session.emit("channel_scan_progress", {
            done,
            total,
            folded: totals.folded,
            pending: totals.pending,
            finished: done >= total,
        });
    progress(0);
    let done = 0;
    for (let i = 0; i < total; i += BATCH) {
        const chunk = targets.slice(i, i + BATCH);
        const planned = await planTargets(env(session), chunk, policy, false);
        if (session.timeline !== tl) return;
        const stats = applyPlanned(tl, planned, null);
        if (stats.changed) session.host.onTimelinePublished?.(tl);
        totals.folded += stats.folded;
        totals.pending += stats.pending;
        done += chunk.length;
        progress(done);
    }
}
