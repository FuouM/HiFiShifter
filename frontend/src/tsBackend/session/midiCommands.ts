/**
 * Port of the MIDI take commands (src-tauri `commands/midi.rs`): `get_midi_take`,
 * `edit_midi_take`, `create_midi_clip`, `attach_midi_pitch_source` and
 * `bake_midi_pitch_source`. Replies built with `json!` in Rust carry f32 widened to f64
 * (`toIpcValue(.., true)`). The SMF clipboard commands wait for the clipboard stage.
 */

import type { ClipPolicy } from "../kernel/clipPatch.ts";
import {
    applyPatch,
    attachMidiPitchSource,
    bakeMidiPitchSource,
    createMidiClip,
    editMidiTake,
    midiTakeSnapshot,
    validateAttachMidiPitchSource,
    validateBakeMidiPitchSource,
} from "../kernel/midiEdit.ts";
import { syncClipTakesFromFlat } from "../kernel/timeline.ts";
import { MANUAL_DEFAULTS } from "../serde/manualCodecs.ts";
import { decode, SerdeError } from "../serde/codec.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type {
    BakePitchSourceRequest,
    MidiEditPatch,
    MidiEditStep,
    MidiTakeInit,
    MidiTakeSnapshot,
    PitchSourceOptions,
    TimelineStatePayload,
} from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { bool, requireNumber, requireString, str, type CommandArgs } from "./args.ts";
import { clipPolicy } from "./clipStateCommands.ts";
import { errorPayload } from "./editCommands.ts";
import type { Session } from "./session.ts";

/** `history_op_for`: the undo-history key of a MIDI edit step. */
const HISTORY_OP: Record<MidiEditStep, string> = {
    Notes: "edit_midi_notes",
    Velocity: "edit_midi_velocity",
    Expression: "edit_midi_expression",
    Transform: "edit_midi_transform",
    Quantize: "edit_midi_quantize",
    PitchSource: "edit_midi_pitch_source",
};

const snapshotValue = (s: MidiTakeSnapshot) => toIpcValue("MidiTakeSnapshot", s, true);
const payloadValue = (p: TimelineStatePayload) => toIpcValue("TimelineStatePayload", p, true);

function policyOf(session: Session): ClipPolicy {
    return clipPolicy(session);
}

function snapshotOf(session: Session, clipId: string, takeId: string | null) {
    return midiTakeSnapshot(session.timeline, clipId, takeId);
}

export function getMidiTakeCommand(session: Session, args: CommandArgs): unknown {
    const snapshot = snapshotOf(session, requireString(args, "clipId"), str(args?.takeId));
    return snapshot.ok
        ? { ok: true, snapshot: snapshotValue(snapshot.value) }
        : { ok: false, error: snapshot.error };
}

/**
 * `edit_midi_take`: one gesture, one undo step. The patch is checked against a copy first, so
 * a conflict or a bad index leaves no step; every failure after the patch parses carries the
 * snapshot so the frontend can rebase.
 */
export function editMidiTakeCommand(session: Session, args: CommandArgs): unknown {
    const clipId = requireString(args, "clipId");
    const takeId = str(args?.takeId);
    let patch: MidiEditPatch;
    try {
        patch = decode("MidiEditPatch", (args?.patch ?? null) as Wire, "patch") as MidiEditPatch;
    } catch (error) {
        if (!(error instanceof SerdeError)) throw error;
        const snapshot = snapshotOf(session, clipId, takeId);
        return {
            ok: false,
            error: `invalid_patch: ${error.message}`,
            snapshot: snapshot.ok ? snapshotValue(snapshot.value) : null,
        };
    }
    const tl = session.timeline;
    const before = snapshotOf(session, clipId, takeId);
    if (!before.ok) return { ok: false, error: before.error };
    // `apply_patch` on the snapshot's copy: the dry run of the edit below.
    const dryRun = applyPatch(before.value.data, patch);
    if (!dryRun.ok)
        return { ok: false, error: dryRun.error, snapshot: snapshotValue(before.value) };
    session.checkpointTimeline(HISTORY_OP[patch.step ?? "Notes"]);
    const data = editMidiTake(tl, clipId, takeId, patch);
    if (!data.ok) return { ok: false, error: data.error, snapshot: snapshotValue(before.value) };
    syncClipTakesFromFlat(tl);
    session.host.onTimelinePublished?.(tl);
    const after = snapshotOf(session, clipId, takeId);
    if (!after.ok) return { ok: false, error: after.error };
    const payload = session.timelinePayloadScoped([clipId]);
    payload.project = session.projectMetaPayload();
    return {
        ok: true,
        data: toIpcValue("MidiTakeData", data.value, true),
        contentHash: after.value.content_hash,
        expressionRoundTrip: toIpcValue(
            "ExpressionRoundTrip",
            after.value.expression_round_trip,
            true,
        ),
        snapshot: snapshotValue(after.value),
        payload: payloadValue(payload),
    };
}

/** `create_midi_clip`: one undo step ("add clip"), the snapshot and a scoped payload. */
export function createMidiClipCommand(session: Session, args: CommandArgs): unknown {
    const pitchSource =
        (bool(args?.pitchSource) ?? false)
            ? (MANUAL_DEFAULTS.PitchSourceOptions() as PitchSourceOptions)
            : null;
    const init =
        args?.init === undefined || args.init === null
            ? null
            : (decode("MidiTakeInit", args.init as Wire, "init") as MidiTakeInit);
    const tl = session.timeline;
    session.checkpointTimeline("add_clip");
    const created = createMidiClip(
        tl,
        str(args?.trackId),
        requireNumber(args, "startSec"),
        requireNumber(args, "lengthSec"),
        requireString(args, "name"),
        pitchSource,
        init,
        policyOf(session),
    );
    if (!created.ok) return { ok: false, error: created.error };
    const clipId = created.value;
    syncClipTakesFromFlat(tl);
    session.host.onTimelinePublished?.(tl);
    const snapshot = snapshotOf(session, clipId, null);
    if (!snapshot.ok) return { ok: false, error: snapshot.error };
    const payload = session.timelinePayloadScoped([clipId]);
    payload.created_clip_ids = [clipId];
    payload.project = session.projectMetaPayload();
    return {
        ok: true,
        clipId,
        takeId: snapshot.value.take_id,
        snapshot: snapshotValue(snapshot.value),
        payload: payloadValue(payload),
    };
}

/** `attach_midi_pitch_source`: checks first, then one "pitch source" undo step. */
export function attachMidiPitchSourceCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const options =
        args?.options === undefined || args.options === null
            ? null
            : (decode("PitchSourceOptions", args.options as Wire, "options") as PitchSourceOptions);
    const request = {
        clip_id: requireString(args, "clipId"),
        source_clip_id: requireString(args, "sourceClipId"),
        take_id: str(args?.takeId),
        options,
    };
    const tl = session.timeline;
    const invalid = validateAttachMidiPitchSource(tl, request);
    if (invalid !== null) return errorPayload(session, invalid, false);
    session.checkpointTimeline("edit_midi_pitch_source");
    const outcome = attachMidiPitchSource(tl, request);
    if (!outcome.ok) return errorPayload(session, outcome.error, false);
    syncClipTakesFromFlat(tl);
    return session.publishEditWithProject();
}

/** `bake_midi_pitch_source`: checks first, then one "pitch source" undo step. */
export function bakeMidiPitchSourceCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const request = decode(
        "BakePitchSourceRequest",
        (args?.request ?? null) as Wire,
        "request",
    ) as BakePitchSourceRequest;
    const tl = session.timeline;
    const invalid = validateBakeMidiPitchSource(tl, request);
    if (invalid !== null) return errorPayload(session, invalid, false);
    session.checkpointTimeline("edit_midi_pitch_source");
    const outcome = bakeMidiPitchSource(tl, request, "Pitch Source", policyOf(session));
    if (!outcome.ok) return errorPayload(session, outcome.error, false);
    syncClipTakesFromFlat(tl);
    const payload = session.publishEditWithProject();
    payload.created_clip_ids = outcome.value.created_clip_ids;
    payload.created_track_ids = outcome.value.created_track_ids;
    return payload;
}
