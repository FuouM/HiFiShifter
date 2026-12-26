/** `commands/pitch_progress.rs`: what the pitch analysis (`dsp/pitchAnalysis.ts`) has so far. */

import { DEFAULT_FRAME_PERIOD_MS } from "../kernel/defaults.ts";
import { clipPitchData, type ClipPitchData } from "../kernel/pitchCurve.ts";
import type { Session } from "./session.ts";

/** `get_clip_pitch_data`: for windows that missed the `clip_pitch_data` events. */
export function getClipPitchData(
    session: Session,
    clipIds: readonly string[],
): { ok: true; payloads: ClipPitchData[] } {
    const { timeline, host } = session;
    const payloads = clipIds.flatMap((id) => {
        const clip = timeline.clips.find((c) => c.id === id);
        if (clip === undefined) return [];
        const source = host.clipSourcePitch?.(clip) ?? null;
        return clipPitchData(clip, source, DEFAULT_FRAME_PERIOD_MS) ?? [];
    });
    return { ok: true, payloads };
}

/** `get_pitch_analysis_progress` (`PitchProgressPayload`). */
export function getPitchAnalysisProgress(session: Session): Record<string, unknown> | null {
    const progress = session.host.pitchAnalysisProgress?.() ?? null;
    if (progress === null) return null;
    const { currentClipName, completedClips, totalClips } = progress;
    return {
        rootTrackId: "",
        progress: completedClips / totalClips,
        etaSeconds: null,
        currentClipName,
        completedClips,
        totalClips,
    };
}
