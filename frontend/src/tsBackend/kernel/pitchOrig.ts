/**
 * Port of the original pitch line of a root track (`pitch_analysis/{mod,analysis,schedule}.rs`,
 * `editor/pitch_ledger.rs` and the gates of `pitch_editing.rs`): whether it is needed, whether
 * it is up to date, and its assembly from the analysed curves of the clips' sources. Who
 * analyses them is `dsp/pitchAnalysis.ts`.
 */

import type {
    Clip,
    PitchAnalysisAlgo,
    TimelineState,
    Track,
    TrackParamsState,
} from "../serde/kernelSchema.gen.ts";
import { blake3Hex } from "./blake3.ts";
import { clipSourceMediaDurationSec, synthesizeContentIdentity } from "./clip.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "./defaults.ts";
import { clipFrameWindow } from "./frameGrid.ts";
import { clipHasPitchSource } from "./interchange/merge.ts";
import { curveWindowFramesForRoot, ensureParamsForRoot } from "./linkedParams.ts";
import { compareCodePoints, fmax, roundHalfAway, totalCmp } from "./numeric.ts";
import {
    clipLayoutIdentity,
    HashInput,
    pitchSourceProjection,
    quantizeI64,
    quantizeU32,
    rootPitchLayoutKey,
} from "./paramFrames.ts";
import {
    assembleNonloopPitchFromWindow,
    clipCurveFromSource,
    clipPitchTrimWindowSec,
    pitchRate,
    placeInLoop,
    type Curve,
} from "./pitchCurve.ts";
import { clipPitchSourceNotes, writeRanges } from "./pitchReference.ts";
import { resolveRootTrackId } from "./timeline.ts";

/** What the machine and the settings add to the decisions. */
export interface PitchEnv {
    /** `fcpe_onnx::is_available`. */
    fcpe: boolean;
    /** `world_vocoder` / `nsf_hifigan_onnx::is_available`. */
    engine(engine: "world" | "nsf_hifigan"): boolean;
    /** `time_stretch::should_use_hifigan_mel_stretch`. */
    melStretch: boolean;
}

/** The analysed pitch of a clip's whole source, or `null` while there is none. */
export type SourcePitch = (clip: Clip) => Curve | null;

const fp = DEFAULT_FRAME_PERIOD_MS;

// ── Whether a clip is rendered with another pitch ────────────────────────────────────────

/** `PitchEditAlgorithm::from_track_algo` without vslib; `null` = bypass. */
function editEngine(algo: PitchAnalysisAlgo): "world" | "nsf_hifigan" | null {
    if (algo === "NsfHifiganOnnx" || algo === "Unknown") return "nsf_hifigan";
    return algo === "WorldDll" ? "world" : null;
}

/** `curve_differs_from_default_in_range_with_tolerance` for the default 0. */
function curveIsActive(
    curve: readonly number[] | undefined,
    startSec: number,
    endSec: number,
    tolerance = 1e-3,
): boolean {
    if (curve === undefined) return false;
    const from = Math.floor((fmax(startSec, 0) * 1000) / fp);
    const to = Math.min(Math.ceil((fmax(endSec, startSec) * 1000) / fp), curve.length);
    // Compared as f32, like the curve.
    const least = Math.fround(tolerance);
    for (let i = from; i < to; i++) if (Math.abs(curve[i]) >= least) return true;
    return false;
}

/** `active_child_pitch_offset_config` / `active_child_formant_offset_config` `.is_some()`. */
function hasChildOffset(tl: TimelineState, trackId: string, root: Track, formant: boolean) {
    if (formant && editEngine(root.pitch_analysis_algo) !== "nsf_hifigan") return false;
    const curves = tl.params_by_root_track[root.id]?.extra_curves;
    if (curves === undefined) return false;
    const names = formant
        ? ["child_formant_offset_cents@"]
        : ["child_pitch_offset_cents@", "child_pitch_offset_degrees@"];
    let track = tl.tracks.find((t) => t.id === trackId);
    for (let depth = 0; track !== undefined && depth <= tl.tracks.length + 2; depth++) {
        const { id, parent_id } = track;
        if (parent_id === null) return false;
        const active = (name: string) =>
            curveIsActive(curves[name + id], 0, Infinity, formant ? 0.5 : 1e-3);
        if (names.some(active)) return true;
        track = tl.tracks.find((t) => t.id === parent_id);
    }
    return false;
}

/** `hifigan_effect_flags(..).any()`: breath, tension, formant or growl on a Compose track. */
function hasHifiganEffect(track: Track, entry: TrackParamsState, clip: Clip): boolean {
    if (!track.compose_enabled) return false;
    const start = clip.start_sec;
    const active = (name: string, tolerance?: number) =>
        curveIsActive(
            clip.extra_curves?.[name] ?? entry.extra_curves[name],
            start,
            start + fmax(clip.length_sec, 0),
            tolerance,
        );
    // Breath separation, which tension and growl need as well.
    const breath = ((clip.extra_params ?? entry.extra_params).breath_enabled ?? 0) >= 0.5;
    return breath || active("formant_shift_cents", 0.5);
}

/** `any_user_edit_in_range`: sampled every 20 ms in a long range, and at its last frame. */
function hasUserEdit(pitchEdit: readonly number[], startSec: number, endSec: number): boolean {
    const start = Math.floor((fmax(startSec, 0) * 1000) / fp);
    const end = Math.min(Math.ceil((fmax(endSec, startSec) * 1000) / fp), pitchEdit.length);
    if (start >= end) return false;
    const stride = end - start <= 256 ? 1 : Math.max(Math.round(20 / fp), 1);
    const edited = (v: number) => Number.isFinite(v) && v > 0;
    for (let i = start; i < end; i += stride) if (edited(pitchEdit[i])) return true;
    return edited(pitchEdit[end - 1]);
}

/** `does_clip_need_processor_render` at the clip's own position. */
export function clipNeedsProcessorRender(tl: TimelineState, clip: Clip, env: PitchEnv): boolean {
    const root = resolveRootTrackId(tl, clip.track_id);
    const track = tl.tracks.find((t) => t.id === root);
    if (root === null || track === undefined) return false;
    const entry = tl.params_by_root_track[root];
    const engine = editEngine(track.pitch_analysis_algo);
    if (entry === undefined || engine === null) return false;
    const hifigan = engine === "nsf_hifigan";
    const effect = hifigan && hasHifiganEffect(track, entry, clip);
    const childFormant = hasChildOffset(tl, clip.track_id, track, true);
    const processing = effect || (hifigan && childFormant);
    const adjusted = entry.has_pitch_adjustment_active;
    const edited = entry.pitch_edit_user_modified;
    if (!track.compose_enabled && !adjusted && !edited && !processing) return false;
    if (!env.engine(engine) && !edited && !processing) return false;
    const stretches =
        hifigan &&
        (track.compose_enabled || adjusted) &&
        env.melStretch &&
        Math.abs(fmax(clip.playback_rate, 1e-6) - 1) > 1e-6;
    if (processing || stretches || hasChildOffset(tl, clip.track_id, track, false)) return true;
    if (!edited && !adjusted) return false;
    return hasUserEdit(entry.pitch_edit, clip.start_sec, clip.start_sec + fmax(clip.length_sec, 0));
}

/** `clip_is_analysis_candidate`, without the dyn baseline (not ported yet). */
export function clipIsAnalysisCandidate(tl: TimelineState, clip: Clip, env: PitchEnv): boolean {
    if (!env.fcpe) return false;
    const root = resolveRootTrackId(tl, clip.track_id);
    const compose = tl.tracks.find((t) => t.id === root)?.compose_enabled ?? false;
    return compose || clipNeedsProcessorRender(tl, clip, env);
}

/** `assembly_gate_open`: whether the root may need an original line. */
function assemblyGateOpen(tl: TimelineState, root: string, env: PitchEnv): boolean {
    const track = tl.tracks.find((t) => t.id === root);
    if (track?.pitch_analysis_algo === "None") return false;
    if (track?.compose_enabled) return true;
    const clips = tl.clips.filter((c) => resolveRootTrackId(tl, c.track_id) === root);
    return (
        clips.some((c) => !c.muted && clipHasPitchSource(c)) ||
        clips.some((c) => clipNeedsProcessorRender(tl, c, env))
    );
}

// ── Keys ─────────────────────────────────────────────────────────────────────────────────

/** `Clip::resolved_content_identity`, as its token. */
const contentToken = (clip: Clip): string | null =>
    (clip.content_identity ?? synthesizeContentIdentity(clip))?.token ?? null;

/**
 * `clip_pitch_cache_key`: clips with the same source share it. The generation in it counts the
 * new versions of content an ARA host announces, so it is 0 here.
 */
export function clipPitchCacheKey(clip: Clip, framePeriodMs = fp): string | null {
    const token = contentToken(clip);
    if (token === null || !(Number.isFinite(clip.length_sec) && clip.length_sec > 0)) return null;
    const period = quantizeU32(fmax(framePeriodMs, 0.1), 1000);
    return `clip_pitch_v6|${token}|${"0".repeat(16)}|${period}`;
}

const ALGO_IDS: Record<PitchAnalysisAlgo, string> = {
    WorldDll: "world_dll",
    NsfHifiganOnnx: "nsf_hifigan_onnx",
    VocalShifterVslib: "vslib",
    None: "none",
    // `effective()`.
    Unknown: "nsf_hifigan_onnx",
};

/** `build_root_pitch_key`: what the line is made of, not where the clips are. */
export function rootPitchKey(tl: TimelineState, root: string, env: PitchEnv): string {
    const hash = new HashInput();
    hash.text("pitch_orig_v3_content");
    hash.u32(quantizeU32(fp, 1000));
    const track = tl.tracks.find((t) => t.id === root);
    const algo = track?.pitch_analysis_algo ?? "NsfHifiganOnnx";
    hash.flag(track?.compose_enabled ?? false);
    hash.text(ALGO_IDS[algo]);
    if (editEngine(algo) !== null) hash.flag(env.fcpe);
    const token = (c: Clip) => contentToken(c) ?? c.source_path ?? "";
    const clips = pitchSourceProjection(tl, root).sort(
        (a, b) =>
            compareCodePoints(token(a), token(b)) ||
            totalCmp(a.source_start_sec, b.source_start_sec) ||
            totalCmp(a.source_end_sec, b.source_end_sec) ||
            compareCodePoints(clipLayoutIdentity(a.id), clipLayoutIdentity(b.id)),
    );
    for (const clip of clips) {
        hash.i64(quantizeI64(clip.source_start_sec, 1000));
        hash.u32(quantizeU32(clip.source_end_sec, 1000));
        hash.flag(clip.loop_enabled);
        hash.flag(clip.reversed);
        for (const note of clipPitchSourceNotes(clip) ?? []) {
            hash.u32(quantizeU32(note.start_sec, 1000));
            hash.u32(quantizeU32(note.end_sec, 1000));
            hash.i64(quantizeI64(note.note, 10000));
            hash.bytes([note.velocity, note.channel]);
        }
        const identity = contentToken(clip);
        if (identity !== null) {
            hash.text("(identity)");
            hash.text(identity);
            hash.u64(0n);
        } else if (clip.content_id !== null) {
            hash.text("(content)");
        } else if (clip.source_path !== null) {
            // An empty path: no file, so no signature.
            hash.u64(0n);
            hash.u64(0n);
            hash.u64(clip.source_file_fingerprint ?? 0n);
        } else {
            hash.text("(no_source)");
        }
    }
    return blake3Hex(hash.done());
}

// ── Assembly ─────────────────────────────────────────────────────────────────────────────

export interface PitchAssembly {
    curve: number[];
    /** Whether every clip had its pitch; without it the curve must not be shown. */
    complete: boolean;
    /** Whether an unmuted clip is a pitch reference. */
    hasPitchAdjustment: boolean;
}

/** `assemble_pitch_orig_from_cache`: upper tracks and later clips cover the others. */
export function assemblePitchOrig(
    tl: TimelineState,
    root: string,
    sourcePitch: SourcePitch,
): PitchAssembly {
    const clips = pitchSourceProjection(tl, root);
    const out = new Array<number>(curveWindowFramesForRoot(tl, root, fp)).fill(0);
    let complete = true;
    const lowestTrackFirst = [...tl.tracks].reverse();
    for (const track of lowestTrackFirst)
        for (const clip of clips.filter((c) => c.track_id === track.id)) {
            if (clipPitchSourceNotes(clip) !== null) {
                writeNotes(clip, out);
                continue;
            }
            const full = sourcePitch(clip);
            if (full === null) complete = false;
            else writeSourcePitch(clip, full, out);
        }
    return { curve: out, complete, hasPitchAdjustment: clips.some(clipHasPitchSource) };
}

function writeNotes(clip: Clip, out: number[]): void {
    const [clipStart, clipEnd] = clipFrameWindow(
        fmax(clip.start_sec, 0),
        fmax(clip.length_sec, 0),
        fp,
    );
    const rate = pitchRate(clip.playback_rate);
    const srcEnd = clip.source_end_sec > 0 ? clip.source_end_sec : fmax(clip.length_sec, 0);
    const srcStart =
        !clip.loop_enabled && clip.reversed
            ? srcEnd - fmax(clip.length_sec, 0) * rate
            : clip.source_start_sec;
    const total = srcEnd - srcStart;
    const visible = Math.min(clipEnd - clipStart, Math.max(out.length - clipStart, 0));
    const ranges: [number, number, number][] = [];
    const write = (from: number, to: number, value: number) => {
        for (let f = from; f < to; f++) if (value > out[f] || out[f] <= 0) out[f] = value;
        ranges.push([from, to, value]);
    };
    const frame = (sec: number) => Math.max(roundHalfAway(((sec / rate) * 1000) / fp), 0);
    for (const note of clipPitchSourceNotes(clip) ?? []) {
        const placement = placeInLoop(clip, note, fp);
        if (placement !== null) {
            for (const [from, to] of writeRanges(placement, visible))
                write(clipStart + from, clipStart + to, note.note);
            continue;
        }
        if (note.end_sec <= srcStart || note.start_sec >= srcEnd) continue;
        const relStart = fmax(note.start_sec - srcStart, 0);
        const relEnd = Math.min(note.end_sec - srcStart, total);
        if (relEnd <= relStart) continue;
        const [start, end] = clip.reversed
            ? [fmax(total - relEnd, 0), Math.min(total - relStart, total)]
            : [relStart, relEnd];
        if (end <= start) continue;
        const from = clipStart + frame(start);
        const to = Math.min(clipStart + frame(end), out.length);
        if (from < to) write(from, to, note.note);
    }
    if (clip.midi_fill_gaps) fillGaps(ranges, out);
}

/** The gaps between the notes get the pitch of the one before. */
function fillGaps(ranges: [number, number, number][], out: number[]): void {
    ranges.sort((a, b) => a[0] - b[0]);
    const merged: [number, number, number][] = [];
    for (const [start, end, value] of ranges) {
        const last = merged.at(-1);
        if (last !== undefined && start < last[1]) {
            last[1] = Math.max(last[1], end);
            last[2] = Math.max(last[2], value);
        } else merged.push([start, end, value]);
    }
    for (let i = 1; i < merged.length; i++) {
        const [, end, value] = merged[i - 1];
        for (let f = end; f < merged[i][0]; f++) out[f] = value;
    }
}

function writeSourcePitch(clip: Clip, full: Curve, out: number[]): void {
    const lengthSec = fmax(clip.length_sec, 0);
    const [start, end] = clipFrameWindow(fmax(clip.start_sec, 0), lengthSec, fp);
    const rate = pitchRate(clip.playback_rate);
    let curve: number[];
    if (Math.abs(rate - 1) > 1e-6) curve = clipCurveFromSource(clip, full, fp);
    else if (clip.loop_enabled) curve = loopedCurve(clip, full, end - start);
    else {
        const [from, to] = clipPitchTrimWindowSec(clip);
        curve = assembleNonloopPitchFromWindow(full, fp, from, to, rate, end - start);
        if (clip.reversed) curve.reverse();
    }
    const count = Math.min(end - start, curve.length, Math.max(out.length - start, 0));
    for (let i = 0; i < count; i++) {
        const pitch = curve[i];
        out[start + i] = Number.isFinite(pitch) && pitch > 0 ? pitch : 0;
    }
}

function loopedCurve(clip: Clip, full: Curve, frames: number): number[] {
    if (full.length === 0) return [];
    const total = clipSourceMediaDurationSec(clip);
    const frame = (sec: number) => roundHalfAway((sec * 1000) / fp);
    const known = total === null ? 0 : Math.min(Math.max(frame(total), 0), full.length);
    const period = known > 0 ? known : full.length;
    const forward = frame(clip.source_start_sec);
    const backward = frame(Math.min(clip.source_end_sec, total ?? Infinity));
    return Array.from({ length: frames }, (_, i) => {
        const at = clip.reversed ? backward - 1 - i : forward + i;
        return full[((at % period) + period) % period];
    });
}

// ── The line in the parameters ───────────────────────────────────────────────────────────

export interface PitchUpdate {
    /** The line is not up to date yet: a source is not analysed. */
    pending: boolean;
    /** The UI must read it again (`pitch_orig_updated`). */
    changed: boolean;
}

const sameCurve = (a: readonly number[], b: readonly number[]) =>
    a.length === b.length && a.every((v, i) => v === b[i]);

/** `apply_assembled_pitch`: curve and keys always change together. */
function applyAssembledPitch(
    entry: TrackParamsState,
    assembly: PitchAssembly,
    contentKey: string,
    layoutKey: string,
): void {
    entry.pitch_orig = assembly.curve;
    entry.pitch_orig_key = contentKey;
    entry.pitch_layout_key = layoutKey;
    entry.pitch_assembly_partial = false;
    entry.has_pitch_adjustment_active = assembly.hasPitchAdjustment;
}

/** Step 7 of `update_pitch_reference_from_track_params`: assembled and applied as it is. */
export function reassemblePitchOrig(
    tl: TimelineState,
    root: string,
    env: PitchEnv,
    sourcePitch: SourcePitch,
): void {
    const assembly = assemblePitchOrig(tl, root, sourcePitch);
    const keys = [rootPitchKey(tl, root, env), rootPitchLayoutKey(tl, root)] as const;
    applyAssembledPitch(ensureParamsForRoot(tl, root), assembly, ...keys);
}

/**
 * `maybe_schedule_pitch_orig`: brings the root's original line up to date from what is
 * analysed. An incomplete one is not published; an earlier line stays, marked as stale.
 */
export function updatePitchOrig(
    tl: TimelineState,
    root: string,
    env: PitchEnv,
    sourcePitch: SourcePitch,
): PitchUpdate {
    const done = { pending: false, changed: false };
    if (!assemblyGateOpen(tl, root, env)) return done;
    const contentKey = rootPitchKey(tl, root, env);
    const layoutKey = rootPitchLayoutKey(tl, root);
    const old = tl.params_by_root_track[root];
    if (
        old?.pitch_orig_key === contentKey &&
        old.pitch_layout_key === layoutKey &&
        old.pitch_orig.length === curveWindowFramesForRoot(tl, root, fp)
    )
        return done;

    const assembly = assemblePitchOrig(tl, root, sourcePitch);
    const entry = ensureParamsForRoot(tl, root);
    if (!assembly.complete) {
        entry.has_pitch_adjustment_active = assembly.hasPitchAdjustment;
        // Stale: the line of the earlier layout is still worth drawing.
        if (entry.pitch_orig_key !== null && entry.pitch_orig.length > 0)
            entry.pitch_layout_key = null;
        else entry.pitch_orig_key = null;
        const changed = !entry.pitch_assembly_partial;
        entry.pitch_assembly_partial = true;
        return { pending: true, changed };
    }
    const changed =
        entry.pitch_orig_key !== contentKey ||
        entry.pitch_layout_key !== layoutKey ||
        entry.pitch_assembly_partial ||
        !sameCurve(entry.pitch_orig, assembly.curve);
    applyAssembledPitch(entry, assembly, contentKey, layoutKey);
    const { pitch_orig: orig, pitch_edit: edit } = entry;
    while (edit.length < orig.length) edit.push(0);
    // Pitch offsets of a REAPER import, which waited for the line they are relative to.
    const offsets = entry.pending_pitch_offset ?? [];
    entry.pending_pitch_offset = null;
    for (let i = 0; i < Math.min(orig.length, offsets.length); i++)
        if (Math.abs(offsets[i]) > 1e-6 && Math.abs(orig[i]) > 1e-6)
            edit[i] = Math.fround(orig[i] + offsets[i]);
    entry.pitch_edit_user_modified = edit.some((v) => v > 0);
    return { pending: false, changed };
}
