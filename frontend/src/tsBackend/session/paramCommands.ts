/**
 * Port of the app's parameter commands (`commands/params.rs` over `editor/params`):
 * `get_param_frames`, `set_param_frames`, `restore_param_frames`, `get_static_param`,
 * `set_static_param`, `stretch_track_linked_params` and `convert_mix_param`.
 *
 * The original pitch line and the dyn baseline come from analysis (stage F): a read asks the
 * host to schedule it (`SessionHost.schedulePitchOrig` / `scheduleDynOrig`) and reports what the
 * timeline holds now. Render-cache invalidation for child-track offsets also waits for stage F.
 */

import {
    encodeParamFramesBinary,
    originalPitchState,
    paramReferenceKind,
    readFrameWindow,
    restoreFrames,
    rootKind,
    rootPitchLayoutKey,
    staticParamDefault,
    writeFrames,
} from "../kernel/paramFrames.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "../kernel/defaults.ts";
import {
    convertMixRanges,
    stretchLinkedParamsInRootRange,
    type ConvertRange,
    type StretchLinkedRange,
} from "../kernel/paramTransforms.ts";
import { ensureParamsForRoot } from "../kernel/linkedParams.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import type { PitchAnalysisAlgo } from "../serde/kernelTypes.gen.ts";
import type { Session } from "./session.ts";

/** `HistoryOp` keys of the parameter edits. */
const OP = {
    curve: "param_curve",
    static: "param_static",
    restore: "param_restore",
    stretch: "param_stretch",
} as const;

type Payload = Record<string, unknown>;

/** `ParamFramesPayload` for a request that resolved to no root. */
function missingRoot(session: Session, param: string, startFrame: number): Payload {
    return {
        ok: false,
        root_track_id: "",
        param,
        frame_period_ms: DEFAULT_FRAME_PERIOD_MS,
        start_frame: startFrame,
        orig: [],
        edit: [],
        authority_revision: session.authorityRevision(),
        baseline_revision: 0,
        geometry_revision: 0,
        reference_kind: "source_curve",
    };
}

/**
 * `PitchEditAlgorithm::from_track_algo` availability: NSF-HiFiGAN and WORLD need their engine
 * (`SessionHost.pitchBackendAvailable`; none in a host without it), vslib in a build without it
 * and "none" bypass.
 */
function pitchBackendAvailable(session: Session, algo: PitchAnalysisAlgo): boolean {
    if (algo === "VocalShifterVslib" || algo === "None") return true;
    const engine = algo === "WorldDll" ? "world" : "nsf_hifigan";
    return session.host.pitchBackendAvailable?.(engine) ?? false;
}

export interface ParamFramesRequest {
    trackId: string;
    param: string;
    startFrame: number;
    frameCount: number;
    stride: number | null;
    binary: boolean | null;
    withSentinel: boolean | null;
}

/** `get_param_frames`. */
export function getParamFrames(session: Session, req: ParamFramesRequest): Payload {
    const { param, startFrame } = req;
    const tl = session.timeline;
    const root = resolveRootTrackId(tl, req.trackId);
    if (root === null) return missingRoot(session, param, startFrame);
    ensureParamsForRoot(tl, root);
    const track = tl.tracks.find((t) => t.id === root);
    const algo: PitchAnalysisAlgo = track?.pitch_analysis_algo ?? "Unknown";
    const authorityRevision = session.authorityRevision();
    const geometrySignature = rootPitchLayoutKey(tl, root);
    const base: Payload = {
        ok: true,
        root_track_id: root,
        param,
        frame_period_ms: DEFAULT_FRAME_PERIOD_MS,
        start_frame: startFrame,
        authority_revision: authorityRevision,
        baseline_revision: 0,
        geometry_revision: 0,
        reference_kind: paramReferenceKind(param),
    };
    if (param === "pitch") {
        base.pitch_edit_user_modified = tl.params_by_root_track[root].pitch_edit_user_modified;
        base.pitch_edit_backend_available = pitchBackendAvailable(session, algo);
        if (!(track?.compose_enabled ?? false))
            return { ...base, orig: [], edit: [], reference_kind: "source_curve" };
    }
    let analysisPending: boolean | null = null;
    if (param === "pitch") analysisPending = session.host.schedulePitchOrig?.(root) === true;
    if (param === "dyn") analysisPending = session.host.scheduleDynOrig?.(root) === true;
    // Scheduling may have rewritten the root's original line; read it afresh.
    const entry = session.timeline.params_by_root_track[root];
    if (param === "pitch") base.pitch_edit_user_modified = entry.pitch_edit_user_modified;

    const window = readFrameWindow(
        session.timeline,
        root,
        param,
        startFrame,
        req.frameCount,
        req.stride,
        req.withSentinel ?? false,
    );
    const binary = req.binary ?? false;
    const out: Payload = {
        ...base,
        geometry_signature: geometrySignature,
        orig: binary ? [] : window.orig,
        edit: binary ? [] : window.edit,
    };
    if (!binary && window.edited.length > 0) out.edited = window.edited;
    if (binary) out.binary = encodeParamFramesBinary(window.orig, window.edit, window.edited);
    if (analysisPending !== null) out.analysis_pending = analysisPending;
    if (param === "pitch") out.orig_state = originalPitchState(entry, geometrySignature);
    if (window.editSentinel !== null) out.edit_sentinel = window.editSentinel;
    if (param === "dyn" && entry.dyn_orig_source_key !== null)
        out.dyn_orig_key = entry.dyn_orig_source_key;
    if (window.truncated) out.truncated = true;
    return out;
}

/** Marks parameters dirty and publishes the timeline (`mark_dirty` + `publish_timeline`). */
function published(session: Session): void {
    session.markParamsDirty();
    session.host.onTimelinePublished?.(session.timeline);
}

/** `set_param_frames` (with the optional `present` bitmap). */
export function setParamFrames(
    session: Session,
    trackId: string,
    param: string,
    startFrame: number,
    values: readonly number[],
    checkpoint: boolean | null,
    present: readonly boolean[] | null,
): Payload {
    if (checkpoint ?? true) session.checkpointTimeline(OP.curve);
    const tl = session.timeline;
    const root = resolveRootTrackId(tl, trackId);
    if (root === null) return { ok: false };
    writeFrames(tl, root, param, startFrame, values, present);
    session.markParamsDirty();
    session.host.onTimelinePublished?.(tl);
    // A first dyn line may have met the baseline's precondition: schedule it.
    if (param === "dyn") session.host.scheduleDynOrig?.(root);
    return { ok: true };
}

/** `restore_param_frames`. */
export function restoreParamFrames(
    session: Session,
    trackId: string,
    param: string,
    startFrame: number,
    frameCount: number,
    checkpoint: boolean | null,
): Payload {
    if (checkpoint ?? true) session.checkpointTimeline(OP.restore);
    const tl = session.timeline;
    const root = resolveRootTrackId(tl, trackId);
    if (root === null) return { ok: false };
    if (restoreFrames(tl, root, param, startFrame, frameCount).pending)
        return { ok: true, pending: true };
    published(session);
    return { ok: true };
}

/** `get_static_param`: the stored value, else the processor's declared default. */
export function getStaticParam(session: Session, trackId: string, param: string): Payload {
    const tl = session.timeline;
    const root = resolveRootTrackId(tl, trackId);
    if (root === null) return { ok: false, root_track_id: "", param, value: 0 };
    const entry = ensureParamsForRoot(tl, root);
    const value = entry.extra_params[param] ?? staticParamDefault(rootKind(tl, root), param);
    return { ok: true, root_track_id: root, param, value };
}

/** `set_static_param`. */
export function setStaticParam(
    session: Session,
    trackId: string,
    param: string,
    value: number,
    checkpoint: boolean | null,
): Payload {
    if (checkpoint ?? true) session.checkpointTimeline(OP.static);
    const tl = session.timeline;
    const root = resolveRootTrackId(tl, trackId);
    if (root === null) return { ok: false };
    ensureParamsForRoot(tl, root).extra_params[param] = value;
    published(session);
    return { ok: true };
}

/**
 * `stretch_track_linked_params`: maps the root's curves after a clip stretch. No checkpoint by
 * default: the mapping merges into the stretch's own undo step.
 */
export function stretchTrackLinkedParams(
    session: Session,
    trackId: string,
    mappings: readonly StretchLinkedRange[],
    checkpoint: boolean | null,
): Payload {
    if (checkpoint ?? false) session.checkpointTimeline(OP.stretch);
    const tl = session.timeline;
    const root = resolveRootTrackId(tl, trackId);
    if (root === null) return { ok: false };
    stretchLinkedParamsInRootRange(tl, root, mappings);
    published(session);
    return { ok: true };
}

/**
 * `convert_mix_param`: moves the selected frames from volume to dyn or back with the same
 * effective gain, as one undo step. It needs the dyn baseline: while `scheduleDynOrig` reports
 * analysis pending it refuses (the frontend retries after `dyn_orig_updated`). As in Rust it
 * marks nothing dirty beyond its checkpoint.
 */
export function convertMixParam(
    session: Session,
    trackId: string,
    from: string,
    ranges: readonly ConvertRange[],
): Payload {
    if (from !== "volume" && from !== "dyn") return { ok: false, reason: "unsupported_param" };
    if (ranges.length === 0) return { ok: false, reason: "empty_selection" };
    const root = resolveRootTrackId(session.timeline, trackId);
    if (root === null) return { ok: false, reason: "no_root" };
    if (session.host.scheduleDynOrig?.(root) === true)
        return { ok: false, reason: "analysis_pending" };
    if (!(root in session.timeline.params_by_root_track))
        return { ok: false, reason: "params_missing" };
    session.checkpointTimeline(OP.curve);
    const tl = session.timeline;
    const { converted, skipped } = convertMixRanges(tl, root, from === "volume", ranges);
    session.host.onTimelinePublished?.(tl);
    // The dyn curve may have just got its first target: schedule the baseline.
    session.host.scheduleDynOrig?.(root);
    return { ok: true, convertedFrames: converted, skippedFrames: skipped };
}
