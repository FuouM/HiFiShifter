/**
 * Port of the clip state, split and duplicate commands (src-tauri `commands/timeline.rs`:
 * `set_clip_state`, `set_clips_state_bulk`, `split_clip`, `split_clips_at`,
 * `duplicate_clips_bulk`). "Sync edit all takes", the split transition and ripple come from
 * `SessionSettings`, where the app reads its UI settings. Pitch-analysis scheduling, formant
 * rebuilds and cache eviction belong to the DSP stage; the audio engine's gain preview has
 * no TS counterpart yet.
 */

import { rippleShiftClips } from "../kernel/clipMoves.ts";
import {
    bulkClipPatchesFromWire,
    clipPatchFromWire,
    patchClipState,
    patchClipsState,
    type ClipPolicy,
} from "../kernel/clipPatch.ts";
import { duplicateClipsBulk } from "../kernel/duplicate.ts";
import {
    canSplitAt,
    splitClipsAt,
    splitClipWithTransition,
    splitTransitionOptions,
} from "../kernel/split.ts";
import { decode } from "../serde/codec.ts";
import type { DuplicateClipsBulkPayload, TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { bool, requireNumber, requireString, requireStrings, type CommandArgs } from "./args.ts";
import { errorPayload } from "./editCommands.ts";
import type { Session } from "./session.ts";

/** `HistoryOp::key` of the commands here. */
const OP = {
    editClip: "edit_clip",
    splitClip: "split_clip",
    duplicateClips: "duplicate_clips",
} as const;

/** `config::clip_policy()`. */
export function clipPolicy(session: Session): ClipPolicy {
    return {
        loopNewClips: session.settings.loopNewClipsDefault,
        syncEditsAcrossTakes: session.settings.syncEditsAcrossTakes,
    };
}

/** `ripple_settings`: the affected tracks for a mode (`null` = every track). */
function rippleTracks(session: Session, trackIds: Iterable<string>): Set<string> | null {
    return session.settings.rippleMode === "track" ? new Set(trackIds) : null;
}

/** `timeline_payload` + project meta, without publishing. */
function currentPayload(session: Session): TimelineStatePayload {
    const payload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    return payload;
}

/**
 * `set_clip_state`: every patch field is a named argument. Channel mode and host grouping
 * are not set here (`set_clip_take_channel_mode` / the plugin bridge). A start or length
 * change ripples later clips by the clip's right-edge displacement.
 */
export function setClipStateCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const patch = clipPatchFromWire(args ?? {}, "args");
    patch.channel_mode = null;
    patch.host_group_id = null;
    const tl = session.timeline;
    const before = tl.clips.find((c) => c.id === clipId);
    const previous = before ? { ...before } : undefined;
    if (bool(args?.checkpoint) ?? true) session.checkpointTimeline(OP.editClip);
    patchClipState(tl, clipId, patch, clipPolicy(session));
    if (
        (patch.start_sec !== null || patch.length_sec !== null) &&
        session.settings.rippleMode !== "off" &&
        previous !== undefined
    ) {
        const after = tl.clips.find((c) => c.id === clipId);
        if (after !== undefined) {
            const delta =
                after.start_sec + after.length_sec - (previous.start_sec + previous.length_sec);
            if (Math.abs(delta) > 1e-9)
                rippleShiftClips(
                    tl,
                    [clipId],
                    rippleTracks(session, [previous.track_id]),
                    previous.start_sec,
                    delta,
                    session.settings.lockParamLines,
                );
        }
    }
    return session.publishEditWithProject();
}

/**
 * `set_clips_state_bulk`: `checkpoint: false` merges into the open undo step and fails without
 * one. Resized clips ripple once, as one region. The reply covers the touched clips only and
 * is not published.
 */
export function setClipsStateBulkCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const updates = bulkClipPatchesFromWire(args?.updates);
    if (bool(args?.checkpoint) ?? true) session.checkpointTimeline(OP.editClip);
    else if (!session.historyStepIsOpen())
        return errorPayload(session, "checkpoint:false without an open step", false);
    const tl = session.timeline;
    const resized = updates
        .filter((u) => u.patch.start_sec !== null || u.patch.length_sec !== null)
        .flatMap((u) => {
            const c = tl.clips.find((x) => x.id === u.clipId);
            return c === undefined
                ? []
                : [
                      {
                          id: u.clipId,
                          trackId: c.track_id,
                          start: c.start_sec,
                          end: c.start_sec + c.length_sec,
                      },
                  ];
        });
    patchClipsState(tl, updates, clipPolicy(session));

    if (session.settings.rippleMode !== "off" && resized.length > 0) {
        const origin = resized.reduce((m, r) => Math.min(m, r.start), Infinity);
        const oldRight = resized.reduce((m, r) => Math.max(m, r.end), -Infinity);
        let newRight = oldRight;
        for (const r of resized) {
            const after = tl.clips.find((c) => c.id === r.id);
            if (after !== undefined)
                newRight = Math.max(newRight, after.start_sec + after.length_sec);
        }
        const delta = newRight - oldRight;
        if (Math.abs(delta) > 1e-9)
            rippleShiftClips(
                tl,
                resized.map((r) => r.id),
                rippleTracks(
                    session,
                    resized.map((r) => r.trackId),
                ),
                origin,
                delta,
                session.settings.lockParamLines,
            );
    }
    session.host.onTimelinePublished?.(tl);
    const payload = session.timelinePayloadScoped(updates.map((u) => u.clipId));
    payload.project = session.projectMetaPayload();
    return payload;
}

/** `split_clip`: no undo step when the time is outside the clip; selects the right part. */
export function splitClipCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const splitSec = requireNumber(args, "splitSec");
    const tl = session.timeline;
    if (!canSplitAt(tl, clipId, splitSec)) return currentPayload(session);
    session.checkpointTimeline(OP.splitClip);
    const opts = splitTransitionOptions(session.settings.splitTransition);
    const rightId = splitClipWithTransition(tl, clipId, splitSec, opts);
    if (rightId !== null) tl.selected_clip_id = rightId;
    const payload = session.publishEdit();
    if (rightId !== null) payload.created_clip_ids = [rightId];
    payload.project = session.projectMetaPayload();
    return payload;
}

/** `split_clips_at`: the splittable clips only; selects the first right part. */
export function splitClipsAtCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const splitSec = requireNumber(args, "splitSec");
    const tl = session.timeline;
    const eligible = requireStrings(args, "clipIds").filter((id) => canSplitAt(tl, id, splitSec));
    if (eligible.length === 0) return currentPayload(session);
    session.checkpointTimeline(OP.splitClip);
    const before = new Set(tl.clips.map((c) => c.id));
    splitClipsAt(tl, eligible, splitSec, splitTransitionOptions(session.settings.splitTransition));
    const rightIds = tl.clips.map((c) => c.id).filter((id) => !before.has(id));
    if (rightIds.length > 0) tl.selected_clip_id = rightIds[0];
    const payload = session.publishEdit();
    if (rightIds.length > 0) payload.created_clip_ids = rightIds;
    payload.project = session.projectMetaPayload();
    return payload;
}

export function duplicateClipsBulkCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const payload = decode(
        "DuplicateClipsBulkPayload",
        (args?.payload ?? null) as Wire,
        "payload",
    ) as DuplicateClipsBulkPayload;
    session.checkpointTimeline(OP.duplicateClips);
    const created = duplicateClipsBulk(session.timeline, payload);
    const reply = session.publishEditWithProject();
    reply.created_clip_ids = created;
    return reply;
}
