/**
 * Port of `pitch_analysis/curve.rs`: a clip's pitch over its timeline span, from its
 * pitch-reference notes or cut out of the analysed curve of its whole source.
 */

import type { Clip, MidiNoteEvent } from "../serde/kernelSchema.gen.ts";
import { clipSourceMediaDurationSec } from "./clip.ts";
import { f32, partialCmp, roundHalfAway } from "./numeric.ts";
import {
    clipLoopCycleSpanSec,
    clipPitchSourceNotes,
    placeNoteOccurrenceFrames,
    writeRanges,
} from "./pitchReference.ts";

/** An analysed curve: f32 values, one per frame. */
export type Curve = ArrayLike<number>;

const round = roundHalfAway;
/** `as usize` of a float: truncated, saturating at 0, NaN to 0. */
export const usize = (v: number) => (Number.isNaN(v) ? 0 : Math.max(Math.trunc(v), 0));
const remEuclid = (a: number, n: number) => ((a % n) + n) % n;
/** The rate as the pitch mappings sanitize it. */
export const pitchRate = (rate: number): number => (Number.isFinite(rate) && rate > 0 ? rate : 1);

/** `place_note_occurrence_in_loop`: the loop placement of a note, or `null`. */
export function placeInLoop(clip: Clip, note: MidiNoteEvent, fp: number) {
    const cycle = clipLoopCycleSpanSec(clip);
    if (cycle === null) return null;
    const d = clipSourceMediaDurationSec(clip);
    const revEnd = d !== null && d > 1e-9 ? Math.min(clip.source_end_sec, d) : clip.source_end_sec;
    return placeNoteOccurrenceFrames(
        clip.reversed,
        clip.playback_rate,
        fp,
        clip.source_start_sec,
        revEnd,
        cycle,
        note.start_sec,
        note.end_sec,
    );
}

/**
 * The clip's pitch-reference notes over its timeline span (the notes branch of
 * `build_clip_pitch_curve` and of `midi_export::read_pitch_for_clip`).
 */
export function notesCurve(clip: Clip, notes: readonly MidiNoteEvent[], fp: number): number[] {
    const clipLen = Math.max(clip.length_sec, 0);
    const target = usize(Math.max(round((clipLen * 1000) / fp), 1));
    const curve = new Array<number>(target).fill(0);
    const write = (from: number, to: number, value: number) => {
        for (let f = from; f < to; f++) if (value > curve[f] || curve[f] <= 0) curve[f] = value;
    };
    const pr =
        Number.isFinite(clip.playback_rate) && clip.playback_rate > 0 ? clip.playback_rate : 1;
    let srcEnd = clip.source_end_sec;
    if (!(srcEnd > 0)) {
        const ends = notes.map((n) => n.end_sec);
        const maxEnd =
            ends.length === 0 ? clipLen : ends.reduce((a, b) => (partialCmp(b, a) >= 0 ? b : a));
        srcEnd = Math.max(maxEnd, clipLen);
    }
    const srcStart =
        !clip.loop_enabled && clip.reversed ? srcEnd - clipLen * pr : clip.source_start_sec;
    const srcTotal = srcEnd - srcStart;
    for (const note of notes) {
        const placement = placeInLoop(clip, note, fp);
        if (placement !== null) {
            for (const [s, e] of writeRanges(placement, target)) write(s, e, note.note);
            continue;
        }
        if (note.end_sec <= srcStart || note.start_sec >= srcEnd) continue;
        const relStart = Math.max(note.start_sec - srcStart, 0);
        const relEnd = Math.min(note.end_sec - srcStart, srcTotal);
        if (relEnd <= relStart) continue;
        const [effStart, effEnd] = clip.reversed
            ? [Math.max(srcTotal - relEnd, 0), Math.min(srcTotal - relStart, srcTotal)]
            : [relStart, relEnd];
        if (effEnd <= effStart) continue;
        const from = usize(round(((effStart / pr) * 1000) / fp));
        const to = Math.min(usize(round(((effEnd / pr) * 1000) / fp)), target);
        if (from < to) write(from, to, note.note);
    }
    if (clip.midi_fill_gaps && target > 0) {
        const first = curve.findIndex((v) => v > 0);
        let last = curve.length - 1;
        while (last >= 0 && !(curve[last] > 0)) last--;
        if (first >= 0 && first < last) {
            let lastPitch = 0;
            for (let i = first; i <= last; i++) {
                if (curve[i] > 0) lastPitch = curve[i];
                else if (lastPitch > 0) curve[i] = lastPitch;
            }
        }
    }
    return curve;
}

/** `clip_playback_window_sec`: the part of the source the clip plays. */
export function clipPlaybackWindowSec(clip: Clip): [number, number] {
    if (clip.loop_enabled) return [clip.source_start_sec, clip.source_end_sec];
    const rate =
        Number.isFinite(clip.playback_rate) && clip.playback_rate > 1e-6 ? clip.playback_rate : 1;
    const span = Math.max(clip.length_sec, 0) * rate;
    return clip.reversed
        ? [clip.source_end_sec - span, clip.source_end_sec]
        : [clip.source_start_sec, clip.source_start_sec + span];
}

/** `clip_pitch_trim_window_sec`. */
export function clipPitchTrimWindowSec(clip: Clip): [number, number] {
    return !clip.loop_enabled && clip.reversed
        ? clipPlaybackWindowSec(clip)
        : [clip.source_start_sec, clip.source_end_sec];
}

/** `resample_curve_linear`, in f32. */
export function resampleCurveLinear(values: Curve, outLen: number): number[] {
    const inLen = values.length;
    if (outLen === 0) return [];
    if (inLen === 0) return new Array<number>(outLen).fill(0);
    if (inLen === outLen) return Array.from(values);
    if (inLen === 1) return new Array<number>(outLen).fill(values[0]);
    if (outLen === 1) return [values[0]];
    const scale = (inLen - 1) / (outLen - 1);
    return Array.from({ length: outLen }, (_, of) => {
        const t = of * scale;
        const i0 = Math.floor(t);
        const i1 = Math.min(i0 + 1, inLen - 1);
        const a = values[i0];
        return f32(a + f32(f32(values[i1] - a) * f32(t - i0)));
    });
}

/** `assemble_nonloop_pitch_from_window`: 0 where the window leaves the media. */
export function assembleNonloopPitchFromWindow(
    full: Curve,
    fp: number,
    winStartSec: number,
    winEndSec: number,
    rate: number,
    targetFrames: number,
): number[] {
    const start = (winStartSec * 1000) / fp;
    const endLimit = Math.min((winEndSec * 1000) / fp, full.length);
    return Array.from({ length: targetFrames }, (_, i) => {
        const idx = round(start + i * rate);
        return idx < 0 || idx >= endLimit ? 0 : full[idx];
    });
}

export interface TrimOptions {
    framePeriodMs: number;
    sourceStartSec: number;
    sourceEndSec: number;
    playbackRate: number;
    clipLenSec: number;
    loop: boolean;
    /** The period of a loop; `null` when unknown. */
    mediaTotalSec: number | null;
    /** Only for a loop: without one the caller reverses the result. */
    reversed: boolean;
}

/** `trim_and_resample_midi`: the clip's visible part of the curve of its whole source. */
export function trimAndResampleMidi(full: Curve, o: TrimOptions): number[] {
    const { loop, reversed, playbackRate, clipLenSec, sourceStartSec } = o;
    const fp = Math.max(o.framePeriodMs, 0.1);
    const frame = (sec: number) => round((sec * 1000) / fp);
    const rate = Number.isFinite(playbackRate) && playbackRate > 1e-6 ? playbackRate : 1;
    const sourceEndSec =
        !loop && !reversed ? sourceStartSec + Math.max(clipLenSec, 0) * rate : o.sourceEndSec;
    const startFrame = usize(frame(Math.max(sourceStartSec, 0)));
    const target = usize(Math.max(frame(clipLenSec), 1));
    const endFrame = Math.min(
        !loop && Math.abs(rate - 1) <= 1e-6 ? startFrame + target : usize(frame(sourceEndSec)),
        full.length,
    );
    /** Every output frame read from the whole curve, around `period` frames. */
    const wrapped = (period: number, anchorEnd: number) =>
        Array.from({ length: target }, (_, i) => {
            const consumed = round(i * rate);
            const at = reversed ? anchorEnd - 1 - consumed : frame(sourceStartSec) + consumed;
            return full[remEuclid(at, period)];
        });

    if (loop) {
        const total = o.mediaTotalSec;
        if (total !== null && Number.isFinite(total) && total > 0) {
            if (full.length === 0) return [];
            const period = Math.max(Math.min(usize(frame(total)), full.length), 1);
            return wrapped(period, frame(Math.min(sourceEndSec, total)));
        }
        // The window wraps around the end of a source of unknown length.
        if (startFrame >= endFrame) return full.length === 0 ? [] : wrapped(full.length, endFrame);
    } else if (sourceStartSec < 0 || sourceEndSec < 0 || frame(sourceEndSec) > full.length) {
        const frames = usize(Math.max(frame(Math.max(clipLenSec, 0)), 1));
        return assembleNonloopPitchFromWindow(full, fp, sourceStartSec, sourceEndSec, rate, frames);
    }
    if (startFrame >= endFrame) return [];
    const trimmed = Array.prototype.slice.call(full, startFrame, endFrame) as number[];
    if (loop && target > trimmed.length) {
        const last = trimmed.length - 1;
        return Array.from({ length: target }, (_, i) => {
            const at = Math.min(round((i * rate) % trimmed.length), last);
            return trimmed[reversed ? last - at : at];
        });
    }
    // At a rate of about 1 a rounding difference must not stretch the curve.
    const clamped = !loop && Math.abs(playbackRate - 1) <= 0.01 && target > trimmed.length;
    return resampleCurveLinear(trimmed, clamped ? trimmed.length : target);
}

/** The clip's visible part of `full`, in timeline order (also for a reversed clip). */
export function clipCurveFromSource(clip: Clip, full: Curve, framePeriodMs: number): number[] {
    const [sourceStartSec, sourceEndSec] = clipPitchTrimWindowSec(clip);
    const curve = trimAndResampleMidi(full, {
        framePeriodMs,
        sourceStartSec,
        sourceEndSec,
        playbackRate: pitchRate(clip.playback_rate),
        clipLenSec: Math.max(clip.length_sec, 0),
        loop: clip.loop_enabled,
        mediaTotalSec: clipSourceMediaDurationSec(clip),
        reversed: clip.reversed && clip.loop_enabled,
    });
    return clip.reversed && !clip.loop_enabled ? curve.reverse() : curve;
}

/** `ClipPitchDataPayload`: the reference pitch the UI draws under a clip. */
export interface ClipPitchData {
    clipId: string;
    curveStartSec: number;
    sourceWindowSec: [number, number];
    midiCurve: number[];
    framePeriodMs: number;
}

/** `build_clip_pitch_curve`; `null` while the source is not analysed. */
export function clipPitchData(
    clip: Clip,
    full: Curve | null,
    framePeriodMs: number,
): ClipPitchData | null {
    const notes = clipPitchSourceNotes(clip);
    if (notes === null && full === null) return null;
    return {
        clipId: clip.id,
        curveStartSec: Math.max(clip.start_sec, 0),
        sourceWindowSec: clipPlaybackWindowSec(clip),
        midiCurve:
            notes !== null
                ? notesCurve(clip, notes, Math.max(framePeriodMs, 0.1))
                : clipCurveFromSource(clip, full!, framePeriodMs),
        framePeriodMs,
    };
}

/** `clip_pitch_emit_key`: equal keys draw the same `clipPitchData`. */
export function clipPitchDataKey(clip: Clip): string {
    return JSON.stringify([
        clip.start_sec,
        clip.length_sec,
        clip.source_start_sec,
        clip.source_end_sec,
        clip.playback_rate,
        clip.reversed,
        clip.loop_enabled,
        clip.muted,
        clip.midi_fill_gaps,
        clip.source_path,
        clip.source_file_mtime,
        clip.active_take_id,
        clip.midi_note_data,
        clip.midi_take,
    ]);
}
