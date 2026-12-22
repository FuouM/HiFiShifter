/**
 * Port of `glue_clips` (src-tauri `commands/timeline.rs`): the selection glued into one clip.
 * The audio bake is `SessionHost.bakeGlue` (`dsp/dspHost.ts`); without it, or when it fails, the glued
 * clip keeps the first clip's source over the merged span, as Rust does when its bake fails.
 * The glued clips' roots are handed to `schedulePitchOrig`.
 */

import { glueBakePlan, glueClips } from "../kernel/glue.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import { encode } from "../serde/codec.ts";
import type { TimelineState, TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import { toJsonText } from "../serde/ser.ts";
import { requireStrings, type CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

const OP_GLUE_CLIP = "glue_clip";

/** The clips as the project file has them, to tell whether they changed. */
function clipsText(tl: TimelineState, ids: readonly string[]): string {
    const clips = tl.clips.filter((c) => ids.includes(c.id));
    return clips.map((c) => toJsonText(encode("Clip", c))).join();
}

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
    // Before the checkpoint: a bake that rejects leaves the project and its history alone.
    const plan = glueBakePlan(tl, clipIds);
    const bake = session.host.bakeGlue;
    const stretch =
        session.project.stretchAlgorithmOverride ?? session.settings.defaultStretchAlgorithm;
    let baked = null;
    if (plan !== null && bake !== undefined) {
        const before = clipsText(tl, clipIds);
        baked = await bake(tl, plan, stretch);
        // The bake takes seconds, and the project stays editable meanwhile.
        if (clipsText(session.timeline, clipIds) !== before)
            throw new Error("the clips changed while they were rendered; glue them again");
    }
    session.checkpointTimeline(OP_GLUE_CLIP);
    const roots = new Set<string>();
    for (const id of clipIds) {
        const clip = session.timeline.clips.find((c) => c.id === id);
        const root =
            clip === undefined ? null : resolveRootTrackId(session.timeline, clip.track_id);
        if (root !== null) roots.add(root);
    }
    glueClips(session.timeline, clipIds, baked);
    const payload = session.publishEditWithProject();
    for (const root of roots) session.host.schedulePitchOrig?.(root);
    return payload;
}
