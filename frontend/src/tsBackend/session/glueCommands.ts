/**
 * Port of `glue_clips` (src-tauri `commands/timeline.rs`): the selection glued into one clip.
 * The audio bake is `SessionHost.bakeGlue` (stage F); without it, or when it fails, the glued
 * clip keeps the first clip's source over the merged span, as Rust does when its bake fails.
 * The glued clips' roots are handed to `schedulePitchOrig`.
 */

import { glueBakePlan, glueClips } from "../kernel/glue.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import type { TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import { requireStrings, type CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

const OP_GLUE_CLIP = "glue_clip";

/** `glue_clips`. */
export async function glueClipsCommand(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    const clipIds = requireStrings(args, "clipIds");
    const tl = session.timeline;
    // Decided before the checkpoint: with fewer than two live clips nothing changes.
    const live = clipIds.filter((id) => tl.clips.some((c) => c.id === id)).length;
    if (live < 2) {
        const payload = session.timelinePayload();
        payload.project = session.projectMetaPayload();
        return payload;
    }
    session.checkpointTimeline(OP_GLUE_CLIP);
    const roots = new Set<string>();
    for (const id of clipIds) {
        const clip = tl.clips.find((c) => c.id === id);
        const root = clip === undefined ? null : resolveRootTrackId(tl, clip.track_id);
        if (root !== null) roots.add(root);
    }
    const plan = glueBakePlan(tl, clipIds);
    const bake = session.host.bakeGlue;
    const baked = plan === null || bake === undefined ? null : await bake(tl, plan);
    glueClips(session.timeline, clipIds, baked);
    const payload = session.publishEditWithProject();
    for (const root of roots) session.host.schedulePitchOrig?.(root);
    return payload;
}
