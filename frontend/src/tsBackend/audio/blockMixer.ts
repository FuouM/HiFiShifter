/**
 * One block of playback: the stems under the playhead times their gains, the track peaks for the
 * meters, then the metronome. What `mix_into_scratch_stereo` does per callback; a pure function
 * of the plan, the stems and the position.
 */

import { mixMetronome, type MetronomeVoice } from "../kernel/metronome.ts";
import type { PlannedClip, StemPlan } from "./stemPlan.ts";

/** Interleaved stereo at the plan's rate, from the clip's start. */
export type Stem = Float32Array;

export interface Block {
    left: Float32Array;
    right: Float32Array;
    /** Per track with a clip in the block: its loudest sample. */
    peaks: Map<string, number>;
}

/** The clips of the plan that sound between two frames. */
export const clipsBetween = (plan: StemPlan, from: number, to: number): PlannedClip[] =>
    plan.clips.filter((c) => c.startFrame < to && c.startFrame + c.frames > from);

/** Mixes `frames` frames from `from`; `since` is where playback began, for the metronome. */
export function mixBlock(
    plan: StemPlan,
    stems: ReadonlyMap<string, Stem>,
    metronome: MetronomeVoice | null,
    from: number,
    frames: number,
    since: number,
): Block {
    const left = new Float32Array(frames);
    const right = new Float32Array(frames);
    const peaks = new Map<string, number>();
    for (const { stem, trackId, startFrame, gain, frames: length } of clipsBetween(
        plan,
        from,
        from + frames,
    )) {
        const samples = stems.get(stem);
        if (samples === undefined) continue;
        const end = Math.min(from + frames, startFrame + Math.min(length, samples.length / 2));
        let peak = peaks.get(trackId) ?? 0;
        for (let f = Math.max(from, startFrame); f < end; f++) {
            const l = samples[2 * (f - startFrame)] * gain;
            const r = samples[2 * (f - startFrame) + 1] * gain;
            left[f - from] += l;
            right[f - from] += r;
            peak = Math.max(peak, Math.abs(l), Math.abs(r));
        }
        peaks.set(trackId, peak);
    }
    if (metronome !== null) mixMetronome([left, right], metronome, from, since, plan.sampleRate);
    for (const channel of [left, right])
        for (let i = 0; i < frames; i++)
            channel[i] = Number.isFinite(channel[i]) ? Math.min(Math.max(channel[i], -1), 1) : 0;
    return { left, right, peaks };
}
