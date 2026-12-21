/** Port of `project/save.rs`: timeline slimming before a project is saved. */

import type { TimelineState } from "../../serde/kernelSchema.gen.ts";
import { computeFileFingerprint } from "../fileMeta.ts";
import type { HostFs } from "../host.ts";
import { applyTakeToClip, normalizeMidiTake } from "../take.ts";
import { syncClipTakesFromFlat } from "../timeline.ts";
import { prepareSourcePathsForSave } from "./paths.ts";

const curveIsAllZero = (curve: number[]) => curve.every((v) => v === 0);

/** `TrackParamsState::is_empty_project_data`. */
function isEmptyProjectData(p: TimelineState["params_by_root_track"][string]): boolean {
    return (
        p.pitch_orig.length === 0 &&
        p.pitch_edit.length === 0 &&
        !p.pitch_edit_user_modified &&
        p.tension_orig.length === 0 &&
        p.tension_edit.length === 0 &&
        Object.keys(p.extra_curves).length === 0 &&
        Object.keys(p.extra_params).length === 0 &&
        p.param_block_edits.blocks.length === 0
    );
}

/**
 * `prepare_timeline_for_project_save`: derived data emptied (fields kept), all-zero curves
 * dropped, fingerprints filled from disk, relative media paths recorded.
 */
export async function prepareTimelineForProjectSave(
    fs: HostFs,
    tl: TimelineState,
    projectPath: string,
): Promise<TimelineState> {
    syncClipTakesFromFlat(tl);
    for (const clip of tl.clips) {
        for (const take of clip.takes) {
            normalizeMidiTake(take);
            take.waveform_preview = null;
            if (take.source_file_fingerprint === null && take.source_path !== null) {
                const sourcePath = take.source_path.trim();
                if (sourcePath.length > 0)
                    take.source_file_fingerprint = await computeFileFingerprint(fs, sourcePath);
            }
        }
        const active =
            (clip.active_take_id !== null
                ? clip.takes.find((t) => t.id === clip.active_take_id)
                : undefined) ?? clip.takes[0];
        if (active) applyTakeToClip(structuredClone(active), clip);
        if (clip.extra_curves !== null) {
            for (const key of Object.keys(clip.extra_curves)) {
                if (clip.extra_curves[key].length === 0) delete clip.extra_curves[key];
            }
            if (Object.keys(clip.extra_curves).length === 0) clip.extra_curves = null;
        }
        if (clip.extra_params !== null && Object.keys(clip.extra_params).length === 0)
            clip.extra_params = null;
    }
    for (const params of Object.values(tl.params_by_root_track)) {
        params.param_block_view = null;
        if (params.pitch_edit_user_modified) {
            if (curveIsAllZero(params.pitch_orig)) params.pitch_orig = [];
            if (curveIsAllZero(params.pitch_edit)) params.pitch_edit = [];
        } else {
            params.pitch_edit = [];
            if (curveIsAllZero(params.pitch_orig)) params.pitch_orig = [];
        }
        params.tension_orig = [];
        if (curveIsAllZero(params.tension_edit)) params.tension_edit = [];
        for (const key of Object.keys(params.extra_curves)) {
            if (params.extra_curves[key].length === 0) delete params.extra_curves[key];
        }
    }
    for (const [rootId, params] of Object.entries(tl.params_by_root_track)) {
        if (isEmptyProjectData(params)) delete tl.params_by_root_track[rootId];
    }
    tl.project_scale_notes = [];
    return prepareSourcePathsForSave(fs, tl, projectPath);
}
