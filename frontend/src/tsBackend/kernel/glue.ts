/**
 * Port of clip glue: `state/glue.rs` (`glue_selection`, `glue_bake_plan`) and
 * `state/clips/glue.rs` (`TimelineState::glue_clips`, pitch-reference glue).
 *
 * The bake (`editor::glue::bake_glue`, an offline mix of the selection into a temp WAV) is
 * stage F: the caller renders the plan and passes the result in, `null` when it failed or
 * was not needed.
 */

import type { Clip, MidiNoteEvent, TimelineState } from "../serde/kernelSchema.gen.ts";
import { syncTakeFromFlat } from "./clip.ts";
import { newId } from "./ids.ts";
import { clipHasPitchSource } from "./interchange/merge.ts";
import { setClipPitchReferenceNotes } from "./midiClipImport.ts";
import { f32, fmax, partialCmp, totalCmp } from "./numeric.ts";
import { clipPitchSourceNotes } from "./pitchReference.ts";
import { ensureProjectEndSec } from "./takes.ts";

/** `GlueBakePlan`: the selected audio clips of one track over their merged span. */
export interface GlueBakePlan {
    trackId: string;
    startSec: number;
    endSec: number;
    clipIds: Set<string>;
}

/** `WavInfo` of the baked file. */
export interface BakedWavInfo {
    sampleRate: number;
    totalFrames: number;
    durationSec: number;
    channels: number;
    waveformPreview: number[];
}

/** `BakedGlueSource`: the temp WAV and its info (`null` when it could not be read). */
export interface BakedGlueSource {
    path: string;
    info: BakedWavInfo | null;
}

/** `glue_selection`: at least two clips on one track, sorted by start. */
function glueSelection(tl: TimelineState, clipIds: string[]): Clip[] | null {
    if (clipIds.length < 2) return null;
    const selected = tl.clips.filter((c) => clipIds.includes(c.id)).map((c) => structuredClone(c));
    if (selected.length < 2) return null;
    const trackId = selected[0].track_id;
    if (selected.some((c) => c.track_id !== trackId)) return null;
    selected.sort((a, b) => totalCmp(a.start_sec, b.start_sec));
    return selected;
}

const mergedEnd = (selected: Clip[], start: number) =>
    selected.reduce((acc, c) => fmax(acc, c.start_sec + c.length_sec), start);

/**
 * `glue_bake_plan`: what the glue of `clipIds` must bake, or `null` when nothing needs baking
 * (an invalid selection, or pitch-reference blocks, which glue without audio).
 */
export function glueBakePlan(tl: TimelineState, clipIds: string[]): GlueBakePlan | null {
    const selected = glueSelection(tl, clipIds);
    if (selected === null || selected.every(clipHasPitchSource)) return null;
    const first = selected[0];
    return {
        trackId: first.track_id,
        startSec: first.start_sec,
        endSec: mergedEnd(selected, first.start_sec),
        clipIds: new Set(selected.map((c) => c.id)),
    };
}

/** Clears the inherited takes and rebuilds the only one from the flat fields, then replaces. */
function commitGlued(tl: TimelineState, glued: Clip, clipIds: string[]): void {
    glued.takes = [];
    glued.active_take_id = null;
    syncTakeFromFlat(glued);
    tl.clips = tl.clips.filter((c) => !clipIds.includes(c.id));
    tl.clips.push(glued);
    tl.selected_clip_id = glued.id;
}

/**
 * `TimelineState::glue_clips`: the clips glued into one. `baked` is the rendered audio of the
 * selection; `null` keeps the first clip's source over the merged span.
 */
export function glueClips(
    tl: TimelineState,
    clipIds: string[],
    baked: BakedGlueSource | null,
): void {
    const selected = glueSelection(tl, clipIds);
    if (selected === null) return;
    if (selected.every(clipHasPitchSource)) {
        gluePitchClips(tl, selected, clipIds);
        return;
    }
    const first = selected[0];
    const start = first.start_sec;
    const end = mergedEnd(selected, start);
    ensureProjectEndSec(tl, end);

    const glued = structuredClone(first);
    glued.id = newId("clip");
    glued.group_id = null;
    glued.name = "Glued";
    glued.start_sec = start;
    glued.length_sec = fmax(end - start, 0.01);
    glued.loop_enabled = false;

    if (baked !== null) {
        const info = baked.info;
        const rendered = info?.durationSec ?? glued.length_sec;
        glued.source_path = baked.path;
        glued.duration_sec = rendered;
        glued.duration_frames = info?.totalFrames ?? null;
        glued.source_sample_rate = info?.sampleRate ?? null;
        glued.waveform_preview = info === null ? null : info.waveformPreview.map(f32);
        glued.source_start_sec = 0;
        glued.source_end_sec = rendered;
        glued.playback_rate = 1;
        glued.reversed = false;
        glued.loop_enabled = false;
        glued.gain = 1;
        glued.clip_gain = 1;
        glued.muted = false;
        glued.fade_in_sec = 0;
        glued.fade_out_sec = 0;
        glued.fade_in_shape = 0;
        glued.fade_out_shape = 0;
        glued.fade_in_dir = 0;
        glued.fade_out_dir = 0;
        glued.extra_curves = null;
        glued.extra_params = null;
        glued.pitch_range = { min: -24, max: 24 };
    }
    commitGlued(tl, glued, clipIds);
}

const rest = (startSec: number, endSec: number): MidiNoteEvent => ({
    start_sec: startSec,
    end_sec: endSec,
    note: 0,
    velocity: 0,
    channel: 0,
    muted: false,
    release_velocity: 0,
});

/** `glue_pitch_clips`: the blocks' notes merged into one block, gaps filled with rests. */
function gluePitchClips(tl: TimelineState, selected: Clip[], clipIds: string[]): void {
    const start = selected[0].start_sec;
    const end = mergedEnd(selected, start);
    const length = fmax(end - start, 0.01);
    ensureProjectEndSec(tl, end);

    const merged: MidiNoteEvent[] = [];
    for (const clip of selected) {
        const offset = clip.start_sec - start;
        for (const note of clipPitchSourceNotes(clip) ?? []) {
            merged.push({
                ...note,
                start_sec: note.start_sec + offset,
                end_sec: note.end_sec + offset,
            });
        }
    }
    merged.sort((a, b) => partialCmp(a.start_sec, b.start_sec));

    const filled: MidiNoteEvent[] = [];
    let cursor = 0;
    for (const note of merged) {
        if (note.start_sec > cursor + 0.001) filled.push(rest(cursor, note.start_sec));
        filled.push(note);
        cursor = note.end_sec;
    }
    if (cursor < length - 0.001) filled.push(rest(cursor, length));

    const glued = structuredClone(selected[0]);
    glued.id = newId("clip");
    glued.name = "Glued";
    glued.start_sec = start;
    glued.length_sec = length;
    setClipPitchReferenceNotes(glued, filled, true);
    glued.color = "cyan";
    glued.source_path = null;
    glued.source_path_relative = null;
    glued.source_start_sec = 0;
    glued.source_end_sec = length;
    glued.playback_rate = 1;
    glued.reversed = false;
    glued.loop_enabled = false;
    glued.duration_sec = null;
    glued.duration_frames = null;
    glued.waveform_preview = null;
    glued.pitch_range = { min: 0, max: 127 };
    commitGlued(tl, glued, clipIds);
}
