/**
 * Port of the export side of `pitch_editing.rs` and `TimelineState::scale_segments`: the
 * per-frame pitch offsets a clip carries into REAPER (`pitch_edit - pitch_orig`, with the
 * child-track degree / cent offsets applied to the edited pitch), and their unvoiced filling.
 */

import type { Clip, TimelineState, TrackParamsState } from "../serde/kernelSchema.gen.ts";
import { clipFrameWindow } from "./frameGrid.ts";
import { f32, fmax } from "./numeric.ts";
import {
    fillUnvoicedOffsets,
    unvoicedFillPolicy,
    type UnvoicedFill,
    type UnvoicedFillPolicy,
} from "./pitchBridge.ts";
import { scaleNotesForKey } from "./scale.ts";
import { resolveRootTrackId } from "./timeline.ts";

// ── scale ────────────────────────────────────────────────────────────────────────────────

/** `scale_segments`: effective scale per segment as (start sec, pitch classes), ascending. */
export function scaleSegments(tl: TimelineState): [number, number[]][] {
    const points = tl.tempo_map;
    if (points === null) return [[0.0, tl.project_scale_notes.slice()]];
    const segments: [number, number[]][] = [];
    let current: number[] | null = null;
    let lastSec = 0.0;
    for (const point of points) {
        const sec = fmax(point.position_sec, lastSec);
        if (sec > lastSec + 1e-9)
            segments.push([lastSec, (current ?? tl.project_scale_notes).slice()]);
        lastSec = sec;
        const scale = point.scale;
        if (scale !== null) {
            if (scale.key !== null) {
                const notes = scaleNotesForKey(scale.key);
                if (notes !== null) current = notes;
            }
            if (scale.notes !== null) {
                const normalized = [...new Set(scale.notes.map((v) => v % 12))].sort(
                    (a, b) => a - b,
                );
                if (normalized.length > 0) current = normalized;
            }
        }
    }
    const notes = (current ?? tl.project_scale_notes).slice();
    const tail = segments[segments.length - 1];
    if (tail === undefined || tail[0] < lastSec) segments.push([lastSec, notes]);
    return segments;
}

/** `ScaleSegmentsCursor`: scale lookups for increasing times. */
export class ScaleCursor {
    private index = 0;
    private readonly segments: [number, number[]][];
    constructor(segments: [number, number[]][]) {
        this.segments = segments;
    }
    notesAt(sec: number): number[] {
        while (
            this.index + 1 < this.segments.length &&
            this.segments[this.index + 1][0] <= sec + 1e-9
        )
            this.index++;
        return this.segments[this.index]?.[1] ?? [];
    }
}

const DEFAULT_OFFSETS = [0, 2, 4, 5, 7, 9, 11];

/** `ordered_scale_semitone_offsets`: pitch classes as rising semitones from the lowest. */
export function orderedScaleSemitoneOffsets(scaleNotes: readonly number[]): number[] {
    if (scaleNotes.length === 0) return DEFAULT_OFFSETS.slice();
    const normalized = [...new Set(scaleNotes.map((v) => v % 12))].sort((a, b) => a - b);
    if (normalized.length === 0) return DEFAULT_OFFSETS.slice();
    const out: number[] = [];
    let prev = -Infinity;
    for (let value of normalized) {
        while (value <= prev) value += 12;
        out.push(value);
        prev = value;
    }
    return out;
}

const divEuclid = (a: number, b: number) => {
    const q = Math.trunc(a / b);
    return a % b < 0 ? (b > 0 ? q - 1 : q + 1) : q;
};
const remEuclid = (a: number, b: number) => {
    const r = a % b;
    return r < 0 ? r + Math.abs(b) : r;
};

/** `scale_degree_to_midi_integer`. */
export function scaleDegreeToMidiInteger(absDegree: number, offsets: readonly number[]): number {
    const count = offsets.length;
    if (count <= 0) return 0.0;
    return divEuclid(absDegree, count) * 12 + offsets[remEuclid(absDegree, count)];
}

/** `scale_degree_to_midi`: fractional degrees interpolate between neighbours. */
export function scaleDegreeToMidi(absDegree: number, offsets: readonly number[]): number {
    if (!Number.isFinite(absDegree)) return 0.0;
    const lowerDegree = Math.floor(absDegree);
    const frac = absDegree - lowerDegree;
    const lower = scaleDegreeToMidiInteger(lowerDegree, offsets);
    if (frac <= 1e-9) return lower;
    const upper = scaleDegreeToMidiInteger(lowerDegree + 1, offsets);
    return lower + (upper - lower) * frac;
}

/** `transpose_midi_by_scale_steps`: moves a pitch by scale degrees, keeping its position. */
export function transposeMidiByScaleSteps(
    midi: number,
    degreeSteps: number,
    scaleNotes: readonly number[],
): number {
    if (!Number.isFinite(midi) || Math.abs(degreeSteps) <= 1e-9) return midi;
    const offsets = orderedScaleSemitoneOffsets(scaleNotes);
    const count = offsets.length;
    const baseOct = Math.floor(midi / 12.0);
    let lower: [number, number] | null = null;
    let upper: [number, number] | null = null;
    for (let oct = baseOct - 3; oct <= baseOct + 3; oct++) {
        offsets.forEach((offset, idx) => {
            const candidate = oct * 12 + offset;
            const absDegree = oct * count + idx;
            if (candidate <= midi && (lower === null || candidate > lower[1]))
                lower = [absDegree, candidate];
            if (candidate >= midi && (upper === null || candidate < upper[1]))
                upper = [absDegree, candidate];
        });
    }
    const [lowerDegree, lowerMidi]: [number, number] = lower ?? [0, midi];
    const [upperDegree, upperMidi]: [number, number] = upper ?? [lowerDegree, lowerMidi];
    const span = upperMidi - lowerMidi;
    const ratio =
        Math.abs(span) <= 1e-9 ? 0.0 : Math.min(Math.max((midi - lowerMidi) / span, 0), 1);
    const targetLower = scaleDegreeToMidi(lowerDegree + degreeSteps, offsets);
    const targetUpper = scaleDegreeToMidi(upperDegree + degreeSteps, offsets);
    return targetLower + (targetUpper - targetLower) * ratio;
}

// ── child-track pitch offsets ────────────────────────────────────────────────────────────

const CENTS_PREFIX = "child_pitch_offset_cents@";
const DEGREES_PREFIX = "child_pitch_offset_degrees@";

interface ChildLayer {
    cents: number;
    degreeSteps: number;
    centsCurve: number[] | null;
    degreeStepsCurve: number[] | null;
}

/** `curve_differs_from_default_in_range` with the default tolerance (1e-3, in f32). */
function curveDiffersFromDefault(
    curve: number[] | null,
    framePeriodMs: number,
    startSec: number,
    endSec: number,
    defaultValue: number,
): boolean {
    if (curve === null || curve.length === 0) return false;
    const tolerance = f32(1e-3);
    const fp = fmax(framePeriodMs, 0.1);
    const startIdx = usizeFrom(Math.floor((fmax(startSec, 0) * 1000.0) / fp));
    const endIdx = usizeFrom(Math.ceil((fmax(endSec, startSec) * 1000.0) / fp));
    const lo = Math.min(startIdx, curve.length);
    const hi = Math.min(endIdx, curve.length);
    for (let i = lo; i < hi; i++)
        if (Math.abs(f32(curve[i] - defaultValue)) >= tolerance) return true;
    return false;
}

/** `f64 as usize`: saturating, NaN -> 0. */
function usizeFrom(v: number): number {
    if (Number.isNaN(v) || v <= 0) return 0;
    return Math.min(v, Number.MAX_SAFE_INTEGER);
}

/** `active_child_pitch_offset_config`: the layers from the root's child down to the clip's track. */
function activeChildPitchOffsetConfig(tl: TimelineState, clipTrackId: string): ChildLayer[] | null {
    const track = tl.tracks.find((t) => t.id === clipTrackId);
    if (track === undefined || track.parent_id === null) return null;
    const rootId = resolveRootTrackId(tl, clipTrackId);
    if (rootId === null) return null;
    const entry = tl.params_by_root_track[rootId] as TrackParamsState | undefined;

    const lineage: string[] = [];
    let cursor: string | null = clipTrackId;
    let safety = 0;
    while (cursor !== null) {
        const id: string = cursor;
        const node = tl.tracks.find((t) => t.id === id);
        if (node === undefined || node.parent_id === null) break;
        lineage.push(id);
        cursor = node.parent_id;
        safety++;
        if (safety > tl.tracks.length + 2) break;
    }
    if (lineage.length === 0) return null;
    lineage.reverse();

    const framePeriodMs = entry?.frame_period_ms ?? 5.0;
    let hasEffective = false;
    const layers: ChildLayer[] = [];
    for (const id of lineage) {
        const centsCurve = entry?.extra_curves[`${CENTS_PREFIX}${id}`] ?? null;
        const degreeStepsCurve = entry?.extra_curves[`${DEGREES_PREFIX}${id}`] ?? null;
        hasEffective =
            hasEffective ||
            curveDiffersFromDefault(centsCurve, framePeriodMs, 0.0, Number.MAX_VALUE, 0) ||
            curveDiffersFromDefault(degreeStepsCurve, framePeriodMs, 0.0, Number.MAX_VALUE, 0);
        layers.push({ cents: 0.0, degreeSteps: 0.0, centsCurve, degreeStepsCurve });
    }
    return hasEffective ? layers : null;
}

function sampleLayer(curve: number[] | null, frameIdx: number, fallback: number): number {
    const v = curve?.[frameIdx];
    return v !== undefined && Number.isFinite(v) ? v : fallback;
}

/** `apply_child_pitch_offset_to_midi`. */
function applyChildPitchOffset(
    midi: number,
    layers: readonly ChildLayer[],
    frameIdx: number,
    scaleNotes: readonly number[],
): number {
    if (!(Number.isFinite(midi) && midi > 0.0)) return 0.0;
    let current = midi;
    for (const layer of layers) {
        const steps = sampleLayer(layer.degreeStepsCurve, frameIdx, layer.degreeSteps);
        const cents = sampleLayer(layer.centsCurve, frameIdx, layer.cents);
        if (Math.abs(steps) > 1e-9) current = transposeMidiByScaleSteps(current, steps, scaleNotes);
        if (Math.abs(cents) > 1e-9) current += cents / 100.0;
        if (!(Number.isFinite(current) && current > 0.0)) return 0.0;
    }
    return current;
}

// ── export offsets ───────────────────────────────────────────────────────────────────────

export interface ExportPitchOffsetFrames {
    /** Per-frame semitone offsets (f32); 0 = no pitch correction. */
    offsets: number[];
    /** Frames with a pitch on at least one side. */
    voiced: boolean[];
}

/** `clip_export_frame_range`: the root entry and the clip's frame window. */
function clipExportFrameRange(
    tl: TimelineState,
    clip: Clip,
): [TrackParamsState, number, number] | null {
    const rootId = resolveRootTrackId(tl, clip.track_id);
    if (rootId === null) return null;
    const entry = tl.params_by_root_track[rootId] as TrackParamsState | undefined;
    if (entry === undefined) return null;
    const [start, end] = clipFrameWindow(
        clip.start_sec,
        clip.length_sec,
        fmax(entry.frame_period_ms, 0.1),
    );
    return [entry, start, end];
}

/** `compute_clip_export_pitch_offsets`. */
export function computeClipExportPitchOffsets(
    tl: TimelineState,
    clip: Clip,
): ExportPitchOffsetFrames | null {
    const range = clipExportFrameRange(tl, clip);
    if (range === null) return null;
    const [entry, startFrame, endFrame] = range;
    const framePeriodMs = fmax(entry.frame_period_ms, 0.1);
    const offsets: number[] = [];
    const voiced: boolean[] = [];

    if (entry.pitch_orig.length === 0) {
        const pending = entry.pending_pitch_offset;
        if (pending === null || pending === undefined) return null;
        for (let i = startFrame; i < endFrame; i++) {
            const v = pending[i];
            offsets.push(v !== undefined && Number.isFinite(v) ? v : 0.0);
            voiced.push(true);
        }
        return { offsets, voiced };
    }

    const childCfg = activeChildPitchOffsetConfig(tl, clip.track_id);
    const cursor = new ScaleCursor(scaleSegments(tl));
    for (let frameIdx = startFrame; frameIdx < endFrame; frameIdx++) {
        const orig = entry.pitch_orig[frameIdx] ?? 0.0;
        const editRaw = entry.pitch_edit[frameIdx] ?? 0.0;
        const origDefined = Number.isFinite(orig) && orig > 0.0;
        const editDefined = Number.isFinite(editRaw) && editRaw > 0.0;
        voiced.push(origDefined || editDefined);
        if (!origDefined || !editDefined) {
            offsets.push(0.0);
            continue;
        }
        const tSec = (frameIdx * framePeriodMs) / 1000.0;
        const effective =
            childCfg === null
                ? editRaw
                : applyChildPitchOffset(editRaw, childCfg, frameIdx, cursor.notesAt(tSec));
        if (!Number.isFinite(effective) || effective <= 0.0) {
            offsets.push(0.0);
            continue;
        }
        offsets.push(f32(effective - orig));
    }
    return { offsets, voiced };
}

/** `take_pitch_fill_policy` (the configured fill mode; no environment overrides). */
export function takePitchFillPolicy(fill: UnvoicedFill, framePeriodMs: number): UnvoicedFillPolicy {
    return unvoicedFillPolicy(fill, framePeriodMs);
}

/** `compute_clip_take_pitch_offsets`: export offsets with unvoiced frames filled. */
export function computeClipTakePitchOffsets(
    tl: TimelineState,
    clip: Clip,
    policy: UnvoicedFillPolicy,
): number[] | null {
    const frames = computeClipExportPitchOffsets(tl, clip);
    if (frames === null) return null;
    const range = clipExportFrameRange(tl, clip);
    if (range === null) return null;
    const [entry, startFrame, endFrame] = range;
    const count = endFrame - startFrame;
    // A partial `dyn_orig` counts as unknown (never padded with 0).
    const slice =
        endFrame <= entry.dyn_orig.length ? entry.dyn_orig.slice(startFrame, endFrame) : [];
    const energy = slice.length > 0 && slice.length === count ? slice : null;
    return fillUnvoicedOffsets(frames.offsets, frames.voiced, energy, policy);
}
