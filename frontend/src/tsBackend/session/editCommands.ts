/**
 * Port of the track, take and MIDI-take edit commands (src-tauri `commands/timeline.rs`,
 * `commands/midi.rs`). Each is the Rust command's sequence around the kernel operation:
 * validate, checkpoint, mutate, publish. What the Rust commands also do that has no TS
 * counterpart yet (pitch-analysis scheduling, render and formant cache invalidation, the
 * gain-preview reset) belongs to the DSP stage; `SessionHost.onTimelinePublished` is where
 * playback hears about the new timeline.
 */

import type { TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import {
    pitchAnalysisAlgoFromId,
    previewPatchFromWire,
    type PitchSourceUpdate,
} from "../kernel/editOps.ts";
import {
    clipTake,
    cycleActiveTake,
    duplicateTake,
    explodeClipTakes,
    packClipsIntoTakes,
    removeTake,
    renameTake,
    selectClip,
    setClipTakeChannelMode,
    setClipTakeReversed,
    setMidiPitchSource,
    setMidiPreviewPatch,
    setProjectLength,
    switchActiveTake,
    validateMidiPitchSource,
} from "../kernel/takes.ts";
import { syncClipTakesFromFlat } from "../kernel/timeline.ts";
import {
    addTrack,
    addTrackTree,
    duplicateTrack,
    duplicateTrackTo,
    moveTrack,
    removeTrack,
    selectTrack,
    setTrackState,
    type TrackTreeNode,
} from "../kernel/tracks.ts";
import {
    bool,
    index,
    num,
    requireBool,
    requireIndex,
    requireNumber,
    requireString,
    requireStrings,
    str,
    type CommandArgs,
} from "./args.ts";
import type { Session } from "./session.ts";

/** `HistoryOp::key` of the commands here. */
const OP = {
    addTrack: "add_track",
    removeTrack: "remove_track",
    duplicateTrack: "duplicate_track",
    moveTrack: "move_track",
    editTrack: "edit_track",
    editProjectLength: "edit_project_length",
    takeSwitch: "take_switch",
    takePack: "take_pack",
    takeExplode: "take_explode",
    takeDuplicate: "take_duplicate",
    takeRemove: "take_remove",
    takeRename: "take_rename",
    takeReverse: "take_reverse",
    takeChannelMode: "take_channel_mode",
    editMidiPitchSource: "edit_midi_pitch_source",
} as const;

/**
 * A synthetic failure payload (`take_error_payload` / `midi::error_payload`): no revision,
 * so the frontend never takes it over real state; the message rides in `missing_files`.
 */
export function errorPayload(
    session: Session,
    message: string,
    withProject: boolean,
): TimelineStatePayload {
    return {
        ok: false,
        tracks: [],
        clips: [],
        created_clip_ids: null,
        created_track_ids: null,
        selected_track_id: null,
        selected_clip_id: null,
        bpm: 120,
        playhead_sec: 0,
        project_sec: null,
        project: withProject ? session.projectMetaPayload() : null,
        missing_files: [message],
        disabled_group_ids: [],
        tempo_map: null,
        undo_depth: null,
        redo_depth: null,
        notes_markdown: null,
        param_selection_restore: null,
        revision: null,
        params_revision: null,
        scope_clip_ids: null,
    };
}

/** `timeline_payload` + project meta, without publishing (select-only commands). */
function currentPayload(session: Session): TimelineStatePayload {
    const payload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    return payload;
}

/** `checkpoint.unwrap_or(true)`. */
const wantsCheckpoint = (args: CommandArgs) => bool(args?.checkpoint) ?? true;

// ── tracks ───────────────────────────────────────────────────────────────────────────────

export function addTrackCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    return session.commitTimeline(OP.addTrack, (tl) =>
        addTrack(tl, str(args?.name), str(args?.parentTrackId), index(args?.index)),
    )[0];
}

/** `add_track_tree`: replies `{ timeline, createdTrackIds }`. */
export function addTrackTreeCommand(
    session: Session,
    args: CommandArgs,
): { timeline: TimelineStatePayload; createdTrackIds: string[] } {
    const nodes = args?.nodes;
    if (!Array.isArray(nodes)) throw new Error("invalid args: `nodes` must be an array");
    const [timeline, createdTrackIds] = session.commitTimeline(OP.addTrack, (tl) =>
        addTrackTree(tl, nodes as TrackTreeNode[], index(args?.insertIndex)),
    );
    return { timeline, createdTrackIds };
}

export function removeTrackCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const trackId = requireString(args, "trackId");
    return session.commitTimeline(OP.removeTrack, (tl) => removeTrack(tl, trackId))[0];
}

/** `duplicate_track`: with a `targetIndex` the clone goes there (a null parent is the root). */
export function duplicateTrackCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const trackId = requireString(args, "trackId");
    const targetIndex = index(args?.targetIndex);
    const [payload, created] = session.commitTimeline(OP.duplicateTrack, (tl) =>
        targetIndex === null
            ? duplicateTrack(tl, trackId)
            : duplicateTrackTo(tl, trackId, str(args?.parentTrackId), targetIndex),
    );
    payload.created_track_ids = created;
    return payload;
}

export function moveTrackCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const trackId = requireString(args, "trackId");
    const targetIndex = requireIndex(args, "targetIndex");
    return session.commitTimeline(OP.moveTrack, (tl) =>
        moveTrack(tl, trackId, targetIndex, str(args?.parentTrackId)),
    )[0];
}

export function setTrackStateCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const trackId = requireString(args, "trackId");
    const algo = str(args?.pitchAnalysisAlgo);
    return session.commitTimeline(OP.editTrack, (tl) =>
        setTrackState(tl, trackId, {
            muted: bool(args?.muted),
            solo: bool(args?.solo),
            volume: num(args?.volume),
            composeEnabled: bool(args?.composeEnabled),
            pitchAnalysisAlgo: algo === null ? null : pitchAnalysisAlgoFromId(algo),
            color: str(args?.color),
            name: str(args?.name),
        }),
    )[0];
}

/** `select_track`: no undo step. */
export function selectTrackCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    selectTrack(session.timeline, requireString(args, "trackId"));
    return session.publishEditWithProject();
}

export function setProjectLengthCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const projectSec = requireNumber(args, "projectSec");
    return session.commitTimeline(OP.editProjectLength, (tl) =>
        setProjectLength(tl, projectSec),
    )[0];
}

/** `get_track_summary`: the Rust placeholder (no waveform yet). */
export function getTrackSummaryCommand(session: Session, args: CommandArgs): unknown {
    const tl = session.timeline;
    const trackId = str(args?.trackId) ?? tl.selected_track_id ?? tl.tracks[0]?.id ?? "";
    return {
        ok: true,
        track_id: trackId,
        clip_count: tl.clips.filter((c) => c.track_id === trackId).length,
        waveform_preview: [],
        pitch_range: { min: -24, max: 24 },
    };
}

/** `select_clip`: no undo step and no publish. */
export function selectClipCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    selectClip(session.timeline, str(args?.clipId));
    return currentPayload(session);
}

// ── takes ────────────────────────────────────────────────────────────────────────────────

/** Validates clip and take before any checkpoint; returns the failure payload or null. */
function checkClipTake(
    session: Session,
    clipId: string,
    takeId: string,
): TimelineStatePayload | null {
    const clip = session.timeline.clips.find((c) => c.id === clipId);
    if (!clip) return errorPayload(session, `clip not found: ${clipId}`, true);
    if (!clipTake(clip, takeId)) return errorPayload(session, `take not found: ${takeId}`, true);
    return null;
}

export function setClipActiveTakeCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const takeId = requireString(args, "takeId");
    const invalid = checkClipTake(session, clipId, takeId);
    if (invalid) return invalid;
    if (wantsCheckpoint(args)) session.checkpointTimeline(OP.takeSwitch);
    const clip = session.timeline.clips.find((c) => c.id === clipId)!;
    const switched = switchActiveTake(clip, takeId);
    if (!switched.ok) return errorPayload(session, switched.error, true);
    return session.publishEditWithProject();
}

/** `cycle_clip_takes`: a no-op (no checkpoint, no publish) when every clip has one take. */
export function cycleClipTakesCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const ids = new Set(requireStrings(args, "clipIds"));
    const direction = num(args?.direction) ?? 1;
    const tl = session.timeline;
    const willChange = tl.clips.some((c) => ids.has(c.id) && c.takes.length > 1);
    if (willChange && wantsCheckpoint(args)) session.checkpointTimeline(OP.takeSwitch);
    let changed = false;
    for (const clip of tl.clips) {
        if (ids.has(clip.id) && cycleActiveTake(clip, direction)) changed = true;
    }
    return changed ? session.publishEditWithProject() : currentPayload(session);
}

export function packClipsIntoTakesCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const clipIds = requireStrings(args, "clipIds");
    if (wantsCheckpoint(args)) session.checkpointTimeline(OP.takePack);
    const created = packClipsIntoTakes(session.timeline, clipIds);
    if (created === null) return errorPayload(session, "pack clips into takes failed", true);
    const payload = session.publishEditWithProject();
    payload.created_clip_ids = [created];
    return payload;
}

export function explodeClipTakesCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    if (wantsCheckpoint(args)) session.checkpointTimeline(OP.takeExplode);
    const created = explodeClipTakes(session.timeline, clipId);
    const payload = session.publishEdit();
    if (created.length > 0) payload.created_clip_ids = created;
    payload.project = session.projectMetaPayload();
    return payload;
}

export function duplicateClipTakeCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const takeId = requireString(args, "takeId");
    const invalid = checkClipTake(session, clipId, takeId);
    if (invalid) return invalid;
    if (wantsCheckpoint(args)) session.checkpointTimeline(OP.takeDuplicate);
    const clip = session.timeline.clips.find((c) => c.id === clipId);
    if (clip) duplicateTake(clip, takeId);
    return session.publishEditWithProject();
}

export function removeClipTakeCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const takeId = requireString(args, "takeId");
    const clip = session.timeline.clips.find((c) => c.id === clipId);
    if (!clip) return errorPayload(session, `clip not found: ${clipId}`, true);
    if (clip.takes.length <= 1) return errorPayload(session, "cannot remove the last take", true);
    if (!clipTake(clip, takeId)) return errorPayload(session, `take not found: ${takeId}`, true);
    if (wantsCheckpoint(args)) session.checkpointTimeline(OP.takeRemove);
    const target = session.timeline.clips.find((c) => c.id === clipId);
    if (target) removeTake(target, takeId);
    return session.publishEditWithProject();
}

export function renameClipTakeCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const takeId = requireString(args, "takeId");
    const name = requireString(args, "name");
    const invalid = checkClipTake(session, clipId, takeId);
    if (invalid) return invalid;
    if (wantsCheckpoint(args)) session.checkpointTimeline(OP.takeRename);
    const clip = session.timeline.clips.find((c) => c.id === clipId);
    if (clip) renameTake(clip, takeId, name);
    return session.publishEditWithProject();
}

export function setClipTakeReversedCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const takeId = requireString(args, "takeId");
    const reversed = requireBool(args, "reversed");
    const invalid = checkClipTake(session, clipId, takeId);
    if (invalid) return invalid;
    if (wantsCheckpoint(args)) session.checkpointTimeline(OP.takeReverse);
    setClipTakeReversed(session.timeline, clipId, takeId, reversed);
    return session.publishEditWithProject();
}

export function setClipTakeChannelModeCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const takeId = requireString(args, "takeId");
    const mode = requireNumber(args, "channelMode");
    const invalid = checkClipTake(session, clipId, takeId);
    if (invalid) return invalid;
    if (wantsCheckpoint(args)) session.checkpointTimeline(OP.takeChannelMode);
    setClipTakeChannelMode(session.timeline, clipId, takeId, mode);
    return session.publishEditWithProject();
}

// ── MIDI takes ───────────────────────────────────────────────────────────────────────────

/**
 * `set_midi_pitch_source`: `keepIndices` / `expectedContentHash` given beside `update`
 * override the ones inside it (`MidiPitchSourceRequest::into_update`).
 */
export function setMidiPitchSourceCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const takeId = str(args?.takeId);
    const raw = args?.update;
    if (raw === null || typeof raw !== "object")
        throw new Error("invalid args: `update` must be an object");
    const update: PitchSourceUpdate = { ...(raw as PitchSourceUpdate) };
    if (Array.isArray(args?.keepIndices)) update.keepIndices = args.keepIndices as number[];
    if (typeof args?.expectedContentHash === "string")
        update.expectedContentHash = args.expectedContentHash;
    const invalid = validateMidiPitchSource(session.timeline, clipId, takeId, update);
    if (invalid !== null) return errorPayload(session, invalid, false);
    session.checkpointTimeline(OP.editMidiPitchSource);
    const error = setMidiPitchSource(session.timeline, clipId, takeId, update);
    if (error !== null) return errorPayload(session, error, false);
    syncClipTakesFromFlat(session.timeline);
    return session.publishEditWithProject();
}

/** `set_midi_preview`: monitoring only, so no undo step. */
export function setMidiPreviewCommand(session: Session, args: CommandArgs): TimelineStatePayload {
    const clipId = requireString(args, "clipId");
    const patch = previewPatchFromWire(
        requireBool(args, "enabled"),
        num(args?.gainDb),
        str(args?.timbre),
        index(args?.polyphony),
        index(args?.channels),
    );
    const error = setMidiPreviewPatch(session.timeline, clipId, str(args?.takeId), patch);
    if (error !== null) return errorPayload(session, error, false);
    syncClipTakesFromFlat(session.timeline);
    return session.publishEditWithProject();
}
