/**
 * Port of two curve transforms over a whole root: "locked param curves" after a clip stretch
 * (`TimelineState::stretch_linked_params_in_root_range`, `state/params.rs`) and the volume <->
 * dyn conversion (`editor/params/mix_convert.rs`, with `common_params::compute_dyn_gain`).
 * Both are f32 arithmetic in Rust and are mirrored step by step.
 */

import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "./defaults.ts";
import {
    automationCurvePadValue,
    editValueAt,
    ensureParamsForRoot,
    targetParamFrames,
} from "./linkedParams.ts";
import { f32, fmax } from "./numeric.ts";
import { DYN_FOLLOW_ORIG, DYN_VALUE_MAX, rootKind } from "./paramFrames.ts";

/** `StretchLinkedRangeSec`: one clip's geometry before and after a stretch. */
export interface StretchLinkedRange {
    oldStartSec: number;
    oldLengthSec: number;
    newStartSec: number;
    newLengthSec: number;
}

/** Rust `f64 as usize`: NaN and negatives give 0, large values saturate. */
const asUsize = (x: number) => (x > 0 ? Math.min(Math.floor(x), Number.MAX_SAFE_INTEGER) : 0);

/** `curve_slice`: `count` frames from `start`, padded with `pad` past the end. */
function curveSlice(curve: readonly number[], start: number, count: number, pad: number) {
    const out: number[] = [];
    for (let i = 0; i < count; i++) out.push(curve[start + i] ?? pad);
    return out;
}

/**
 * The shared f32 walk of `resample_curve` / `resample_dyn_curve`: for each output frame the two
 * neighbouring source frames and the fraction between them.
 */
function resampleWith(
    values: readonly number[],
    targetLen: number,
    fill: number,
    pick: (lo: number, hi: number, frac: number) => number,
): number[] {
    const out = new Array<number>(targetLen).fill(fill);
    if (values.length === 0 || targetLen === 0) return out;
    const oldMax = values.length - 1;
    const newMax = targetLen > 1 ? f32(targetLen - 1) : 1;
    const ratio = f32(f32(oldMax) / newMax);
    for (let i = 0; i < targetLen; i++) {
        const oldIdx = f32(f32(i) * ratio);
        const lo = Math.min(Math.trunc(oldIdx), oldMax);
        const hi = lo < oldMax ? lo + 1 : oldMax;
        out[i] = pick(values[lo], values[hi], f32(oldIdx - lo));
    }
    return out;
}

const lerp = (a: number, b: number, frac: number) => f32(a + f32(f32(b - a) * frac));

/** `resample_curve`; with `pitchZero`, 0 is "unvoiced" and never interpolated across. */
export function resampleCurve(values: readonly number[], targetLen: number, pitchZero: boolean) {
    return resampleWith(values, targetLen, 0, (lo, hi, frac) => {
        if (!pitchZero) return lerp(lo, hi, frac);
        if (lo === 0) return 0;
        if (hi === 0) return frac < 0.5 ? lo : 0;
        return lerp(lo, hi, frac);
    });
}

/** `param_defaults::resample_dyn_curve`: never interpolates across the follow sentinel. */
export function resampleDynCurve(values: readonly number[], targetLen: number) {
    const set = (v: number) => Number.isFinite(v) && v >= 0;
    return resampleWith(values, targetLen, DYN_FOLLOW_ORIG, (lo, hi, frac) => {
        if (set(lo) && set(hi)) return lerp(lo, hi, frac);
        if (frac < 0.5) return set(lo) ? lo : DYN_FOLLOW_ORIG;
        return set(hi) ? hi : DYN_FOLLOW_ORIG;
    });
}

type FrameMapping = [oldStart: number, oldCount: number, newStart: number, newCount: number];

/** `uncovered_old_segments`: closed old-range segments no new range covers. */
function uncoveredOldSegments(mappings: readonly FrameMapping[]): Array<[number, number]> {
    const segments: Array<[number, number]> = [];
    for (const [oldStart, oldCount] of mappings) {
        const oldEnd = Math.max(oldStart + oldCount - 1, 0);
        const excluded = mappings
            .map(([, , s, n]): [number, number] => [s, Math.max(s + n - 1, 0)])
            .filter(([s, e]) => e >= oldStart && s <= oldEnd)
            .sort((a, b) => a[0] - b[0] || a[1] - b[1]);
        let cursor = oldStart;
        for (const [s, e] of excluded) {
            if (cursor > oldEnd) break;
            if (s > cursor) {
                const end = Math.min(s - 1, oldEnd);
                if (end >= cursor) segments.push([cursor, end]);
            }
            cursor = Math.max(cursor, e + 1);
        }
        if (cursor <= oldEnd) segments.push([cursor, oldEnd]);
    }
    return segments;
}

/**
 * `stretch_linked_params_in_root_range`: maps every curve of the old clip ranges onto the new
 * ones (pitch only when user-edited, tension always, every extra curve), writing all new ranges
 * first, then putting old frames no new range covers back to their reference values.
 */
export function stretchLinkedParamsInRootRange(
    tl: TimelineState,
    root: string,
    mappings: readonly StretchLinkedRange[],
): void {
    if (mappings.length === 0) return;
    const entry = ensureParamsForRoot(tl, root);
    const fp = fmax(DEFAULT_FRAME_PERIOD_MS, 0.1);
    const frame = (sec: number) => asUsize(Math.round((sec * 1000) / fp));
    const frames: FrameMapping[] = [];
    for (const m of mappings) {
        if (!Number.isFinite(m.oldLengthSec) || !Number.isFinite(m.newLengthSec)) continue;
        const oldStartSec = fmax(m.oldStartSec, 0);
        const newStartSec = fmax(m.newStartSec, 0);
        const oldStart = frame(oldStartSec);
        const oldEnd = frame(oldStartSec + fmax(m.oldLengthSec, 0));
        const newStart = frame(newStartSec);
        const newEnd = frame(newStartSec + fmax(m.newLengthSec, 0));
        const oldCount = Math.max(oldEnd - oldStart, 0) || 1;
        const newCount = Math.max(newEnd - newStart, 0) || 1;
        if (oldStart === newStart && oldCount === newCount) continue;
        frames.push([oldStart, oldCount, newStart, newCount]);
    }
    if (frames.length === 0) return;

    const maxNewEnd = Math.max(...frames.map(([, , s, n]) => s + n));
    const hifigan = rootKind(tl, root) === "hifigan";
    const pitchEdited = entry.pitch_edit_user_modified;

    // Read every old range before writing.
    const pitchSources = pitchEdited
        ? frames.map(([start, count]) =>
              Array.from(
                  { length: count },
                  (_, i) => editValueAt(entry.pitch_edit, start + i, "pitch_edit") ?? 0,
              ),
          )
        : [];
    const tensionSources = frames.map(([start, count]) =>
        curveSlice(entry.tension_edit, start, count, 0),
    );
    const extras = Object.keys(entry.extra_curves).map((key) => {
        const pad = automationCurvePadValue(hifigan, key);
        const curve = entry.extra_curves[key];
        return {
            key,
            pad,
            slices: frames.map(([start, count]) => curveSlice(curve, start, count, pad)),
        };
    });
    const requiredLen = Math.max(entry.pitch_edit.length, entry.tension_edit.length, maxNewEnd);
    const grow = (curve: number[], fill: number) => {
        while (curve.length < requiredLen) curve.push(fill);
    };
    const write = (curve: number[], values: readonly number[], start: number) =>
        values.forEach((v, i) => (curve[start + i] = v));

    if (pitchEdited) {
        grow(entry.pitch_edit, 0);
        pitchSources.forEach((slice, i) =>
            write(entry.pitch_edit, resampleCurve(slice, frames[i][3], true), frames[i][2]),
        );
    }
    grow(entry.tension_edit, 0);
    tensionSources.forEach((slice, i) =>
        write(entry.tension_edit, resampleCurve(slice, frames[i][3], false), frames[i][2]),
    );
    for (const { key, pad, slices } of extras) {
        const curve = entry.extra_curves[key];
        grow(curve, pad);
        slices.forEach((slice, i) => {
            const n = frames[i][3];
            const values =
                key === "dyn" ? resampleDynCurve(slice, n) : resampleCurve(slice, n, false);
            write(curve, values, frames[i][2]);
        });
    }

    // Unedited frames of a new range take the original line at the target.
    if (pitchEdited) {
        const original = [...entry.pitch_orig];
        for (const [, , start, count] of frames)
            for (let i = 0; i < count && start + i < entry.pitch_edit.length; i++)
                if (entry.pitch_edit[start + i] === 0 && start + i < original.length)
                    entry.pitch_edit[start + i] = original[start + i];
    }

    // Old frames no new range covers go back to their reference values.
    const segments = uncoveredOldSegments(frames);
    const fill = (curve: number[], value: (idx: number) => number) => {
        for (const [start, end] of segments)
            for (let idx = start; idx <= Math.min(end, Math.max(curve.length - 1, 0)); idx++)
                curve[idx] = value(idx);
    };
    if (pitchEdited) fill(entry.pitch_edit, (idx) => entry.pitch_orig[idx] ?? 0);
    fill(entry.tension_edit, () => 0);
    for (const { key, pad } of extras) fill(entry.extra_curves[key], () => pad);

    if (pitchEdited) {
        entry.pitch_edit_user_modified = entry.pitch_edit.some((v) => v > 0);
        // User pitch only renders on a compose-mode root.
        const track = tl.tracks.find((t) => t.id === root);
        if (track !== undefined) track.compose_enabled = true;
    }
}

// ── volume <-> dyn ───────────────────────────────────────────────────────────────────────

/** `DYN_SILENCE_FLOOR`, `DYN_FADE_FLOOR_RATIO`, `DYN_MAX_GAIN` (f32). */
const DYN_SILENCE_FLOOR = f32(0.001);
const DYN_FADE_FLOOR_RATIO = 0.5;
const DYN_MAX_GAIN = f32(DYN_VALUE_MAX / DYN_SILENCE_FLOOR);

const clampF = (v: number, lo: number, hi: number) => (v < lo ? lo : v > hi ? hi : v);

/** `no_content_fade`: 1 above the silence floor, a smoothstep down to 0 below it. */
function noContentFade(orig: number): number {
    if (!(orig > 0)) return 0;
    const lo = f32(DYN_SILENCE_FLOOR * DYN_FADE_FLOOR_RATIO);
    const x = clampF(f32(f32(orig - lo) / f32(DYN_SILENCE_FLOOR - lo)), 0, 1);
    return f32(f32(x * x) * f32(3 - f32(2 * x)));
}

/** `common_params::compute_dyn_gain`: the gain a dyn target gives against the original level. */
export function computeDynGain(target: number, orig: number): number {
    if (!(Number.isFinite(target) && Number.isFinite(orig))) return 1;
    if (target < 0) return 1;
    if (target <= 0) return 0;
    const denom = fmax(orig, DYN_SILENCE_FLOOR);
    const level = clampF(f32(target / denom), 0, DYN_MAX_GAIN);
    return f32(level * noContentFade(orig));
}

/** `convert_mix_frame_value`: one frame's `[volume, dyn]` after the conversion. */
export function convertMixFrame(
    toDyn: boolean,
    volume: number | undefined,
    dynRaw: number | undefined,
    baseline: number,
): [number, number] {
    if (toDyn) {
        const ok = volume !== undefined && Number.isFinite(volume) && baseline > 0;
        return [1, ok ? clampF(f32(volume * baseline), 0, DYN_VALUE_MAX) : DYN_FOLLOW_ORIG];
    }
    const drawn = dynRaw !== undefined && Number.isFinite(dynRaw) && dynRaw >= 0;
    return [drawn ? clampF(computeDynGain(dynRaw, baseline), 0, 2) : 1, DYN_FOLLOW_ORIG];
}

/** `ConvertRange`: a selection range in frames. */
export interface ConvertRange {
    startFrame: number;
    frameCount: number;
}

type Writes = Array<[start: number, values: number[]]>;

/** `merge_write_segment_skipping_gaps` + `merge_write_segment`. */
function mergeWrites(writes: Writes, start: number, values: ReadonlyArray<number | null>) {
    const push = (at: number, run: number[]) => {
        if (run.length === 0) return;
        const last = writes.at(-1);
        if (last !== undefined && at === last[0] + last[1].length) last[1].push(...run);
        else writes.push([at, run]);
    };
    let runStart = start;
    let run: number[] = [];
    values.forEach((v, k) => {
        if (v !== null) run.push(v);
        else {
            push(runStart, run);
            run = [];
            runStart = start + k + 1;
        }
    });
    push(runStart, run);
}

/**
 * The body of `convert_mix_param` once the baseline is ready: converts the selected frames
 * against `dyn_orig` (frames without a usable baseline are skipped and keep their values) and
 * writes both curves back. Returns the converted and skipped frame counts.
 */
export function convertMixRanges(
    tl: TimelineState,
    root: string,
    toDyn: boolean,
    ranges: readonly ConvertRange[],
): { converted: number; skipped: number } {
    const target = targetParamFrames(tl, DEFAULT_FRAME_PERIOD_MS);
    const entry = tl.params_by_root_track[root];
    const volume = [...(entry.extra_curves.volume ?? entry.extra_curves.hifigan_volume ?? [])];
    const dyn = [...(entry.extra_curves.dyn ?? [])];
    const baselineCurve = [...entry.dyn_orig];
    let converted = 0;
    let skipped = 0;
    const volumeWrites: Writes = [];
    const dynWrites: Writes = [];
    for (const range of ranges) {
        const start = range.startFrame;
        const count = Math.min(Math.max(range.frameCount, 1), Math.max(target - start, 0));
        const volumeOut: Array<number | null> = [];
        const dynOut: Array<number | null> = [];
        for (let k = 0; k < count; k++) {
            const idx = start + k;
            const b = baselineCurve[idx];
            if (b === undefined || !Number.isFinite(b) || !(b > 0)) {
                skipped += 1;
                volumeOut.push(null);
                dynOut.push(null);
                continue;
            }
            const [v, d] = convertMixFrame(
                toDyn,
                volume.length > 0 ? volume[idx] : undefined,
                dyn.length > 0 ? dyn[idx] : undefined,
                b,
            );
            volumeOut.push(v);
            dynOut.push(d);
        }
        mergeWrites(volumeWrites, start, volumeOut);
        mergeWrites(dynWrites, start, dynOut);
        converted += count - volumeOut.filter((v) => v === null).length;
    }
    const writeBack = (key: string, writes: Writes, fill: number) => {
        for (const [start, values] of writes) {
            const curve = (entry.extra_curves[key] ??= []);
            while (curve.length < start + values.length) curve.push(fill);
            values.forEach((v, k) => (curve[start + k] = v));
        }
    };
    writeBack("volume", volumeWrites, 1);
    writeBack("dyn", dynWrites, DYN_FOLLOW_ORIG);
    return { converted, skipped };
}
