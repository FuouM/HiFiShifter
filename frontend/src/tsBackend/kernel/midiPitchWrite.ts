/**
 * Port of the `midi_import.rs` helpers that write MIDI notes into a `pitch_edit` curve
 * (`clear_pitch_edit_range_for_notes`, `write_notes_to_pitch_edit`, `fill_gaps_in_pitch_edit`)
 * and of `MidiParseResult::summary`.
 */

import type { MidiNoteEvent } from "../serde/kernelSchema.gen.ts";
import type { MidiParseResult } from "./midiImport.ts";
import { fmax, fmin } from "./numeric.ts";

/** `((sec * 1000) / frame_period_ms).round() as usize`: saturating at 0 (and NaN). */
export function secToFrame(sec: number, framePeriodMs: number): number {
    const v = (sec * 1000.0) / framePeriodMs;
    return v > 0 ? Math.round(v) : 0;
}

/** The frames a note covers, or null when it is skipped (negative or non-finite times). */
function noteFrames(note: MidiNoteEvent, framePeriodMs: number, offsetSec: number) {
    const start = note.start_sec + offsetSec;
    const end = note.end_sec + offsetSec;
    if (start < 0 || !Number.isFinite(start) || !Number.isFinite(end)) return null;
    return [secToFrame(start, framePeriodMs), secToFrame(end, framePeriodMs)] as const;
}

/** `clear_pitch_edit_range_for_notes`: zeroes the span the notes will cover. */
export function clearPitchEditRangeForNotes(
    notes: readonly MidiNoteEvent[],
    framePeriodMs: number,
    pitchEdit: number[],
    offsetSec: number,
    len = pitchEdit.length,
): void {
    if (framePeriodMs <= 0 || !Number.isFinite(framePeriodMs) || notes.length === 0) return;
    let minFrame = Infinity;
    let maxFrame = 0;
    for (const note of notes) {
        const frames = noteFrames(note, framePeriodMs, offsetSec);
        if (frames === null) continue;
        const [sf, ef] = frames;
        if (sf < len) {
            minFrame = Math.min(minFrame, sf);
            maxFrame = Math.max(maxFrame, Math.min(ef, len));
        }
    }
    if (minFrame < maxFrame && maxFrame <= len)
        for (let frame = minFrame; frame < maxFrame; frame++) pitchEdit[frame] = 0;
}

/**
 * `write_notes_to_pitch_edit`: every frame of a note takes its number where it is higher or
 * the frame is unvoiced. Returns the frames written. `len` limits the writable prefix (the
 * Rust slice).
 */
export function writeNotesToPitchEdit(
    notes: readonly MidiNoteEvent[],
    framePeriodMs: number,
    pitchEdit: number[],
    offsetSec: number,
    len = pitchEdit.length,
): number {
    if (framePeriodMs <= 0 || !Number.isFinite(framePeriodMs)) return 0;
    let touched = 0;
    for (const note of notes) {
        const frames = noteFrames(note, framePeriodMs, offsetSec);
        if (frames === null || frames[0] >= len) continue;
        const end = Math.min(frames[1], len);
        for (let frame = frames[0]; frame < end; frame++) {
            const current = pitchEdit[frame];
            if (note.note > current || current <= 0) {
                pitchEdit[frame] = note.note;
                touched += 1;
            }
        }
    }
    return touched;
}

/**
 * `fill_gaps_in_pitch_edit` on `pitchEdit[from..to)`: unvoiced frames between the first and
 * last voiced one take the previous voiced value. Returns the frames filled.
 */
export function fillGapsInPitchEdit(pitchEdit: number[], from = 0, to = pitchEdit.length): number {
    let first = -1;
    let last = -1;
    for (let i = from; i < to; i++) {
        if (pitchEdit[i] > 0) {
            if (first < 0) first = i;
            last = i;
        }
    }
    if (first < 0 || first >= last) return 0;
    let filled = 0;
    let lastPitch = 0;
    for (let frame = first; frame <= last; frame++) {
        const current = pitchEdit[frame];
        if (current > 0) lastPitch = current;
        else if (lastPitch > 0) {
            pitchEdit[frame] = lastPitch;
            filled += 1;
        }
    }
    return filled;
}

/** `MidiFileSummary` (camelCase on the wire). */
export interface MidiFileSummary {
    contentStartSec: number;
    contentEndSec: number;
    durationSec: number;
    trackCount: number;
    noteCount: number;
    initialBpm: number;
}

/** `MidiParseResult::summary`: the span and size of the file placed as one clip. */
export function midiParseSummary(parsed: MidiParseResult): MidiFileSummary {
    let start = Infinity;
    let end = -Infinity;
    let noteCount = 0;
    let trackCount = 0;
    for (const track of parsed.track_notes) {
        if (track.length === 0) continue;
        trackCount += 1;
        for (const note of track) {
            noteCount += 1;
            start = fmin(start, note.start_sec);
            end = fmax(end, note.end_sec);
        }
    }
    if (noteCount === 0)
        return {
            contentStartSec: 0,
            contentEndSec: 0,
            durationSec: 0,
            trackCount: 0,
            noteCount: 0,
            initialBpm: parsed.initial_bpm,
        };
    return {
        contentStartSec: start,
        contentEndSec: end,
        durationSec: fmax(end - start, 0.1),
        trackCount,
        noteCount,
        initialBpm: parsed.initial_bpm,
    };
}
