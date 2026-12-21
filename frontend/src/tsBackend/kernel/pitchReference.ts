/**
 * Port of `state/clips/pitch_reference.rs` and the loop geometry it shares with
 * `state/model/clip_geometry.rs`: audio blocks converted to pitch-reference blocks from an
 * analysed pitch curve, and pitch-reference notes rewritten from the root's edited pitch line.
 *
 * Analysing a clip's pitch curve (`compute_clip_pitch_midi`) and re-assembling a root's
 * original pitch line from the analysis cache (`pitch_ledger::assemble`) are stage F; the
 * session passes the curves in and leaves the reassembly to a host hook.
 */

import type { Clip, MidiNoteEvent, TimelineState } from "../serde/kernelSchema.gen.ts";
import { activeTakeIndex, clipSourceMediaDurationSec, syncTakeFromFlat } from "./clip.ts";
import { clipFrameWindow } from "./frameGrid.ts";
import { clipHasPitchSource } from "./interchange/merge.ts";
import { ensureParamsForRoot } from "./linkedParams.ts";
import { flattenWith } from "./midiEdit.ts";
import { setClipPitchReferenceNotes } from "./midiClipImport.ts";
import { f32 } from "./numeric.ts";
import { remEuclid } from "./takes.ts";
import { resolveRootTrackId } from "./timeline.ts";

/** `default_frame_period_ms`: the frame period of the curves conversion expects. */
export const PITCH_REFERENCE_FRAME_PERIOD_MS = 5.0;

/** Rust `f64::round` (half away from zero). */
const round = (x: number) => Math.sign(x) * Math.round(Math.abs(x));

/** `(period D, forward anchor, reversed anchor end)`; `null` = non-loop. */
export type LoopCycle = [number, number, number] | null;

/** `clip_loop_period_sec`: the explicit loop period, else the media duration. */
export function clipLoopPeriodSec(clip: Clip): number | null {
    const p = clip.loop_period_sec;
    if (p !== null && Number.isFinite(p) && p > 1e-9) return p;
    return clipSourceMediaDurationSec(clip);
}

/** `clip_loop_cycle_span_sec`: the wrap period of note content under loop. */
export function clipLoopCycleSpanSec(clip: Clip): number | null {
    if (!clip.loop_enabled) return null;
    const span = clipLoopPeriodSec(clip) ?? Math.abs(clip.source_end_sec - clip.source_start_sec);
    return Number.isFinite(span) && span > 1e-9 ? span : null;
}

/** `midi_remap_context`: `(src_start, src_end, loop_cycle)` of the note write-back. */
export function midiRemapContext(clip: Clip): [number, number, LoopCycle] {
    const srcEnd = clip.source_end_sec > 0 ? clip.source_end_sec : clip.length_sec;
    let srcStart = clip.source_start_sec;
    if (!clip.loop_enabled && clip.reversed) {
        const r =
            Number.isFinite(clip.playback_rate) && clip.playback_rate > 1e-6
                ? clip.playback_rate
                : 1;
        srcStart = srcEnd - Math.max(clip.length_sec, 0) * r;
    }
    const d = clipSourceMediaDurationSec(clip);
    const mediaTotal = d !== null && d > 1e-9 ? d : null;
    const cycle = clipLoopCycleSpanSec(clip);
    const loopCycle: LoopCycle =
        cycle === null
            ? null
            : [
                  cycle,
                  clip.source_start_sec,
                  Math.max(
                      mediaTotal !== null
                          ? Math.min(clip.source_end_sec, mediaTotal)
                          : clip.source_end_sec,
                      0,
                  ),
              ];
    return [srcStart, srcEnd, loopCycle];
}

/** `LoopNotePlacement`: first start frame, occurrence length, repeat period (frames). */
export interface LoopNotePlacement {
    firstStartFrame: number;
    lenFrames: number;
    cycleFrames: number;
}

/** `LoopNotePlacement::write_ranges`: every occurrence inside `[0, totalFrames)`. */
export function writeRanges(p: LoopNotePlacement, totalFrames: number): [number, number][] {
    const cycle = Math.max(p.cycleFrames, 1);
    const first = p.firstStartFrame;
    const len = p.lenFrames;
    const lead = Math.max(first + len - cycle, 0);
    const from = lead > 0 ? -1 : 0;
    const to = totalFrames <= 0 ? 0 : Math.floor(totalFrames / cycle) + 1;
    const out: [number, number][] = [];
    for (let k = from; k <= to; k++) {
        const rawStart = k * cycle + first;
        const rawEnd = rawStart + len;
        if (rawEnd <= 0 || rawStart >= totalFrames) continue;
        const start = Math.max(rawStart, 0);
        const end = Math.min(rawEnd, totalFrames);
        if (end > start) out.push([start, end]);
    }
    return out;
}

/** `place_note_occurrence_frames`: `null` = loop off, degenerate period or empty note. */
export function placeNoteOccurrenceFrames(
    reversed: boolean,
    playbackRate: number,
    framePeriodMs: number,
    fwdAnchorSec: number,
    revAnchorEndSec: number,
    cycleSrcSec: number,
    noteStartSec: number,
    noteEndSec: number,
): LoopNotePlacement | null {
    if (!(Number.isFinite(cycleSrcSec) && cycleSrcSec > 1e-9)) return null;
    const lenSec = noteEndSec - noteStartSec;
    if (!(lenSec > 1e-9)) return null;
    const rate = Number.isFinite(playbackRate) && playbackRate > 1e-6 ? playbackRate : 1;
    const fp = Math.max(framePeriodMs, 0.1);
    const toFrames = (sourceSec: number) => Math.max(round(((sourceSec / rate) * 1000) / fp), 0);
    const u0 = reversed
        ? remEuclid(revAnchorEndSec - noteEndSec, cycleSrcSec)
        : remEuclid(noteStartSec - fwdAnchorSec, cycleSrcSec);
    const cycleFrames = toFrames(cycleSrcSec);
    if (cycleFrames === 0) return null;
    return { firstStartFrame: toFrames(u0), lenFrames: toFrames(lenSec), cycleFrames };
}

/** `split_range_into_periods`: `[start, end)` cut at the period boundaries, in phase coords. */
export function splitRangeIntoPeriods(
    start: number,
    end: number,
    modulus: number,
): [number, number][] {
    const segs: [number, number][] = [];
    if (!(end > start) || !(modulus > 1e-9) || !Number.isFinite(start) || !Number.isFinite(end))
        return segs;
    let cursor = start;
    let guard = 0;
    while (cursor < end - 1e-9 && guard < 1_000_000) {
        guard += 1;
        const phase = remEuclid(cursor, modulus);
        const distToBoundary = modulus - phase;
        const segEnd = Math.min(cursor + distToBoundary, end);
        if (segEnd - cursor > 1e-9) segs.push([phase, phase + (segEnd - cursor)]);
        cursor = segEnd;
        if (distToBoundary <= 1e-12) break;
    }
    return segs;
}

/** The rate as the note mappings sanitize it (non-finite or non-positive -> 1). */
const noteRate = (playbackRate: number) =>
    Number.isFinite(playbackRate) && playbackRate > 0 ? playbackRate : 1;

/** `build_fallback_pitch_from_midi`: the notes as a per-frame curve over the clip length. */
export function buildFallbackPitchFromMidi(
    lengthSec: number,
    fp: number,
    notes: readonly MidiNoteEvent[],
    playbackRate: number,
    reversed: boolean,
    srcStart: number,
    srcEnd: number,
    loopCycle: LoopCycle,
): number[] {
    const fpSec = fp / 1000;
    const totalFrames = Math.max(Math.ceil((Math.max(lengthSec, 0) * 1000) / fp), 1);
    const curve = new Array<number>(totalFrames).fill(0);
    const pr = noteRate(playbackRate);
    const srcTotal = srcEnd - srcStart;
    const write = (from: number, to: number, value: number) => {
        for (let f = from; f < to; f++) if (value > curve[f] || curve[f] <= 0) curve[f] = value;
    };
    for (const note of notes) {
        if (loopCycle !== null) {
            const [cycle, fwd, revEnd] = loopCycle;
            const placement = placeNoteOccurrenceFrames(
                reversed,
                playbackRate,
                fp,
                fwd,
                revEnd,
                cycle,
                note.start_sec,
                note.end_sec,
            );
            if (placement !== null) {
                for (const [s, e] of writeRanges(placement, totalFrames)) write(s, e, note.note);
                continue;
            }
        }
        const relStart = Math.max(note.start_sec - srcStart, 0);
        const relEnd = Math.min(note.end_sec - srcStart, srcTotal);
        if (relEnd <= relStart) continue;
        const [effStart, effEnd] = reversed
            ? [Math.max(srcTotal - relEnd, 0), Math.min(srcTotal - relStart, srcTotal)]
            : [relStart, relEnd];
        if (effEnd <= effStart) continue;
        const frameStart = Math.max(round(effStart / pr / fpSec), 0);
        const frameEnd = Math.min(Math.max(round(effEnd / pr / fpSec), 0), totalFrames);
        if (frameStart < frameEnd) write(frameStart, frameEnd, note.note);
    }
    return curve;
}

/** `remap_midi_note_times`: extraction-time notes to the source domain (rate, reverse, loop). */
export function remapMidiNoteTimes(
    notes: readonly MidiNoteEvent[],
    lengthSec: number,
    srcStart: number,
    srcEnd: number,
    playbackRate: number,
    reversed: boolean,
    loopCycle: LoopCycle,
): MidiNoteEvent[] {
    const out: MidiNoteEvent[] = [];
    const pr = noteRate(playbackRate);
    for (const note of notes) {
        const projStart = note.start_sec;
        const projEnd = note.end_sec;
        if (loopCycle !== null) {
            const [cycle, fwd, revEnd] = loopCycle;
            const segs = reversed
                ? splitRangeIntoPeriods(revEnd - projEnd * pr, revEnd - projStart * pr, cycle)
                : splitRangeIntoPeriods(projStart * pr + fwd, projEnd * pr + fwd, cycle);
            for (const [s, e] of segs) out.push({ ...note, start_sec: s, end_sec: e });
            continue;
        }
        const srcTotal = srcEnd - srcStart;
        let start: number;
        let end: number;
        if (reversed) {
            const effStart = (lengthSec - projEnd) * pr;
            const effEnd = (lengthSec - projStart) * pr;
            start = Math.max(srcTotal - effEnd, 0) + srcStart;
            end = Math.min(srcTotal - effStart, srcTotal) + srcStart;
        } else {
            start = projStart * pr + srcStart;
            end = projEnd * pr + srcStart;
        }
        out.push({ ...note, start_sec: start, end_sec: end });
    }
    return out;
}

/** `pitch_curve_to_midi_notes`: runs of (nearly) equal pitch as notes, unquantized. */
export function pitchCurveToMidiNotes(
    curve: readonly number[],
    framePeriodSec: number,
): MidiNoteEvent[] {
    if (curve.length === 0) return [];
    const event = (from: number, to: number, note: number): MidiNoteEvent => ({
        start_sec: from * framePeriodSec,
        end_sec: to * framePeriodSec,
        note,
        velocity: 100,
        channel: 0,
        muted: false,
        release_velocity: 0,
    });
    const notes: MidiNoteEvent[] = [];
    let segStart = 0;
    let current = curve[0];
    const step = f32(0.001);
    for (let i = 1; i < curve.length; i++) {
        if (Math.abs(f32(curve[i] - current)) > step) {
            notes.push(event(segStart, i, current));
            segStart = i;
            current = curve[i];
        }
    }
    notes.push(event(segStart, curve.length, current));
    return notes;
}

/** `Clip::pitch_source_notes`: the active take's derived line, else the legacy notes. */
export function clipPitchSourceNotes(clip: Clip): MidiNoteEvent[] | null {
    const take = clip.takes[activeTakeIndex(clip)];
    if (take !== undefined) {
        const own =
            take.midi_take !== null
                ? take.midi_take.pitch_source.enabled
                    ? flattenWith(take.midi_take, take.midi_take.pitch_source.options)
                    : null
                : take.midi_note_data === null
                  ? null
                  : structuredClone(take.midi_note_data);
        if (own !== null) return own;
    }
    return clip.midi_note_data === null ? null : structuredClone(clip.midi_note_data);
}

/** `pitch_reference_conversion_candidates`: audio blocks (not pitch references) under a root. */
export function pitchReferenceConversionCandidates(tl: TimelineState, clipIds: string[]): Clip[] {
    return clipIds
        .map((id) => tl.clips.find((c) => c.id === id))
        .filter(
            (c): c is Clip =>
                c !== undefined &&
                !clipHasPitchSource(c) &&
                resolveRootTrackId(tl, c.track_id) !== null,
        );
}

/**
 * `convert_clips_to_pitch_reference`: each candidate with a non-empty curve (MIDI per frame at
 * {@link PITCH_REFERENCE_FRAME_PERIOD_MS}) becomes a single-take pitch-reference block.
 */
export function convertClipsToPitchReference(
    tl: TimelineState,
    clipIds: string[],
    curves: ReadonlyMap<string, readonly number[]>,
): void {
    const fpSec = PITCH_REFERENCE_FRAME_PERIOD_MS / 1000;
    for (const clipId of clipIds) {
        const clip = tl.clips.find((c) => c.id === clipId);
        if (clip === undefined || clipHasPitchSource(clip)) continue;
        if (resolveRootTrackId(tl, clip.track_id) === null) continue;
        const curve = curves.get(clipId);
        if (curve === undefined || curve.length === 0) continue;
        const [srcStart, srcEnd, loopCycle] = midiRemapContext(clip);
        const notes = remapMidiNoteTimes(
            pitchCurveToMidiNotes(curve, fpSec),
            clip.length_sec,
            srcStart,
            srcEnd,
            clip.playback_rate,
            clip.reversed,
            loopCycle,
        );
        setClipPitchReferenceNotes(clip, notes, true);
        clip.source_path = null;
        clip.source_path_relative = null;
        clip.duration_sec = null;
        clip.duration_frames = null;
        clip.waveform_preview = null;
        clip.color = "cyan";
        clip.pitch_range = { min: 0, max: 127 };
        syncTakeFromFlat(clip);
        clip.takes = [];
        clip.active_take_id = null;
        syncTakeFromFlat(clip);
    }
}

/**
 * `update_pitch_reference_from_track_params` up to step 6: each pitch-reference clip's notes
 * rewritten from the root's `pitch_edit` in its window, unedited frames falling back to the
 * clip's own notes. Returns the affected roots (step 7, the original-line reassembly, is the
 * caller's).
 */
export function updatePitchReferenceFromTrackParams(
    tl: TimelineState,
    clipIds: string[],
): string[] {
    const fp = PITCH_REFERENCE_FRAME_PERIOD_MS;
    const infos = clipIds.flatMap((clipId) => {
        const clip = tl.clips.find((c) => c.id === clipId);
        if (clip === undefined) return [];
        const notes = clipPitchSourceNotes(clip);
        if (notes === null) return [];
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root === null) return [];
        const [srcStart, srcEnd, loopCycle] = midiRemapContext(clip);
        return [{ clip, root, notes, srcStart, srcEnd, loopCycle }];
    });
    for (const { clip, root, notes, srcStart, srcEnd, loopCycle } of infos) {
        const lengthSec = clip.length_sec;
        const fallback = buildFallbackPitchFromMidi(
            lengthSec,
            fp,
            notes,
            clip.playback_rate,
            clip.reversed,
            srcStart,
            srcEnd,
            loopCycle,
        );
        const entry = ensureParamsForRoot(tl, root);
        const [startFrame, endFrame] = clipFrameWindow(clip.start_sec, lengthSec, fp);
        // `slice::get(range)`: nothing when the window runs past the line.
        if (startFrame > endFrame || endFrame > entry.pitch_edit.length) continue;
        const extracted = entry.pitch_edit.slice(startFrame, endFrame);
        if (extracted.length === 0) continue;
        const merged = extracted.map((e, i) => (e > 0 ? e : (fallback[i] ?? 0)));
        const remapped = remapMidiNoteTimes(
            pitchCurveToMidiNotes(merged, fp / 1000),
            lengthSec,
            srcStart,
            srcEnd,
            clip.playback_rate,
            clip.reversed,
            loopCycle,
        );
        const minNote = remapped.reduce((m, n) => Math.min(m, n.note), 127);
        const maxNote = remapped.reduce((m, n) => Math.max(m, n.note), 0);
        const range = {
            min: Math.max(f32(minNote - 2), 0),
            max: Math.min(f32(maxNote + 2), 127),
        };
        // Set before too: a clip without takes materializes its take from the projection.
        clip.pitch_range = { ...range };
        setClipPitchReferenceNotes(clip, remapped, true);
        clip.pitch_range = range;
    }
    return [...new Set(infos.map((i) => i.root))];
}
