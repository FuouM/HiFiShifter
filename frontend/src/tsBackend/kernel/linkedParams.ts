/**
 * Port of the linked parameter curves of `state/params.rs`: the edits under a clip's range of
 * its root track, read out when the clip moves and written at its new place (and the
 * `get_clip_linked_params` / `apply_clip_linked_params` commands).
 *
 * The parts of `editor/param_edit.rs` (`extract_edit_curves`, `EditCurve::value_at`) and
 * `renderer` (`automation_curve_pad_value`) they use are folded in: within one track's view the
 * edit runs never overlap, so "the value of the run containing frame f" is the stored value
 * when it counts as an edit, and the pad otherwise.
 */

import { typeDefault } from "../serde/codec.ts";
import { formatFloat } from "../serde/ser.ts";
import type { TimelineState, TrackParamsState } from "../serde/kernelSchema.gen.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "./defaults.ts";
import { clipFrameCover, clipFrameWindow, frameAtTime } from "./frameGrid.ts";
import { f32, fmax } from "./numeric.ts";
import { migrateLegacyCommonCurvesInEntry, resolveRootTrackId } from "./timeline.ts";

/** `LinkedParamCurvesPayload` (f32 arrays; empty arrays and maps are skipped on the wire). */
export interface LinkedParamCurvesPayload {
    frame_period_ms: number;
    pitch_edit: number[];
    tension_edit: number[];
    extra_curves: Record<string, number[]>;
}

/** `LinkedParamCurvesPayload` from the wire (camelCase; serde defaults for absent fields). */
export function linkedParamsFromWire(raw: unknown): LinkedParamCurvesPayload {
    if (raw === null || typeof raw !== "object" || Array.isArray(raw))
        throw new Error("invalid args: `linkedParams` must be an object");
    const o = raw as Record<string, unknown>;
    const floats = (v: unknown, field: string): number[] => {
        if (v === undefined || v === null) return [];
        if (!Array.isArray(v) || v.some((x) => typeof x !== "number"))
            throw new Error(`invalid args: \`linkedParams.${field}\` must be a number array`);
        return v.map((x: number) => f32(x));
    };
    const extra: Record<string, number[]> = {};
    if (o.extraCurves !== undefined && o.extraCurves !== null) {
        if (typeof o.extraCurves !== "object" || Array.isArray(o.extraCurves))
            throw new Error("invalid args: `linkedParams.extraCurves` must be an object");
        for (const [key, values] of Object.entries(o.extraCurves as Record<string, unknown>))
            extra[key] = floats(values, `extraCurves.${key}`);
    }
    return {
        frame_period_ms:
            typeof o.framePeriodMs === "number" ? o.framePeriodMs : DEFAULT_FRAME_PERIOD_MS,
        pitch_edit: floats(o.pitchEdit, "pitchEdit"),
        tension_edit: floats(o.tensionEdit, "tensionEdit"),
        extra_curves: extra,
    };
}

/**
 * `LinkedParamCurvesPayload` as serde writes it: camelCase, the default frame period and
 * empty curves skipped. Without `widened` an f32 is its shortest decimal (a Tauri reply);
 * with it the exact f64 (`serde_json::to_value`, as inside `json!`).
 */
export function linkedParamsToWire(
    p: LinkedParamCurvesPayload,
    widened: boolean,
): Record<string, unknown> {
    const out: Record<string, unknown> = {};
    const f = (v: number): number | null =>
        !Number.isFinite(v) ? null : widened ? v : Number(formatFloat(v, "f32"));
    if (p.frame_period_ms !== DEFAULT_FRAME_PERIOD_MS) out.framePeriodMs = p.frame_period_ms;
    if (p.pitch_edit.length > 0) out.pitchEdit = p.pitch_edit.map(f);
    if (p.tension_edit.length > 0) out.tensionEdit = p.tension_edit.map(f);
    const keys = Object.keys(p.extra_curves);
    if (keys.length > 0)
        out.extraCurves = Object.fromEntries(keys.map((k) => [k, p.extra_curves[k].map(f)]));
    return out;
}

/** `TimelineState::frame_period_ms` (fixed) and `project_duration_sec`. */
const framePeriodMs = (): number => DEFAULT_FRAME_PERIOD_MS;

/** `target_param_frames`: frames spanning the project length, at least 1. */
export function targetParamFrames(tl: TimelineState, frameMs: number): number {
    const fp = fmax(frameMs, 0.1);
    const frames = Math.ceil((fmax(tl.project_sec, 0) * 1000) / fp);
    if (!(Number.isFinite(frames) && frames > 0)) return 1;
    return Math.max(frames, 1);
}

/**
 * `ensure_params_for_root`: the entry exists, `*_orig` match the project length exactly and
 * `*_edit` grow to it (never shrink). The `HFS_PITCH_KEY_INVALIDATE_ON_READ` escape hatch is
 * a native diagnostic and is not ported.
 */
export function ensureParamsForRoot(tl: TimelineState, rootTrackId: string): TrackParamsState {
    const fp = framePeriodMs();
    const target = targetParamFrames(tl, fp);
    let entry = tl.params_by_root_track[rootTrackId];
    if (entry === undefined) {
        entry = typeDefault("TrackParamsState") as TrackParamsState;
        entry.frame_period_ms = fp;
        tl.params_by_root_track[rootTrackId] = entry;
    }
    migrateLegacyCommonCurvesInEntry(entry);
    entry.frame_period_ms = fp;
    const grow = (v: number[]) => {
        while (v.length < target) v.push(0);
    };
    const exact = (v: number[]) => {
        grow(v);
        v.length = target;
    };
    exact(entry.pitch_orig);
    grow(entry.pitch_edit);
    exact(entry.tension_orig);
    grow(entry.tension_edit);
    return entry;
}

/** `SynthPipelineKind::from_track_algo` of a root; only NSF-HiFiGAN declares `breath_gain`. */
function rootIsHifigan(tl: TimelineState, rootTrackId: string): boolean {
    const algo = tl.tracks.find((t) => t.id === rootTrackId)?.pitch_analysis_algo;
    return algo === "NsfHifiganOnnx" || algo === "Unknown";
}

/**
 * `automation_curve_pad_value`: the "no edit" level of an automation curve. Declared defaults
 * that are not 0: `volume` (1) for every kind and `breath_gain` (1) for NSF-HiFiGAN; `dyn`
 * pads with `DYN_FOLLOW_ORIG`. The vslib processor (Windows) declares only 0-default curves,
 * and builds without vslib map that algorithm to WORLD, so both give 0 for `breath_gain`.
 */
export function automationCurvePadValue(hifigan: boolean, param: string): number {
    if (param === "dyn") return -1;
    if (param === "volume") return 1;
    if (param === "breath_gain" && hifigan) return 1;
    return 0;
}

const EDIT_EPSILON = f32(1e-6);

/** `param_edit::default_pad_for_key`. */
function defaultPadForKey(key: string): number {
    if (key === "extra:volume" || key === "extra:breath_gain") return 1;
    if (key === "extra:dyn") return -1;
    return 0;
}

/** `param_edit::is_edited_value`: whether a stored frame is a user edit. */
function isEditedValue(key: string, value: number): boolean {
    if (!Number.isFinite(value)) return false;
    if (key === "pitch_edit") return value > 0;
    if (key === "tension_edit") return Math.abs(value) > EDIT_EPSILON;
    if (key === "extra:dyn") return value >= 0;
    return Math.abs(f32(value - defaultPadForKey(key))) > EDIT_EPSILON;
}

/**
 * `EditCurve::value_at` at an integer frame of the runs `scan_curve` builds from `values`:
 * `a + (b - a) * 0` in f32, `b` the next frame of the same run (or `a` at its end).
 */
function editValueAt(values: readonly number[], frame: number, key: string): number | null {
    if (frame >= values.length || !isEditedValue(key, values[frame])) return null;
    const a = values[frame];
    const next = frame + 1;
    const b = next < values.length && isEditedValue(key, values[next]) ? values[next] : a;
    if (key === "pitch_edit" && (a <= 0 || b <= 0)) return Math.max(a, b, 0);
    return f32(a + f32(f32(b - a) * 0));
}

/** `linked_param_frame_len`: the longest curve, at least 1. */
function linkedParamFrameLen(p: LinkedParamCurvesPayload): number {
    let len = Math.max(p.pitch_edit.length, p.tension_edit.length);
    for (const curve of Object.values(p.extra_curves)) len = Math.max(len, curve.length);
    return Math.max(len, 1);
}

/** `clear_curve_range`: grow to `requiredLen`, then reset `[start, end)`. */
function clearCurveRange(
    curve: number[],
    requiredLen: number,
    start: number,
    end: number,
    value: number,
): void {
    while (curve.length < requiredLen) curve.push(value);
    const s = Math.min(start, curve.length);
    const e = Math.min(end, curve.length);
    for (let i = s; i < e; i++) curve[i] = value;
}

/** `write_curve_range`: grow to `requiredLen`, then write from `start` (no growth past it). */
function writeCurveRange(
    curve: number[],
    requiredLen: number,
    start: number,
    values: readonly number[],
    pad: number,
): void {
    while (curve.length < requiredLen) curve.push(pad);
    for (let offset = 0; offset < values.length; offset++) {
        const idx = start + offset;
        if (idx >= curve.length) break;
        curve[idx] = values[offset];
    }
}

/**
 * `extract_linked_params_from_root_range`: the edits (not the display values) in the clip's
 * own frame window, padded where nothing is edited or the curve ends.
 */
export function extractLinkedParamsFromRootRange(
    tl: TimelineState,
    rootTrackId: string,
    startSec: number,
    lengthSec: number,
): LinkedParamCurvesPayload {
    const entry = ensureParamsForRoot(tl, rootTrackId);
    const fp = fmax(framePeriodMs(), 0.1);
    const [startFrame, endFrame] = clipFrameWindow(startSec, lengthSec, fp);
    const hifigan = rootIsHifigan(tl, rootTrackId);
    const count = Math.max(endFrame - startFrame, 0);
    const dense = (values: readonly number[], key: string, pad: number): number[] => {
        const out = new Array<number>(count);
        for (let i = 0; i < count; i++) out[i] = editValueAt(values, startFrame + i, key) ?? pad;
        return out;
    };
    const extra: Record<string, number[]> = {};
    for (const [param, values] of Object.entries(entry.extra_curves))
        extra[param] = dense(values, `extra:${param}`, automationCurvePadValue(hifigan, param));
    return {
        frame_period_ms: fp,
        pitch_edit: entry.pitch_edit_user_modified ? dense(entry.pitch_edit, "pitch_edit", 0) : [],
        tension_edit: dense(entry.tension_edit, "tension_edit", 0),
        extra_curves: extra,
    };
}

/** `clear_linked_params_in_root_range`: resets the cover window of a clip's old range. */
export function clearLinkedParamsInRootRange(
    tl: TimelineState,
    rootTrackId: string,
    startSec: number,
    lengthSec: number,
    clearPitch: boolean,
    extraCurveKeys: readonly string[] | null,
): void {
    const entry = ensureParamsForRoot(tl, rootTrackId);
    const fp = fmax(framePeriodMs(), 0.1);
    const [startFrame, endFrame] = clipFrameCover(startSec, lengthSec, fp);
    const hifigan = rootIsHifigan(tl, rootTrackId);
    const requiredLen = Math.max(entry.pitch_edit.length, endFrame);
    if (clearPitch) clearCurveRange(entry.pitch_edit, requiredLen, startFrame, endFrame, 0);
    clearCurveRange(entry.tension_edit, requiredLen, startFrame, endFrame, 0);
    for (const key of extraCurveKeys ?? Object.keys(entry.extra_curves)) {
        const pad = automationCurvePadValue(hifigan, key);
        const curve = (entry.extra_curves[key] ??= new Array<number>(requiredLen).fill(pad));
        clearCurveRange(curve, requiredLen, startFrame, endFrame, pad);
    }
    if (clearPitch) entry.pitch_edit_user_modified = entry.pitch_edit.some((v) => v > 0);
}

/**
 * `apply_linked_params_to_root_range`: clears the target window and writes the curves from
 * `frame_at_time(start)`. Pitch edits turn compose mode on for the root.
 */
export function applyLinkedParamsToRootRange(
    tl: TimelineState,
    rootTrackId: string,
    startSec: number,
    linked: LinkedParamCurvesPayload,
): void {
    const entry = ensureParamsForRoot(tl, rootTrackId);
    const fp = fmax(framePeriodMs(), 0.1);
    const startFrame = frameAtTime(startSec, fp);
    const endFrame = startFrame + linkedParamFrameLen(linked);
    const hifigan = rootIsHifigan(tl, rootTrackId);
    const hasPitch = linked.pitch_edit.length > 0;
    if (hasPitch) {
        const track = tl.tracks.find((t) => t.id === rootTrackId);
        if (track !== undefined) track.compose_enabled = true;
    }
    const existingKeys = Object.keys(entry.extra_curves);
    const requiredLen = Math.max(entry.pitch_edit.length, endFrame);
    if (hasPitch) clearCurveRange(entry.pitch_edit, requiredLen, startFrame, endFrame, 0);
    clearCurveRange(entry.tension_edit, requiredLen, startFrame, endFrame, 0);
    if (hasPitch) {
        writeCurveRange(entry.pitch_edit, requiredLen, startFrame, linked.pitch_edit, 0);
        entry.pitch_edit_user_modified = entry.pitch_edit.some((v) => v > 0);
    }
    writeCurveRange(entry.tension_edit, requiredLen, startFrame, linked.tension_edit, 0);
    const allKeys = [...existingKeys];
    for (const key of Object.keys(linked.extra_curves))
        if (!allKeys.includes(key)) allKeys.push(key);
    for (const key of allKeys) {
        const pad = automationCurvePadValue(hifigan, key);
        const curve = (entry.extra_curves[key] ??= new Array<number>(requiredLen).fill(pad));
        clearCurveRange(curve, requiredLen, startFrame, endFrame, pad);
    }
    for (const [key, values] of Object.entries(linked.extra_curves)) {
        const pad = automationCurvePadValue(hifigan, key);
        const curve = (entry.extra_curves[key] ??= new Array<number>(requiredLen).fill(pad));
        writeCurveRange(curve, requiredLen, startFrame, values, pad);
    }
    if (hasPitch) entry.pitch_edit_user_modified = true;
}

/** `extract_clip_linked_params`: null when the clip or its root is missing. */
export function extractClipLinkedParams(
    tl: TimelineState,
    clipId: string,
): LinkedParamCurvesPayload | null {
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined) return null;
    const root = resolveRootTrackId(tl, clip.track_id);
    if (root === null) return null;
    return extractLinkedParamsFromRootRange(tl, root, clip.start_sec, clip.length_sec);
}

/** `apply_linked_params_to_clip`: false when the clip or its root is missing. */
export function applyLinkedParamsToClip(
    tl: TimelineState,
    clipId: string,
    linked: LinkedParamCurvesPayload,
): boolean {
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined) return false;
    const root = resolveRootTrackId(tl, clip.track_id);
    if (root === null) return false;
    applyLinkedParamsToRootRange(tl, root, clip.start_sec, linked);
    return true;
}
