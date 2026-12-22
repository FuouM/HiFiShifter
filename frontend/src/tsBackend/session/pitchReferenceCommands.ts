/**
 * Port of `convert_clips_to_pitch_reference` and `update_pitch_reference` (src-tauri
 * `commands/timeline.rs`). The clips' pitch curves come from `SessionHost.clipPitchMidi` and
 * the roots' original lines are re-assembled by `SessionHost.assembleRootPitch` (both stage
 * F); the roots are then handed to `schedulePitchOrig`.
 */

import {
    convertClipsToPitchReference,
    PITCH_REFERENCE_FRAME_PERIOD_MS,
    pitchReferenceConversionCandidates,
    updatePitchReferenceFromTrackParams,
} from "../kernel/pitchReference.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import type { TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import { requireStrings, type CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

const OP_PITCH_REFERENCE = "pitch_reference";

/** The distinct roots of the clips (pitch analysis is scheduled per root). */
function clipRoots(session: Session, clipIds: string[]): string[] {
    const tl = session.timeline;
    const roots = new Set<string>();
    for (const id of clipIds) {
        const clip = tl.clips.find((c) => c.id === id);
        const root = clip === undefined ? null : resolveRootTrackId(tl, clip.track_id);
        if (root !== null) roots.add(root);
    }
    return [...roots];
}

/** `convert_clips_to_pitch_reference`: audio blocks become pitch-reference blocks. */
export async function convertClipsToPitchReferenceCommand(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    const clipIds = requireStrings(args, "clipIds");
    session.checkpointTimeline(OP_PITCH_REFERENCE);
    const roots = clipRoots(session, clipIds);
    const curves = new Map<string, readonly number[]>();
    const analyse = session.host.clipPitchMidi;
    if (analyse !== undefined) {
        for (const clip of pitchReferenceConversionCandidates(session.timeline, clipIds)) {
            const curve = await analyse(clip, PITCH_REFERENCE_FRAME_PERIOD_MS);
            if (curve !== null) curves.set(clip.id, curve);
        }
    }
    convertClipsToPitchReference(session.timeline, clipIds, curves);
    const payload = session.publishEditWithProject();
    for (const root of roots) session.host.schedulePitchOrig?.(root);
    return payload;
}

/** `update_pitch_reference`: pitch-reference notes rewritten from the edited pitch line. */
export function updatePitchReferenceCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const clipIds = requireStrings(args, "clipIds");
    session.checkpointTimeline(OP_PITCH_REFERENCE);
    const roots = clipRoots(session, clipIds);
    const tl = session.timeline;
    for (const root of updatePitchReferenceFromTrackParams(tl, clipIds))
        session.host.assembleRootPitch?.(tl, root);
    const payload = session.publishEditWithProject();
    for (const root of roots) session.host.schedulePitchOrig?.(root);
    return payload;
}
