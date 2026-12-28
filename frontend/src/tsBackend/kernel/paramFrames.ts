/**
 * Port of `editor/params/{read,write,restore,defaults,binary_codec}.rs` (the app path; the
 * plugin's authority path is not part of the app): parameter frame windows, writes with their
 * clamps, restores, static values, and the defaults behind them.
 *
 * Defaults follow a build without vslib (the desktop Linux / macOS builds and the kernel tests):
 * the vslib algorithm maps to WORLD, so no processor declares `synth_mode`. A Windows vslib build
 * defaults `synth_mode` to 1; see `staticParamDefault`.
 */

import type { PitchAnalysisAlgo, TimelineState } from "../serde/kernelTypes.gen.ts";
import { blake3Hex } from "./blake3.ts";
import { clipHasPitchSource } from "./interchange/merge.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "./defaults.ts";
import { automationCurvePadValue, ensureParamsForRoot, targetParamFrames } from "./linkedParams.ts";
import { f32 } from "./numeric.ts";
import { resolveRootTrackId } from "./timeline.ts";

/** `SynthPipelineKind::from_track_algo` without vslib: NSF-HiFiGAN or WORLD. */
export type SynthKind = "hifigan" | "world";

export function synthKind(algo: PitchAnalysisAlgo): SynthKind {
    return algo === "NsfHifiganOnnx" || algo === "Unknown" ? "hifigan" : "world";
}

/**
 * The synthesis kind of a root. A root with no track falls back to `missing`: WORLD for
 * writes, restores and static reads, NSF-HiFiGAN (the algorithm's default) for frame reads.
 */
export function rootKind(tl: TimelineState, root: string, missing: SynthKind = "world"): SynthKind {
    const track = tl.tracks.find((t) => t.id === root);
    return track === undefined ? missing : synthKind(track.pitch_analysis_algo);
}

/** `DYN_FOLLOW_ORIG`: "no target, follow the original level". */
export const DYN_FOLLOW_ORIG = -1;
/** `common_params::DYN_VALUE_MAX`. */
export const DYN_VALUE_MAX = 1;

/**
 * `automation_curve_default_value(...).unwrap_or(0.0)`: the declared default of an automation
 * curve (volume, dyn and NSF-HiFiGAN's breath gain are 1; undeclared names are 0).
 */
export function curveDefaultValue(kind: SynthKind, param: string): number {
    if (param === "volume" || param === "dyn") return 1;
    if (param === "breath_gain" && kind === "hifigan") return 1;
    return 0;
}

/** `static_enum_default_value(...).unwrap_or(0)`: `breath_enabled` (NSF-HiFiGAN) is 0. */
export function staticParamDefault(_kind: SynthKind, _param: string): number {
    return 0;
}

const CHILD_PREFIXES = [
    ["child_pitch_offset_cents@", "cents"],
    ["child_pitch_offset_degrees@", "degrees"],
    ["child_formant_offset_cents@", "formant"],
] as const;

/** `CHILD_FORMANT_OFFSET_CENTS_RANGE`. */
const CHILD_FORMANT_RANGE: [number, number] = [-2400, 2400];

/** `parse_child_pitch_offset_param`. */
export function parseChildOffsetParam(
    param: string,
): { mode: "cents" | "degrees" | "formant"; trackId: string } | null {
    for (const [prefix, mode] of CHILD_PREFIXES)
        if (param.startsWith(prefix) && param.length > prefix.length)
            return { mode, trackId: param.slice(prefix.length) };
    return null;
}

/**
 * `resolve_param_reference_value_with_timeline`: what "no data" means for a parameter: 0 for
 * pitch, tension and a child track's offsets, else the curve's pad value (`dyn`: follow the
 * original).
 */
export function paramReferenceValue(tl: TimelineState, kind: SynthKind, param: string): number {
    const child = parseChildOffsetParam(param);
    if (child !== null) {
        const track = tl.tracks.find((t) => t.id === child.trackId);
        if (track !== undefined && track.parent_id !== null) return 0;
    }
    if (param === "pitch" || param === "tension") return 0;
    return automationCurvePadValue(kind === "hifigan", param);
}

/** `resolve_param_reference_kind`. */
export const paramReferenceKind = (param: string) =>
    param === "pitch" || param === "dyn" ? "source_curve" : "default_value";

/** `param_authority::canonical_param_key`. */
export function canonicalParamKey(param: string): string {
    if (param === "pitch" || param === "pitch_edit") return "pitch_edit";
    if (param === "tension" || param === "tension_edit") return "tension_edit";
    if (param.startsWith("extra:")) return param;
    return `extra:${param}`;
}

/** `param_authority::is_edited_value` (f32 arithmetic). */
export function isEditedValue(key: string, value: number, defaultValue: number): boolean {
    if (!Number.isFinite(value)) return false;
    if (key === "pitch_edit" || key === "tension_edit") return value !== 0;
    if (key === "extra:dyn") return value >= 0;
    const reference = key === "extra:volume" || key === "extra:breath_gain" ? 1 : defaultValue;
    return Math.abs(f32(value - reference)) > f32(1e-6);
}

/** `encode_param_frames_binary`: "PFB2", count, two reserved words, orig, edit, edited bytes. */
export function encodeParamFramesBinary(
    orig: readonly number[],
    edit: readonly number[],
    edited: readonly boolean[],
): string {
    const count = Math.min(orig.length, edit.length, edited.length);
    const bytes = new Uint8Array(16 + count * 9);
    const view = new DataView(bytes.buffer);
    bytes.set([0x50, 0x46, 0x42, 0x32]);
    view.setUint32(4, count, true);
    for (let i = 0; i < count; i++) {
        view.setFloat32(16 + i * 4, orig[i], true);
        view.setFloat32(16 + count * 4 + i * 4, edit[i], true);
        bytes[16 + count * 8 + i] = edited[i] ? 1 : 0;
    }
    let text = "";
    for (let i = 0; i < bytes.length; i += 0x8000)
        text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return btoa(text);
}

// ── Layout key ───────────────────────────────────────────────────────────────────────────

/** `pitch_analysis::clip_layout_identity`: the id after an ARA tag. */
export function clipLayoutIdentity(id: string): string {
    for (const tag of ["ara-item-", "ara-region-", "ara-clip-"]) {
        const at = id.lastIndexOf(tag);
        if (at >= 0) return id.slice(at + tag.length);
    }
    return id;
}

export const quantizeU32 = (x: number, scale: number) => {
    if (!Number.isFinite(x)) return 0;
    const v = Math.sign(x * scale) * Math.round(Math.abs(x * scale));
    return v <= 0 ? 0 : Math.min(v, 0xffffffff);
};
export const quantizeI64 = (x: number, scale: number) =>
    Number.isFinite(x) ? BigInt(Math.sign(x * scale) * Math.round(Math.abs(x * scale))) : 0n;

/** What a Rust hasher is fed, value by value (integers little-endian). */
export class HashInput {
    private readonly parts: Uint8Array[] = [];

    bytes(values: ArrayLike<number>): void {
        this.parts.push(Uint8Array.from(values));
    }
    text(value: string): void {
        this.parts.push(new TextEncoder().encode(value));
    }
    flag(value: boolean): void {
        this.bytes([value ? 1 : 0]);
    }
    u32(value: number): void {
        this.fixed(4, (view) => view.setUint32(0, value, true));
    }
    i64(value: bigint): void {
        this.fixed(8, (view) => view.setBigInt64(0, value, true));
    }
    u64(value: bigint): void {
        this.fixed(8, (view) => view.setBigUint64(0, value, true));
    }
    private fixed(size: number, write: (view: DataView) => void): void {
        const buffer = new ArrayBuffer(size);
        write(new DataView(buffer));
        this.parts.push(new Uint8Array(buffer));
    }

    done(): Uint8Array {
        const all = new Uint8Array(this.parts.reduce((n, p) => n + p.length, 0));
        let at = 0;
        for (const part of this.parts) {
            all.set(part, at);
            at += part.length;
        }
        return all;
    }
}

/** `pitch_source_projection`: unmuted clips of the root with a source or a pitch reference. */
export function pitchSourceProjection(tl: TimelineState, root: string) {
    return tl.clips.filter(
        (c) =>
            !c.muted &&
            resolveRootTrackId(tl, c.track_id) === root &&
            (c.source_path !== null || clipHasPitchSource(c)),
    );
}

/** `build_root_pitch_layout_key`: blake3 of the frame period and the members' geometry. */
export function rootPitchLayoutKey(tl: TimelineState, root: string): string {
    const hash = new HashInput();
    hash.text("pitch_root_layout_v1");
    hash.u32(quantizeU32(DEFAULT_FRAME_PERIOD_MS, 1000));
    const clips = pitchSourceProjection(tl, root).sort((a, b) => {
        const byStart = a.start_sec < b.start_sec ? -1 : a.start_sec > b.start_sec ? 1 : 0;
        if (byStart !== 0) return byStart;
        const ia = clipLayoutIdentity(a.id);
        const ib = clipLayoutIdentity(b.id);
        return ia < ib ? -1 : ia > ib ? 1 : 0;
    });
    for (const clip of clips) {
        hash.text(clipLayoutIdentity(clip.id));
        hash.u32(quantizeU32(clip.start_sec, 1000));
        hash.u32(quantizeU32(clip.length_sec, 1000));
        hash.u32(quantizeU32(clip.playback_rate, 10000));
        hash.i64(quantizeI64(clip.source_start_sec, 1000));
        hash.u32(quantizeU32(clip.source_end_sec, 1000));
        hash.flag(clip.muted);
        hash.flag(clip.loop_enabled);
        hash.flag(clip.reversed);
    }
    return blake3Hex(hash.done());
}

/** `pitch_ledger::state_of` (`Stale` without its timestamp, as the payload carries it). */
export function originalPitchState(
    entry: { pitch_orig: number[]; pitch_orig_key: string | null; pitch_layout_key: string | null },
    currentLayout: string,
): "absent" | "stale" | "ready" {
    if (entry.pitch_orig.length === 0 || entry.pitch_orig_key === null) return "absent";
    return entry.pitch_layout_key === currentLayout ? "ready" : "stale";
}

// ── Reads ────────────────────────────────────────────────────────────────────────────────

/** `PARAM_FRAMES_HEADROOM`: the cap past the project's frame count. */
const PARAM_FRAMES_HEADROOM = 1 << 20;

export interface FrameWindow {
    orig: number[];
    edit: number[];
    edited: boolean[];
    editSentinel: boolean[] | null;
    truncated: boolean;
}

/**
 * The frame loop of `get_param_frames` for a resolved root whose params exist: `count` frames
 * (capped at the project's frame count plus headroom) from `start`, every `step`-th.
 */
export function readFrameWindow(
    tl: TimelineState,
    root: string,
    param: string,
    start: number,
    frameCount: number,
    stride: number | null,
    withSentinel: boolean,
): FrameWindow {
    const kind = rootKind(tl, root, "hifigan");
    const entry = ensureParamsForRoot(tl, root);
    const reference = paramReferenceValue(tl, kind, param);
    const target = targetParamFrames(tl, DEFAULT_FRAME_PERIOD_MS);
    const requested = Math.max(frameCount, 1);
    const count = Math.min(requested, target + PARAM_FRAMES_HEADROOM);
    const step = Math.max(stride ?? 1, 1);
    const at = (i: number) => start + i * step;
    const orig: number[] = [];
    const edit: number[] = [];
    const edited: boolean[] = [];
    let editSentinel: boolean[] | null = null;
    const userDyn = entry.extra_curves.dyn as number[] | undefined;
    if (param === "pitch") {
        for (let i = 0; i < count; i++) {
            const o = entry.pitch_orig[at(i)] ?? 0;
            const e = entry.pitch_edit[at(i)] ?? 0;
            orig.push(o);
            edit.push(e === 0 && o !== 0 ? o : e);
        }
    } else if (param === "tension") {
        for (let i = 0; i < count; i++) {
            orig.push(reference);
            edit.push(entry.tension_edit[at(i)] ?? reference);
        }
    } else if (param === "dyn") {
        const sentinels: boolean[] = [];
        for (let i = 0; i < count; i++) {
            const o = entry.dyn_orig[at(i)];
            const baseline = o !== undefined && Number.isFinite(o) && o > 0 ? o : 0;
            const user = userDyn?.[at(i)];
            const explicit = user !== undefined && Number.isFinite(user) && user >= 0;
            if (withSentinel) sentinels.push(!explicit);
            orig.push(baseline);
            edit.push(explicit ? user : baseline);
        }
        if (withSentinel) editSentinel = sentinels;
    } else {
        const curve = entry.extra_curves[param] as number[] | undefined;
        for (let i = 0; i < count; i++) {
            orig.push(reference);
            edit.push(curve?.[at(i)] ?? reference);
        }
    }
    const key = canonicalParamKey(param);
    const defaultValue = curveDefaultValue(kind, param);
    for (let i = 0; i < count; i++) {
        const idx = at(i);
        let v: number | undefined;
        if (param === "pitch") v = entry.pitch_edit[idx];
        else if (param === "tension") v = entry.tension_edit[idx];
        else if (param === "dyn") v = userDyn?.[idx];
        else v = (entry.extra_curves[param] as number[] | undefined)?.[idx];
        if (v === undefined) edited.push(false);
        else if (param === "pitch" || param === "tension") edited.push(v !== 0);
        else if (param === "dyn") edited.push(v >= 0 && Number.isFinite(v));
        else edited.push(isEditedValue(key, v, defaultValue));
    }
    return { orig, edit, edited, editSentinel, truncated: count < requested };
}

// ── Writes ───────────────────────────────────────────────────────────────────────────────

/**
 * The array write of `set_param_frames` on a resolved root: frames past the curve's end are
 * dropped (extra curves first grow to the write's end with the reference value). A frame whose
 * `present` flag is false returns to its "no target" value; non-finite values do too; then the
 * per-parameter clamps (pitch 1..127 unless 0, tension ±100, volume 0..2, dyn 0..1 or follow,
 * child formant offsets ±2400 cents). Returns the number of frames written.
 */
export function writeFrames(
    tl: TimelineState,
    root: string,
    param: string,
    start: number,
    values: readonly number[],
    present: readonly boolean[] | null,
): number {
    const kind = rootKind(tl, root);
    const reference = paramReferenceValue(tl, kind, param);
    const entry = ensureParamsForRoot(tl, root);
    const isExtra = param !== "pitch" && param !== "tension";
    if (isExtra) {
        const curve = (entry.extra_curves[param] ??= []);
        while (curve.length < start + values.length) curve.push(reference);
    }
    const dst: number[] =
        param === "pitch"
            ? entry.pitch_edit
            : param === "tension"
              ? entry.tension_edit
              : entry.extra_curves[param];
    const unset = isExtra ? (param === "dyn" ? DYN_FOLLOW_ORIG : reference) : 0;
    const child = parseChildOffsetParam(param);
    let written = 0;
    for (let i = 0; i < values.length; i++) {
        const idx = start + i;
        if (idx >= dst.length) break;
        const isPresent = present === null || present[i] === true;
        const raw = f32(values[i]);
        let v = !isPresent ? unset : Number.isFinite(raw) ? raw : unset;
        if (child?.mode === "formant") v = clampF(v, ...CHILD_FORMANT_RANGE);
        if (param === "pitch") {
            if (v !== 0) v = clampF(v, 1, 127);
        } else if (param === "tension") v = clampF(v, -100, 100);
        else if (param === "volume" || param === "hifigan_volume") v = clampF(v, 0, 2);
        else if (param === "dyn") v = v < 0 ? DYN_FOLLOW_ORIG : clampF(v, 0, DYN_VALUE_MAX);
        dst[idx] = v;
        written += 1;
    }
    if (param === "pitch") entry.pitch_edit_user_modified = entry.pitch_edit.some((v) => v > 0);
    return written;
}

/** `f32::clamp`: NaN stays NaN (only finite values reach it here). */
const clampF = (v: number, lo: number, hi: number) => (v < lo ? lo : v > hi ? hi : v);

/**
 * The body of `restore_param_frames` on a resolved root: pitch frames back to the 0 sentinel
 * (a no-op answering `pending` while there is no original line, which Rust keeps although
 * `ensure_params_for_root` always leaves at least one frame), tension and extra curves to their
 * reference value, dyn to "follow original". Curves are not grown.
 */
export function restoreFrames(
    tl: TimelineState,
    root: string,
    param: string,
    start: number,
    frameCount: number,
): { pending: boolean } {
    const kind = rootKind(tl, root);
    const reference = paramReferenceValue(tl, kind, param);
    const entry = ensureParamsForRoot(tl, root);
    const count = Math.max(frameCount, 1);
    const fill = (curve: number[] | undefined, value: number) => {
        if (curve === undefined) return;
        for (let i = 0; i < count && start + i < curve.length; i++) curve[start + i] = value;
    };
    if (param === "pitch") {
        if (entry.pitch_orig.length === 0) return { pending: true };
        fill(entry.pitch_edit, 0);
        entry.pitch_edit_user_modified = entry.pitch_edit.some((v) => v > 0);
    } else if (param === "tension") fill(entry.tension_edit, reference);
    else if (param === "dyn") fill(entry.extra_curves.dyn, DYN_FOLLOW_ORIG);
    else fill(entry.extra_curves[param], reference);
    return { pending: false };
}
