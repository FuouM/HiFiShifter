/**
 * Port of `midi_export.rs::export_pitch_to_midi`: the timeline's pitch curves as an SMF, one
 * track per request entry after a conductor track (tempo map, or the request's fallbacks).
 * Where a stored GAME analysis covers the curve its note boundaries are used, elsewhere the
 * curve is scanned (`pitchMidiExport/segmentation.ts`, `candidates.ts`). An audio
 * clip's analysed curve (`compute_clip_pitch_midi` + trim + reverse) is stage F, handed in as
 * `analyse`; without it, or when it fails, the entry falls back to the track's curve.
 */

import type { Clip, TimelineState } from "../serde/kernelSchema.gen.ts";
import { encodeTrack, smfBytes, tempoUsPerBeat, type Ev } from "./midiExport.ts";
import { clamp, f32 } from "./numeric.ts";
import { ScaleCursor, scaleSegments, transposeMidiByScaleSteps } from "./pitchExport.ts";
import { notesCurve, usize } from "./pitchCurve.ts";
import { emitNoteEvents } from "./pitchMidiExport/candidates.ts";
import {
    effectiveTimeSignatureAt,
    exportRegionWindow,
    regionTempoMap,
} from "./pitchMidiExport/region.ts";
import {
    prefersClipPitchSource,
    segmentTracks,
    type ExportWarning,
    type PitchCurveRead,
    type SegmentationMode,
} from "./pitchMidiExport/segmentation.ts";
import { clipPitchSourceNotes } from "./pitchReference.ts";
import { PROJECT_TICKS_PER_BEAT, TempoTickConverter } from "./tempoIntegration.ts";

/** `MidiExportTrackEntry`. */
export interface MidiExportTrackEntry {
    trackId: string;
    rootTrackId: string;
    name: string;
    startSec: number;
    endSec: number;
    clipId: string | null;
}

/** `MidiExportRequest` (without the output path). */
export interface MidiExportRequest {
    tracks: MidiExportTrackEntry[];
    bpm: number;
    beatsPerBar: number;
    baseScale: string;
    segmentationMode: SegmentationMode;
    /** Write the pitch curve, glides included, as pitch bend; off, the file has no bend at all. */
    exportSlidesAsPitchBend: boolean;
    /** Shift the export region to MIDI time 0, the Tempo Map with it. */
    moveExportRegionToStart: boolean;
}

/** What the export wrote (`export_pitch_to_midi`'s reply without path and time). */
export interface MidiExportSummary {
    noteCount: number;
    gameNoteCount: number;
    legacyNoteCount: number;
    gameWindowCount: number;
    fallbackRangeCount: number;
    warnings: ExportWarning[];
}

/** The running export as its caller sees it. */
export interface MidiExportRun {
    /** Checked between entries; `true` ends the export with `cancelled`. */
    cancelled(): boolean;
    progress(stage: "reading" | "encoding", completed: number, total: number): void;
}

/** An audio clip's pitch over its timeline span at `framePeriodMs` (stage F). */
export type ClipPitchAnalysis = (clip: Clip, framePeriodMs: number) => Promise<number[] | null>;

const CHILD_CENTS_PREFIX = "child_pitch_offset_cents@";
const CHILD_DEGREES_PREFIX = "child_pitch_offset_degrees@";
const EXPORT_FRAME_PERIOD_MS = 5;
const U28_MAX = 0x0fff_ffff;

const KEY_SIGNATURES: Record<string, [number, boolean]> = {
    C: [0, false], G: [1, false], D: [2, false], A: [3, false], E: [4, false], B: [5, false],
    "F#": [6, false], "C#": [7, false], F: [-1, false], Bb: [-2, false], Eb: [-3, false],
    Ab: [-4, false], Db: [-5, false], Gb: [-6, false], Cb: [-7, false],
    Am: [0, true], Em: [1, true], Bm: [2, true], "F#m": [3, true], "C#m": [4, true],
    "G#m": [5, true], "D#m": [6, true], "A#m": [7, true], Dm: [-1, true], Gm: [-2, true],
    Cm: [-3, true], Fm: [-4, true], Bbm: [-5, true], Ebm: [-6, true], Abm: [-7, true],
}; // prettier-ignore

/** `scale_to_key_signature`: (sharps or flats, minor); unknown keys are C major. */
export function scaleToKeySignature(baseScale: string): [number, boolean] {
    return Object.hasOwn(KEY_SIGNATURES, baseScale) ? KEY_SIGNATURES[baseScale] : [0, false];
}

const meta = (kind: number, data: number[]): Ev => ({ t: "meta", kind, data });
const tempo = (bpm: number) => {
    const us = tempoUsPerBeat(bpm);
    return meta(0x51, [(us >> 16) & 0xff, (us >> 8) & 0xff, us & 0xff]);
};
const timeSignature = (num: number, pow2: number) => meta(0x58, [clamp(num, 1, 32), pow2, 24, 8]);
const keySignature = ([sf, minor]: [number, boolean]) => meta(0x59, [sf & 0xff, minor ? 1 : 0]);
const trackName = (name: string) => meta(0x03, Array.from(new TextEncoder().encode(name)));
const END_OF_TRACK = meta(0x2f, []);

/** `denominator_to_midi_pow2`. */
function denominatorPow2(denominator: number): number {
    const pow = [1, 2, 4, 8, 16, 32].indexOf(denominator);
    return pow < 0 ? 2 : pow;
}

/** `make_conductor_track`: tempo, meter and key changes as meta events. */
function conductorTrack(
    tl: TimelineState,
    bpm: number,
    beatsPerBar: number,
    baseScale: string,
): [number, Ev][] {
    const converter = TempoTickConverter.forTimeline(tl, bpm);
    const events: [number, Ev][] = [[0, trackName("Conductor")]];
    let lastTick = 0;
    const push = (tick: number, ev: Ev) => {
        events.push([Math.min(Math.max(tick - lastTick, 0), U28_MAX), ev]);
        lastTick = tick;
    };
    const map = tl.tempo_map;
    if (map === null) {
        push(0, tempo(clamp(bpm, 10, 960)));
        push(0, timeSignature(beatsPerBar, 2));
        push(0, keySignature(scaleToKeySignature(baseScale)));
        events.push([0, END_OF_TRACK]);
        return events;
    }
    // `map[0]` on an empty map panics in Rust.
    if (map.length === 0) throw new Error("index out of bounds: the len is 0 but the index is 0");
    const first = map[0];
    let [prevNum, prevDen] = effectiveTimeSignatureAt(map, 0);
    push(0, tempo(first.bpm));
    push(0, timeSignature(prevNum, denominatorPow2(prevDen)));
    let prevScale: string | null = first.scale?.key ?? null;
    push(0, keySignature(scaleToKeySignature(prevScale ?? baseScale)));
    let prevBpm = first.bpm;
    for (let index = 1; index < map.length; index++) {
        const point = map[index];
        const tick = converter.secToTicks(point.position_sec);
        if (Math.abs(point.bpm - prevBpm) > 1e-9) {
            push(tick, tempo(point.bpm));
            prevBpm = point.bpm;
        }
        const [num, den] = effectiveTimeSignatureAt(map, index);
        if (num !== prevNum || den !== prevDen) {
            push(tick, timeSignature(num, denominatorPow2(den)));
            prevNum = num;
            prevDen = den;
        }
        const key = point.scale?.key ?? null;
        if (key !== prevScale) {
            if (key !== null) push(tick, keySignature(scaleToKeySignature(key)));
            prevScale = key;
        }
    }
    events.push([0, END_OF_TRACK]);
    return events;
}

/** `read_pitch_for_track`: the root's line over the entry (sub-tracks with their offsets). */
function readPitchForTrack(tl: TimelineState, entry: MidiExportTrackEntry): PitchCurveRead | null {
    const params = tl.params_by_root_track[entry.rootTrackId];
    if (params === undefined) return null;
    const fp = Math.max(params.frame_period_ms, 1e-6);
    const startFrame = usize(Math.floor((entry.startSec * 1000) / fp));
    const endFrame = usize(Math.ceil((entry.endSec * 1000) / fp));
    const frameCount = Math.max(endFrame - startFrame, 0);
    if (frameCount === 0) return null;
    const pitch: number[] = [];
    for (let i = 0; i < frameCount; i++) {
        const o = params.pitch_orig[startFrame + i] ?? 0;
        const e = params.pitch_edit[startFrame + i] ?? 0;
        pitch.push(e === 0 && o !== 0 ? o : e);
    }
    if (entry.trackId !== entry.rootTrackId) {
        const cents = params.extra_curves[`${CHILD_CENTS_PREFIX}${entry.trackId}`];
        const degrees = params.extra_curves[`${CHILD_DEGREES_PREFIX}${entry.trackId}`];
        const cursor = new ScaleCursor(scaleSegments(tl));
        for (let i = 0; i < frameCount; i++) {
            const frame = startFrame + i;
            const centsOffset = cents?.[frame] ?? 0;
            const degreeOffset = degrees?.[frame] ?? 0;
            if (Math.abs(centsOffset) > 1e-9 || Math.abs(degreeOffset) > 1e-9) {
                const v = pitch[i] + centsOffset / 100;
                const notes = cursor.notesAt((frame * fp) / 1000);
                pitch[i] = f32(transposeMidiByScaleSteps(v, degreeOffset, notes));
            }
        }
    }
    return {
        values: pitch,
        framePeriodMs: fp,
        originSec: (startFrame * fp) / 1000,
        basis: { t: "track" },
    };
}

/** `read_pitch_for_clip`: a pitch-reference clip's notes, else its analysed curve. */
async function readPitchForClip(
    tl: TimelineState,
    entry: MidiExportTrackEntry,
    analyse: ClipPitchAnalysis | undefined,
): Promise<PitchCurveRead | null> {
    const clip = tl.clips.find((c) => c.id === entry.clipId);
    if (clip === undefined) return null;
    const read = (values: number[], t: "clipNotes" | "clipAudio"): PitchCurveRead => ({
        values,
        framePeriodMs: EXPORT_FRAME_PERIOD_MS,
        originSec: entry.startSec,
        basis: { t, clipId: clip.id },
    });
    const notes = clipPitchSourceNotes(clip);
    if (notes !== null) return read(notesCurve(clip, notes, EXPORT_FRAME_PERIOD_MS), "clipNotes");
    const curve = analyse === undefined ? null : await analyse(clip, EXPORT_FRAME_PERIOD_MS);
    return curve === null ? null : read(curve, "clipAudio");
}

/** `read_pitch_for_export_with_basis`: the clip's curve where preferred, else the track's. */
async function readPitchForExport(
    tl: TimelineState,
    entry: MidiExportTrackEntry,
    analyse: ClipPitchAnalysis | undefined,
): Promise<PitchCurveRead | null> {
    const clip = prefersClipPitchSource(tl, entry)
        ? await readPitchForClip(tl, entry, analyse)
        : null;
    return clip ?? readPitchForTrack(tl, entry);
}

const anyPositive = (values: readonly number[]) => values.some((v) => v > 0);

const MELODIC_CHANNELS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15];

/**
 * `export_pitch_to_midi_with_cancel` without the file write: the SMF bytes and what they hold,
 * `cancelled`, or the `no_pitch_data` refusal when no entry (and no entry's root) has any pitch.
 */
export async function buildPitchMidi(
    timeline: TimelineState,
    request: MidiExportRequest,
    analyse?: ClipPitchAnalysis,
    run?: MidiExportRun,
): Promise<
    { ok: true; bytes: Uint8Array; summary: MidiExportSummary } | { ok: false; error: string }
> {
    const entries = request.tracks;
    const reads: (PitchCurveRead | null)[] = [];
    for (const [index, entry] of entries.entries()) {
        if (run?.cancelled()) return { ok: false, error: "cancelled" };
        run?.progress("reading", index, entries.length);
        reads.push(await readPitchForExport(timeline, entry, analyse));
    }
    if (run?.cancelled()) return { ok: false, error: "cancelled" };
    const { tracks, warnings } = segmentTracks(
        timeline,
        entries,
        reads,
        request.segmentationMode,
        request.exportSlidesAsPitchBend,
    );

    // Only this export's time base moves, and the Tempo Map with it.
    let tl = timeline;
    let shiftSec = 0;
    const region = request.moveExportRegionToStart ? exportRegionWindow(entries) : null;
    if (region !== null) {
        shiftSec = region[0];
        tl = {
            ...timeline,
            tempo_map: regionTempoMap(timeline, ...region, request.bpm, request.beatsPerBar),
        };
    }
    const converter = TempoTickConverter.forTimeline(tl, request.bpm);
    const midiTracks: number[][] = [
        encodeTrack(conductorTrack(tl, request.bpm, request.beatsPerBar, request.baseScale)),
    ];
    const sum = (count: (track: NonNullable<(typeof tracks)[number]>) => number) =>
        tracks.reduce((acc, track) => acc + (track === null ? 0 : count(track)), 0);
    for (const [idx, entry] of entries.entries()) {
        const track = tracks[idx];
        const events: [number, Ev][] = [[0, trackName(entry.name)]];
        if (track?.hasPitch)
            events.push(
                ...emitNoteEvents(
                    track.candidates,
                    track.framePeriodMs,
                    track.originSec - shiftSec,
                    MELODIC_CHANNELS[idx % MELODIC_CHANNELS.length],
                    converter,
                    request.exportSlidesAsPitchBend,
                ),
            );
        events.push([0, END_OF_TRACK]);
        midiTracks.push(encodeTrack(events));
    }
    if (!tracks.some((track) => track?.hasPitch)) {
        const allNoPitch = entries.every((entry) => {
            const p = tl.params_by_root_track[entry.rootTrackId];
            return p === undefined || (!anyPositive(p.pitch_edit) && !anyPositive(p.pitch_orig));
        });
        if (allNoPitch) return { ok: false, error: "no_pitch_data" };
    }
    run?.progress("encoding", 0, 0);
    return {
        ok: true,
        bytes: smfBytes(1, PROJECT_TICKS_PER_BEAT, midiTracks),
        summary: {
            noteCount: sum((t) => (t.hasPitch ? t.candidates.length : 0)),
            gameNoteCount: sum((t) => t.gameNotes),
            legacyNoteCount: sum((t) => t.legacyNotes),
            gameWindowCount: 0,
            fallbackRangeCount: sum((t) => t.fallbackRanges),
            warnings,
        },
    };
}
