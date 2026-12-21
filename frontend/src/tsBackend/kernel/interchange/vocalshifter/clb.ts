/**
 * Port of the VocalShifter clipboard: `hifishifter_clipboard::vocalshifter` (finding the newest
 * clipboard file in VocalShifter's temp folder, parsing `.clb` parameter records) and the
 * parameter-line half of the app's `commands/vocalshifter_clipboard.rs` (writing the points
 * into the selected root's `pitch_edit` or an extra curve, aligned to the parameter selection).
 * The project half (`.clb.vshp` / `.clb.vsp`) is `importVspClipboard` in `./clipboard.ts`.
 */

import type { TimelineState } from "../../../serde/kernelSchema.gen.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "../../defaults.ts";
import type { HostFs, PathOps } from "../../host.ts";
import { ensureParamsForRoot } from "../../linkedParams.ts";
import { f32, fmax } from "../../numeric.ts";
import type { ParamSelectionWindow } from "../../paramSelection.ts";
import { resolveRootTrackId } from "../../timeline.ts";
import { roundHalfAway } from "../rustText.ts";

/** `.clb` records: 0x80 bytes, 16 little-endian f64. */
const RECORD_SIZE = 0x80;
const CENTS_TO_MIDI = 1.0 / 100.0;
/** `MAX_CLIPBOARD_BYTES`: 64 MiB. */
export const MAX_CLIPBOARD_BYTES = 64 * 1024 * 1024;

/** `VsClipboardKind::as_str`. */
export type VsClipboardKind = "pitch_data" | "project";

/** `VsClipboardError::code` and the app's `ErrorCode`s of the paste. */
export const CLB_ERROR = {
    notFound: "clipboard_not_found",
    ioError: "clipboard_io_error",
    invalidFormat: "clipboard_invalid_format",
    noPitchLineSelected: "no_pitch_line_selected",
    paramsMissing: "params_missing",
    paramNotApplicable: "param_not_applicable",
} as const;

/** `VsClipboardPoint`. */
export interface VsClipboardPoint {
    time_sec: number;
    disabled: boolean;
    /** f32. */
    midi_pitch: number;
    /** FRM: cents from the original formant. */
    formant_cents: number;
    /** VOL: gain factor. */
    volume: number;
    /** PAN: -1 left .. 1 right. */
    pan: number;
    /** DYN: the dynamics edit factor. */
    dyn_edit: number;
    /** BRE: raw breathiness. */
    breathiness: number;
}

type Result<T> = { ok: true; value: T } | { ok: false; error: string };

/** `CANDIDATES`: the newest of these wins. */
const CANDIDATES: ReadonlyArray<readonly [string, VsClipboardKind]> = [
    ["vocalshifter_tr.clb.vshp", "project"],
    ["vocalshifter_le_tr.clb.vshp", "project"],
    ["vocalshifter_tr.clb.vsp", "project"],
    ["vocalshifter_le_tr.clb.vsp", "project"],
    ["vocalshifter_id.clb", "pitch_data"],
    ["vocalshifter_le_id.clb", "pitch_data"],
];

/** `find_latest_in`: the newest candidate file in VocalShifter's temp folder. */
export async function findLatestClipboard(
    fs: HostFs,
    paths: PathOps,
    dir: string,
): Promise<Result<{ path: string; kind: VsClipboardKind }>> {
    if (!(await fs.exists(dir)) || (await fs.isFile(dir)))
        return { ok: false, error: CLB_ERROR.notFound };
    let best: { path: string; kind: VsClipboardKind; mtime: number } | null = null;
    for (const [name, kind] of CANDIDATES) {
        const path = paths.join(dir, name);
        if (!(await fs.isFile(path))) continue;
        const mtime = (await fs.stat(path))?.mtimeSec ?? 0;
        if (best === null || mtime > best.mtime) best = { path, kind, mtime };
    }
    return best === null
        ? { ok: false, error: CLB_ERROR.notFound }
        : { ok: true, value: { path: best.path, kind: best.kind } };
}

/** `parse_bytes`: the `.clb` record stream. */
export function parseClbBytes(data: Uint8Array): Result<VsClipboardPoint[]> {
    if (data.length % RECORD_SIZE !== 0) return { ok: false, error: CLB_ERROR.invalidFormat };
    const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
    const out: VsClipboardPoint[] = [];
    for (let at = 0; at < data.length; at += RECORD_SIZE) {
        const f64 = (offset: number) => view.getFloat64(at + offset, true);
        out.push({
            time_sec: f64(0),
            disabled: Math.abs(f64(8) - 1.0) < 1e-9,
            midi_pitch: f32(f64(16) * CENTS_TO_MIDI),
            formant_cents: f64(24),
            volume: f64(32),
            pan: f64(40),
            dyn_edit: f64(48),
            breathiness: f64(64),
        });
    }
    return { ok: true, value: out };
}

/** `parse`: a `.clb` file within the size budget. */
export async function parseClbFile(fs: HostFs, path: string): Promise<Result<VsClipboardPoint[]>> {
    const stat = await fs.stat(path);
    if (stat === null) return { ok: false, error: CLB_ERROR.ioError };
    if (stat.size > MAX_CLIPBOARD_BYTES) return { ok: false, error: CLB_ERROR.invalidFormat };
    const data = await fs.readRange(path, 0, stat.size);
    if (data === null) return { ok: false, error: CLB_ERROR.ioError };
    return parseClbBytes(data);
}

const usable = (t: number) => Number.isFinite(t) && t >= 0;

/**
 * `clipboard_offset_frames`: from the clipboard's earliest time to the first selected frame. A
 * time that does not convert to a frame (overflow) counts as 0 frames instead of dropping the
 * whole paste.
 */
export function clipboardOffsetFrames(
    points: readonly VsClipboardPoint[],
    framePeriodMs: number,
    selStart: number,
): number {
    const minTime = points
        .filter((p) => usable(p.time_sec))
        .reduce((m, p) => Math.min(m, p.time_sec), Number.MAX_VALUE);
    let minFrame = 0;
    if (minTime < Number.MAX_VALUE && framePeriodMs > 0) {
        const raw = (minTime * 1000) / framePeriodMs;
        // `isize::MAX as f64` is 2^63.
        if (Number.isFinite(raw) && raw >= 0 && raw <= 2 ** 63) minFrame = roundHalfAway(raw);
    }
    return selStart - minFrame;
}

/** The frame a point lands on, or null when it is skipped. */
function frameOf(p: VsClipboardPoint, framePeriodMs: number, offset: number): number | null {
    if (!usable(p.time_sec)) return null;
    const idxF = (p.time_sec * 1000) / framePeriodMs;
    if (!(Number.isFinite(idxF) && idxF >= 0)) return null;
    const idx = roundHalfAway(idxF) + offset;
    return idx >= 0 ? idx : null;
}

/** `v.clamp(1.0, 127.0)` on an f32. */
const clampPitch = (v: number) => Math.min(Math.max(v, 1), 127);

/** `a + (b - a) * t` in f32, `t = (idx - idxA) / span`. */
function lerpF32(a: number, b: number, idx: number, idxA: number, span: number): number {
    const t = f32(f32(idx - idxA) / f32(span));
    return f32(a + f32(f32(b - a) * t));
}

export type ClbPasteReply =
    { ok: true; updated: number; filled: number } | { ok: false; error: string };

/**
 * `paste_clb_pitch_data`: `.clb` points into the selected track's root, `pitch_edit` for
 * `pitch` (the default) or an extra curve. `checkpoint` runs where the Rust command takes its
 * `param_paste` undo step: after the root's params are ensured, before any write (and before a
 * parameter that does not apply is refused).
 */
export function pasteClbPoints(
    tl: TimelineState,
    points: readonly VsClipboardPoint[],
    window: ParamSelectionWindow,
    activeParam: string | null,
    checkpoint: () => void,
): ClbPasteReply {
    const selected = tl.selected_track_id;
    if (selected === null) return { ok: false, error: CLB_ERROR.noPitchLineSelected };
    const root = resolveRootTrackId(tl, selected);
    if (root === null) return { ok: false, error: CLB_ERROR.noPitchLineSelected };
    ensureParamsForRoot(tl, root);
    const framePeriodMs = fmax(DEFAULT_FRAME_PERIOD_MS, 0.1);
    checkpoint();

    const requested = activeParam ?? "pitch";
    // The legacy NSF-HiFiGAN name of the common volume.
    const param = requested === "hifigan_volume" ? "volume" : requested;
    if (param !== "pitch") return pasteClbParam(tl, root, points, param, window, framePeriodMs);

    const entry = tl.params_by_root_track[root];
    if (entry === undefined) return { ok: false, error: CLB_ERROR.paramsMissing };
    const offset =
        window.origin === null ? 0 : clipboardOffsetFrames(points, framePeriodMs, window.origin);

    // One value per frame, the last point wins.
    const framePoints = new Map<number, [boolean, number]>();
    for (const p of points) {
        const idx = frameOf(p, framePeriodMs, offset);
        if (idx === null || !window.allows(idx) || idx >= entry.pitch_edit.length) continue;
        const v = Number.isFinite(p.midi_pitch) ? p.midi_pitch : 0;
        framePoints.set(idx, [p.disabled, v === 0 ? 0 : clampPitch(v)]);
    }
    const ordered = [...framePoints.entries()]
        .sort((a, b) => a[0] - b[0])
        .map(([idx, [disabled, pitch]]) => ({ idx, disabled, pitch }));

    // Anchors: a disabled point restores the original line, an enabled one writes the edit.
    for (const { idx, disabled, pitch } of ordered)
        entry.pitch_edit[idx] = disabled ? (entry.pitch_orig[idx] ?? 0) : pitch;
    // Frames between two voiced enabled anchors are interpolated (no sawtooth back to the
    // original line in stretched regions), except in selection gaps.
    let filled = 0;
    for (let i = 0; i + 1 < ordered.length; i++) {
        const a = ordered[i];
        const b = ordered[i + 1];
        if (b.idx <= a.idx + 1 || a.disabled || b.disabled) continue;
        if (!(a.pitch > 0 && b.pitch > 0)) continue;
        const span = b.idx - a.idx;
        for (let idx = a.idx + 1; idx < b.idx; idx++) {
            if (!window.allows(idx)) continue;
            entry.pitch_edit[idx] = clampPitch(lerpF32(a.pitch, b.pitch, idx, a.idx, span));
            filled++;
        }
    }
    if (ordered.length > 0 || filled > 0) entry.pitch_edit_user_modified = true;
    return { ok: true, updated: ordered.length, filled };
}

/**
 * `paste_clb_vslib_param`: a non-pitch parameter into the root's extra curve. Volume, pan and
 * dynamics apply to every track; formant to vslib and NSF-HiFiGAN roots; the rest to vslib.
 */
function pasteClbParam(
    tl: TimelineState,
    root: string,
    points: readonly VsClipboardPoint[],
    param: string,
    window: ParamSelectionWindow,
    framePeriodMs: number,
): ClbPasteReply {
    const algo = tl.tracks.find((t) => t.id === root)?.pitch_analysis_algo;
    const supported =
        param === "volume" || param === "pan" || param === "dyn"
            ? true
            : param === "formant_shift_cents"
              ? algo === "VocalShifterVslib" || algo === "NsfHifiganOnnx"
              : algo === "VocalShifterVslib";
    if (!supported) return { ok: false, error: CLB_ERROR.paramNotApplicable };
    const entry = tl.params_by_root_track[root];
    if (entry === undefined) return { ok: false, error: CLB_ERROR.paramsMissing };

    const total = entry.pitch_edit.length;
    // `dyn`'s "no data" value is the keep-original sentinel 1.0, like volume.
    const pad = param === "volume" || param === "dyn" ? 1 : 0;
    const curve = (entry.extra_curves[param] ??= Array<number>(total).fill(pad));
    while (curve.length < total) curve.push(pad);

    const offset =
        window.origin === null ? 0 : clipboardOffsetFrames(points, framePeriodMs, window.origin);
    const values = new Map<number, number>();
    for (const p of points) {
        const idx = frameOf(p, framePeriodMs, offset);
        if (idx === null || !window.allows(idx) || idx >= total) continue;
        let v: number;
        if (param === "formant_shift_cents") {
            // A disabled point applies no pitch or formant offset.
            if (p.disabled) continue;
            v = p.formant_cents;
        } else if (param === "volume") v = p.volume;
        else if (param === "pan") v = p.pan;
        // The clipboard has dynEdit only (no dynOrg), so it is written as is.
        else if (param === "dyn") v = p.dyn_edit;
        else if (param === "breathiness") v = p.breathiness;
        else continue;
        values.set(idx, f32(v));
    }
    const ordered = [...values.entries()].sort((a, b) => a[0] - b[0]);
    for (const [idx, v] of ordered) curve[idx] = v;
    let filled = 0;
    for (let i = 0; i + 1 < ordered.length; i++) {
        const [idxA, a] = ordered[i];
        const [idxB, b] = ordered[i + 1];
        if (idxB <= idxA + 1) continue;
        const span = idxB - idxA;
        for (let idx = idxA + 1; idx < idxB; idx++) {
            if (!window.allows(idx)) continue;
            curve[idx] = lerpF32(a, b, idx, idxA, span);
            filled++;
        }
    }
    return { ok: true, updated: ordered.length, filled };
}
