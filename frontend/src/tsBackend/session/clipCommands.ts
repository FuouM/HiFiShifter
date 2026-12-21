/**
 * Port of the clip move, removal, gap-closing, linked-parameter and group commands
 * (src-tauri `commands/timeline.rs`, `commands/timeline_commands.rs`). Ripple direction and
 * "lock param lines" come from `SessionSettings`, where the app reads its UI settings. What
 * the Rust commands also do that has no TS counterpart yet (pitch-analysis scheduling of the
 * touched roots, formant-rebuild cancellation) belongs to the DSP stage.
 */

import {
    clipsGroupable,
    closeTrackGapsMoves,
    groupClips,
    moveClipPayloadFromWire,
    moveClips,
    moveClipsWithRipple,
    removeClipsWithRipple,
    toggleGroupDisabled,
    ungroupClips,
    type MoveClipPayload,
    type RippleSettings,
} from "../kernel/clipMoves.ts";
import {
    applyLinkedParamsToClip,
    extractClipLinkedParams,
    linkedParamsFromWire,
    linkedParamsToWire,
} from "../kernel/linkedParams.ts";
import type { TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import {
    bool,
    requireNumber,
    requireString,
    requireStrings,
    str,
    type CommandArgs,
} from "./args.ts";
import type { Session } from "./session.ts";

/** `HistoryOp::key` of the commands here. */
const OP = {
    removeClip: "remove_clip",
    moveClip: "move_clip",
    closeGaps: "close_gaps",
    applyLinkedParams: "apply_linked_params",
    groupClips: "group_clips",
    ungroupClips: "ungroup_clips",
    toggleGroupDisabled: "toggle_group_disabled",
} as const;

/** `ripple_settings`. */
function rippleSettings(session: Session): RippleSettings {
    return { mode: session.settings.rippleMode, linkParams: session.settings.lockParamLines };
}

export function removeClipsCommand(session: Session, clipIds: string[]): TimelineStatePayload {
    session.checkpointTimeline(OP.removeClip);
    removeClipsWithRipple(session.timeline, clipIds, rippleSettings(session));
    return session.publishEditWithProject();
}

/** `move_clips`: `moveLinkedParams` defaults to the "lock param lines" setting. */
export function moveClipsCommand(
    session: Session,
    moves: MoveClipPayload[],
    moveLinkedParams: boolean | null,
): TimelineStatePayload {
    session.checkpointTimeline(OP.moveClip);
    moveClipsWithRipple(
        session.timeline,
        moves,
        moveLinkedParams ?? session.settings.lockParamLines,
        rippleSettings(session),
    );
    return session.publishEditWithProject();
}

export function moveClipCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    return moveClipsCommand(
        session,
        [
            {
                clip_id: requireString(args, "clipId"),
                start_sec: requireNumber(args, "startSec"),
                track_id: str(args?.trackId),
            },
        ],
        bool(args?.moveLinkedParams),
    );
}

export function moveClipsListCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const raw = args?.moves;
    if (!Array.isArray(raw)) throw new Error("invalid args: `moves` must be an array");
    return moveClipsCommand(
        session,
        raw.map(moveClipPayloadFromWire),
        bool(args?.moveLinkedParams),
    );
}

/** `get_clip_linked_params`: `{ ok, linkedParams }` (inside `json!`, so f32 widened). */
export function getClipLinkedParamsCommand(session: Session, args: CommandArgs): unknown {
    const linked = extractClipLinkedParams(session.timeline, requireString(args, "clipId"));
    if (linked === null) return { ok: false, error: "clip_not_found" };
    return { ok: true, linkedParams: linkedParamsToWire(linked, true) };
}

export function applyClipLinkedParamsCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const linked = linkedParamsFromWire(args?.linkedParams);
    return session.commitTimeline(OP.applyLinkedParams, (tl) =>
        applyLinkedParamsToClip(tl, clipId, linked),
    )[0];
}

/** `close_track_gaps`: nothing to move means no undo step and no publish. */
export function closeTrackGapsCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const trackId = requireString(args, "trackId");
    const tl = session.timeline;
    const moves = closeTrackGapsMoves(tl, trackId, requireNumber(args, "fromSec"));
    if (moves.length === 0) {
        const payload = session.timelinePayload();
        payload.project = session.projectMetaPayload();
        return payload;
    }
    session.checkpointTimeline(OP.closeGaps);
    moveClips(tl, moves, session.settings.lockParamLines);
    return session.publishEditWithProject();
}

/** `group_clips`: no undo step unless two live clips not yet in one group; never publishes. */
export function groupClipsCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const clipIds = requireStrings(args, "clipIds");
    if (!clipsGroupable(session.timeline, clipIds)) return session.timelinePayload();
    session.checkpointTimeline(OP.groupClips);
    groupClips(session.timeline, clipIds);
    return session.timelinePayload();
}

/** `ungroup_clips`: no undo step unless a selected clip is grouped; never publishes. */
export function ungroupClipsCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const clipIds = requireStrings(args, "clipIds");
    const tl = session.timeline;
    const anyGrouped = clipIds.some(
        (id) => (tl.clips.find((c) => c.id === id)?.group_id ?? null) !== null,
    );
    if (!anyGrouped) return session.timelinePayload();
    session.checkpointTimeline(OP.ungroupClips);
    ungroupClips(tl, clipIds);
    return session.timelinePayload();
}

export function toggleGroupDisabledCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const groupId = requireString(args, "groupId");
    session.checkpointTimeline(OP.toggleGroupDisabled);
    toggleGroupDisabled(session.timeline, groupId);
    return session.timelinePayload();
}
