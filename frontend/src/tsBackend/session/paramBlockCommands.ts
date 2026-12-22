/**
 * Port of the parameter block commands (src-tauri `commands/param_blocks.rs`, registered as
 * `get_param_block_view`, `set_param_block_edits` and `restore_game_param_blocks`). The kernel
 * port in `kernel/paramBlocks/` projects, composes and edits; this file does the CAS checks,
 * history and the `param_block_view_updated` event. The view is a transport cache and never
 * reaches the project file.
 */

import { ensureParamsForRoot } from "../kernel/linkedParams.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "../kernel/defaults.ts";
import { composeParamBlockView } from "../kernel/paramBlocks/compose.ts";
import { restoreGameBlockRanges } from "../kernel/paramBlocks/editing.ts";
import { replaceEditSet } from "../kernel/paramBlocks/model.ts";
import { rootPitchLayoutKey, writeFrames } from "../kernel/paramFrames.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import { decode } from "../serde/codec.ts";
import type { Wire } from "../serde/wire.ts";
import type {
    ParamBlockCurvePatch,
    ParamBlockEditSet,
    ParamBlockView,
    SelectionFrameRange,
    TimelineState,
    UserParamBlock,
} from "../serde/kernelSchema.gen.ts";
import { MANUAL_DEFAULTS } from "../serde/manualCodecs.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import { bool, num, requireIndex, requireString, str, type CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

type Payload = Record<string, unknown>;

/** `TimelineState::frame_period_ms`: fixed at the default. */
const FRAME_PERIOD_MS = DEFAULT_FRAME_PERIOD_MS;

/** The reply goes through `json!`, which widens f32 (`source_note`) to f64. */
function viewPayload(
    view: ParamBlockView,
    edits: ParamBlockEditSet,
    curveRevision: number,
): Payload {
    return {
        ok: true,
        editRevision: view.edit_revision,
        layoutKey: view.layout_key,
        framePeriodMs: view.frame_period_ms,
        blocks: view.blocks.map((b) => toIpcValue("ProjectedParamBlock", b, true)),
        orphanCount: view.orphan_count,
        analysisPending: view.analysis_pending,
        curveRevision,
        edits: toIpcValue("ParamBlockEditSet", edits, true),
    };
}

function requireTrack(tl: TimelineState, root: string): void {
    if (!tl.tracks.some((t) => t.id === root)) throw new Error("unknown root parameter line");
}

function currentEdits(tl: TimelineState, root: string): ParamBlockEditSet {
    const params = tl.params_by_root_track[root];
    return params === undefined
        ? (MANUAL_DEFAULTS.ParamBlockEditSet() as ParamBlockEditSet)
        : structuredClone(params.param_block_edits);
}

function storeView(
    tl: TimelineState,
    root: string,
    edits: ParamBlockEditSet | null,
    view: ParamBlockView,
): void {
    const params = ensureParamsForRoot(tl, root);
    if (edits !== null) params.param_block_edits = edits;
    params.param_block_view = view;
}

function emitView(session: Session, root: string, view: ParamBlockView): void {
    session.emit("param_block_view_updated", {
        rootTrackId: root,
        view: toIpcValue("ParamBlockView", view, true),
    });
}

/** Structural equality, as the derived `PartialEq` of `Vec<UserParamBlock>`. */
function deepEqual(a: unknown, b: unknown): boolean {
    if (a === b) return true;
    if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
    if (Array.isArray(a) !== Array.isArray(b)) return false;
    const ka = Object.keys(a);
    const kb = Object.keys(b);
    if (ka.length !== kb.length) return false;
    const ra = a as Record<string, unknown>;
    const rb = b as Record<string, unknown>;
    return ka.every((k) => Object.hasOwn(rb, k) && deepEqual(ra[k], rb[k]));
}

const sameBlocks = (a: UserParamBlock[], b: UserParamBlock[]): boolean => deepEqual(a, b);

/** `get_param_block_view`. */
export function getParamBlockView(session: Session, args: CommandArgs): Payload {
    const root = requireString(args, "rootTrackId");
    const tl = session.timeline;
    requireTrack(tl, root);
    const edits = currentEdits(tl, root);
    const view = composeParamBlockView(tl, root, edits, FRAME_PERIOD_MS);
    storeView(tl, root, null, view);
    return viewPayload(view, edits, session.authorityRevision());
}

/** `validate_curve_patches`. */
function validateCurvePatches(patches: ParamBlockCurvePatch[]): void {
    let total = 0;
    for (const patch of patches) {
        total += patch.values.length;
        if (
            patch.param.length === 0 ||
            new TextEncoder().encode(patch.param).length > 128 ||
            total > 1_000_000 ||
            patch.start_frame + patch.values.length > 1_000_000 ||
            patch.values.some((v) => !Number.isFinite(v))
        )
            throw new Error("Invalid: parameter block curve patch");
    }
}

/** `apply_curve_patches`: the patches written into a candidate copy of the timeline. */
function applyCurvePatches(
    tl: TimelineState,
    root: string,
    patches: ParamBlockCurvePatch[],
): TimelineState {
    validateCurvePatches(patches);
    const candidate = structuredClone(tl);
    for (const patch of patches) {
        const resolved = resolveRootTrackId(candidate, root);
        if (resolved === null) throw new Error("block curve edit failed");
        writeFrames(
            candidate,
            resolved,
            patch.param,
            patch.start_frame,
            patch.values,
            patch.values.map(() => true),
        );
    }
    return candidate;
}

function decodeList<T>(value: unknown, type: string, key: string): T[] {
    if (!Array.isArray(value)) throw new Error(`invalid args: \`${key}\` must be an array`);
    return value.map((v, i) => decode(type, v as Wire, `${key}[${i}]`) as T);
}

/** `set_param_block_edits`: replace the edit set (CAS), with optional curve patches. */
export function setParamBlockEdits(session: Session, args: CommandArgs): Payload {
    const root = requireString(args, "rootTrackId");
    const expectedEditRevision = requireIndex(args, "expectedEditRevision");
    const edits = decodeList<UserParamBlock>(args?.edits, "UserParamBlock", "edits");
    const checkpoint = bool(args?.checkpoint) ?? true;
    const patches =
        args?.curvePatches == null
            ? []
            : decodeList<ParamBlockCurvePatch>(
                  args.curvePatches,
                  "ParamBlockCurvePatch",
                  "curvePatches",
              );
    const expectedCurveRevision = num(args?.expectedCurveRevision);
    const expectedGeometrySignature = str(args?.expectedGeometrySignature);
    validateCurvePatches(patches);

    const tl = session.timeline;
    requireTrack(tl, root);
    if (
        patches.length > 0 &&
        expectedGeometrySignature !== null &&
        expectedGeometrySignature !== rootPitchLayoutKey(tl, root)
    )
        throw new Error("Conflict: parameter geometry changed");
    if (patches.length > 0 && expectedCurveRevision !== session.authorityRevision())
        throw new Error("Conflict: parameter curve changed");
    const current = currentEdits(tl, root);
    const next = replaceEditSet(current, expectedEditRevision, edits);
    let view: ParamBlockView;
    if (patches.length === 0) {
        view = composeParamBlockView(tl, root, next, FRAME_PERIOD_MS);
        if (checkpoint && !sameBlocks(next.blocks, current.blocks)) session.checkpointBlockLayout();
        storeView(tl, root, structuredClone(next), view);
    } else {
        const candidate = applyCurvePatches(tl, root, patches);
        view = composeParamBlockView(candidate, root, next, FRAME_PERIOD_MS);
        if (checkpoint) session.checkpointBlockLayout();
        storeView(candidate, root, structuredClone(next), view);
        session.timeline = candidate;
        session.bumpTimelineVersion();
        session.host.onTimelinePublished?.(candidate);
    }
    session.markProjectDirtyAndRetitle();
    emitView(session, root, view);
    return viewPayload(view, next, session.authorityRevision());
}

/** `restore_game_param_blocks`: the GAME baseline restored over frame ranges. */
export function restoreGameParamBlocks(session: Session, args: CommandArgs): Payload {
    const root = requireString(args, "rootTrackId");
    const ranges = decodeList<SelectionFrameRange>(args?.ranges, "SelectionFrameRange", "ranges");
    const checkpoint = bool(args?.checkpoint) ?? true;
    const tl = session.timeline;
    requireTrack(tl, root);
    const current = currentEdits(tl, root);
    const U32_MAX = 0xffffffff;
    const pairs = ranges.map((r): [number, number] => [
        Math.min(r.start_frame, U32_MAX),
        Math.min(r.start_frame + r.frame_count, U32_MAX),
    ]);
    const next = restoreGameBlockRanges(tl, root, current, pairs, FRAME_PERIOD_MS);
    const view = composeParamBlockView(tl, root, next, FRAME_PERIOD_MS);
    if (checkpoint && !sameBlocks(next.blocks, current.blocks)) session.checkpointBlockLayout();
    storeView(tl, root, structuredClone(next), view);
    session.markProjectDirtyAndRetitle();
    emitView(session, root, view);
    return viewPayload(view, next, session.authorityRevision());
}
