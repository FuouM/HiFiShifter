/**
 * Port of `project/migrate.rs`: the ordered legacy-data steps run when a project is loaded
 * and when a timeline becomes session-ready. Step order and lists match the Rust tables.
 */

import type { ProjectFile, TimelineState } from "../../serde/kernelSchema.gen.ts";
import {
    normalizeNonloopAllTakeWindows,
    normalizeNonloopSourceWindow,
    migrateLegacyGainSplit,
} from "../clip.ts";
import { populateClipFileMetadata } from "../fileMeta.ts";
import type { HostFs } from "../host.ts";
import { normalizeCurveStorageWindows } from "../linkedParams.ts";
import {
    clearUntrustedChannelSeals,
    migrateLegacyBreathSeparation,
    migrateLegacyCommonParamCurves,
    migrateLegacyDensePitchEdit,
    normalizeClipSourceWindows,
    normalizeClipTakes,
    normalizeTempoMap,
    normalizeTrackVec,
    restoreDerivedClipFields,
    syncClipTakesFromFlat,
} from "../timeline.ts";
import { resolveSourcePathsOnOpen } from "./paths.ts";

type Step = (tl: TimelineState, version: number) => void;

const normalizeTakes: Step = (tl) => normalizeClipTakes(tl);
const syncTakesFromFlat: Step = (tl) => syncClipTakesFromFlat(tl);
const splitLegacyGain: Step = (tl, version) => {
    if (version < 8) for (const clip of tl.clips) migrateLegacyGainSplit(clip);
};
const migrateCommonParamCurves: Step = (tl) => migrateLegacyCommonParamCurves(tl);
const clearDensePitchEdit: Step = (tl) => void migrateLegacyDensePitchEdit(tl);
const separateLegacyBreath: Step = (tl, version) => migrateLegacyBreathSeparation(tl, version);
const restoreDerived: Step = (tl) => restoreDerivedClipFields(tl);
const repairClipSourceWindows: Step = (tl) => void normalizeClipSourceWindows(tl);
const normalizeNonloopWindows: Step = (tl) => {
    for (const clip of tl.clips) {
        normalizeNonloopSourceWindow(clip);
        normalizeNonloopAllTakeWindows(clip);
    }
};
const normalizeTrackOrderAndTempoMap: Step = (tl) => {
    normalizeTrackVec(tl);
    normalizeTempoMap(tl);
};
const clearChannelSeals: Step = (tl) => void clearUntrustedChannelSeals(tl);

/** `LOAD_STEPS`, in order (shared by JSON and MessagePack). */
const LOAD_STEPS: Step[] = [
    normalizeTakes,
    splitLegacyGain,
    migrateCommonParamCurves,
    clearDensePitchEdit,
    separateLegacyBreath,
    restoreDerived,
    repairClipSourceWindows,
    syncTakesFromFlat,
];

/** Options of the session-ready pass (process-wide settings in the kernel). */
export interface FinalizeOptions {
    /** `config::loop_new_clips_default()`: the Loop attribute pre-v4 audio clips get. */
    loopNewClipsDefault: boolean;
}

/** `apply_load_migrations`. */
export function applyLoadMigrations(pf: ProjectFile): ProjectFile {
    for (const step of LOAD_STEPS) step(pf.timeline, pf.version);
    return pf;
}

/**
 * `finalize_timeline_for_session`: media paths resolved, then `SESSION_STEPS` in order
 * (`populate_file_metadata` reads the disk, so this one is async).
 */
export async function finalizeTimelineForSession(
    fs: HostFs,
    timeline: TimelineState,
    projectPath: string,
    projectFileVersion: number,
    options: FinalizeOptions,
): Promise<{ timeline: TimelineState; missingFiles: string[] }> {
    const { timeline: tl, missingFiles } = await resolveSourcePathsOnOpen(
        fs,
        timeline,
        projectPath,
    );
    const fixOpenEndedSourceEnd: Step = (t, version) => {
        if (version < 4) {
            for (const clip of t.clips) {
                if (clip.source_end_sec === 0)
                    clip.source_end_sec = clip.duration_sec ?? clip.length_sec;
            }
        }
    };
    const defaultLoopForAudioClips: Step = (t, version) => {
        if (version < 4) {
            for (const clip of t.clips)
                if (clip.source_path !== null) clip.loop_enabled = options.loopNewClipsDefault;
        }
    };
    const run = (step: Step) => step(tl, projectFileVersion);
    run(fixOpenEndedSourceEnd);
    run(defaultLoopForAudioClips);
    run(normalizeNonloopWindows);
    run(syncTakesFromFlat);
    run(splitLegacyGain);
    run(normalizeTakes);
    run(migrateCommonParamCurves);
    run(separateLegacyBreath);
    run(normalizeCurveStorageWindows);
    run(normalizeTrackOrderAndTempoMap);
    for (const clip of tl.clips) await populateClipFileMetadata(fs, clip);
    run(syncTakesFromFlat);
    run(clearChannelSeals);
    return { timeline: tl, missingFiles };
}
