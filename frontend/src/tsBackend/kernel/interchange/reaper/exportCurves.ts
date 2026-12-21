/**
 * Port of the parameter-line half of `interchange/reaper/export.rs`: the per-clip curve view
 * (`build_clip_export_curves`), the take PITCHENV and the ENVSEG track envelope segments.
 */

import type { Clip, TimelineState, TrackParamsState } from "../../../serde/kernelSchema.gen.ts";
import { clipFrameWindow } from "../../frameGrid.ts";
import { GAIN_MAX } from "../../gain.ts";
import { fmax, totalCmp } from "../../numeric.ts";
import {
    SIMPLIFY_TOLERANCE_PAN,
    SIMPLIFY_TOLERANCE_PITCH,
    SIMPLIFY_TOLERANCE_VOLUME,
    simplifyBreakpoints,
    type UnvoicedFill,
} from "../../pitchBridge.ts";
import { computeClipTakePitchOffsets, takePitchFillPolicy } from "../../pitchExport.ts";
import { TempoTickConverter } from "../../tempoIntegration.ts";
import { resolveRootTrackId } from "../../timeline.ts";
import { itemTimeToTakeEnvU, type ReaperEnvelope } from "./model.ts";
import { hifiPanToReaper } from "./pan.ts";

/** Parameter-line view of an exported clip; every slice starts at the clip start. */
export interface ClipExportCurves {
    frame_period_ms: number;
    /** Per-frame semitone offsets (f32); 0 = no pitch correction. */
    pitch_offset: number[] | null;
    /** Volume multipliers relative to the track fader (default 1.0). */
    volume: number[] | null;
    /** Pan (default 0.0, -1..1). */
    pan: number[] | null;
}

export function emptyClipExportCurves(): ClipExportCurves {
    return { frame_period_ms: 0, pitch_offset: null, volume: null, pan: null };
}

const curveDefault = (key: string) => (key === "pan" ? 0.0 : 1.0);

/**
 * `build_clip_export_curves`: `clip.extra_curves[key]` overrides the root curve per key; the
 * pitch offsets need the root track's Compose switch. `fill` is the configured unvoiced fill.
 */
export function buildClipExportCurves(
    tl: TimelineState,
    clip: Clip,
    fill: UnvoicedFill = "bridge",
): ClipExportCurves {
    const root = resolveRootTrackId(tl, clip.track_id);
    const entry =
        root === null ? undefined : (tl.params_by_root_track[root] as TrackParamsState | undefined);
    const composeEnabled =
        root === null ? false : (tl.tracks.find((t) => t.id === root)?.compose_enabled ?? false);
    const framePeriodMs = entry === undefined ? 5.0 : fmax(entry.frame_period_ms, 0.1);
    const [startFrame, endFrame] = clipFrameWindow(clip.start_sec, clip.length_sec, framePeriodMs);
    const count = endFrame - startFrame;

    const merged = (key: string): number[] | null => {
        const legacy = key === "volume" ? "hifigan_volume" : null;
        const own = clip.extra_curves;
        const override =
            own === null ? undefined : (own[key] ?? (legacy === null ? undefined : own[legacy]));
        const rootCurve =
            entry === undefined
                ? undefined
                : (entry.extra_curves[key] ??
                  (legacy === null ? undefined : entry.extra_curves[legacy]));
        const curve = override ?? rootCurve;
        if (curve === undefined) return null;
        const pad = curveDefault(key);
        return Array.from({ length: count }, (_, i) => curve[startFrame + i] ?? pad);
    };

    return {
        frame_period_ms: framePeriodMs,
        volume: merged("volume"),
        pan: merged("pan"),
        pitch_offset: composeEnabled
            ? computeClipTakePitchOffsets(tl, clip, takePitchFillPolicy(fill, framePeriodMs))
            : null,
    };
}

/** `build_take_pitch_envelope`: the active take's PITCHENV in take time `u`. */
export function buildTakePitchEnvelope(
    curves: ClipExportCurves,
    itemLengthSec: number,
    combinedRate: number,
): ReaperEnvelope | null {
    const values = curves.pitch_offset;
    if (values === null) return null;
    const fp = curves.frame_period_ms > 0.0 ? curves.frame_period_ms : 5.0;
    const samples = values.map((v, i) => [(i * fp) / 1000.0, v] as const);
    const rangeEnd = fmax(itemLengthSec, 1e-6);
    const breakpoints = simplifyBreakpoints(samples, 0.0, rangeEnd, 0.0, SIMPLIFY_TOLERANCE_PITCH);
    if (breakpoints.length === 0) return null;
    const points = breakpoints.map(([t, v]) => [itemTimeToTakeEnvU(t, combinedRate), v, 0.0]);
    const maxAbs = points.reduce((acc, p) => fmax(acc, Math.abs(p[1])), 0.0);
    const ceiled = Math.ceil(maxAbs);
    // `(x.ceil() as i64).clamp(3, 96)`: saturating, NaN -> 0.
    const displayRange = Number.isNaN(ceiled) ? 3 : Math.min(Math.max(ceiled, 3), 96);
    return {
        env_type: "PITCHENV",
        act: [1, -1],
        seg_range: null,
        points,
        def_shape: [0.0, displayRange, -1.0],
    };
}

type EnvSegKey = "volume" | "pan";

/** `build_track_envseg_envelopes`: VOLENV2 (fader x curve) and PANENV2 segments. */
export function buildTrackEnvsegEnvelopes(
    pairs: readonly (readonly [Clip, ClipExportCurves])[],
    trackVolume: number,
    tl: TimelineState,
): ReaperEnvelope[] {
    const converter = TempoTickConverter.forTimeline(tl, tl.bpm);
    const qnAt = (sec: number) => converter.secToQn(sec);
    const out: ReaperEnvelope[] = [];
    buildEnvsegForKey(
        pairs,
        "volume",
        "VOLENV2",
        trackVolume,
        SIMPLIFY_TOLERANCE_VOLUME,
        trackVolume,
        qnAt,
        out,
    );
    buildEnvsegForKey(pairs, "pan", "PANENV2", 0.0, SIMPLIFY_TOLERANCE_PAN, 1.0, qnAt, out);
    return out;
}

function buildEnvsegForKey(
    pairs: readonly (readonly [Clip, ClipExportCurves])[],
    key: EnvSegKey,
    envType: string,
    defaultValue: number,
    tolerance: number,
    volumeFactor: number,
    qnAt: (sec: number) => number,
    out: ReaperEnvelope[],
): void {
    const baseFp = pairs.reduce((acc, [, c]) => fmax(acc, c.frame_period_ms), 5.0);
    const mergeGapSec = baseFp / 1000.0 + 1e-6;

    const entries = pairs.map(([clip, curves]) => {
        const clipStart = fmax(clip.start_sec, 0.0);
        const clipEnd = clipStart + fmax(clip.length_sec, 0.0);
        const curve = key === "volume" ? curves.volume : curves.pan;
        const fp = curves.frame_period_ms > 0.0 ? curves.frame_period_ms : baseFp;
        const samples =
            curve === null
                ? null
                : curve
                      .map((v, i): [number, number] => {
                          const t = clipStart + (i * fp) / 1000.0;
                          const value =
                              key === "volume"
                                  ? clampF64(volumeFactor * v, 0.0, GAIN_MAX)
                                  : hifiPanToReaper(v);
                          return [t, value];
                      })
                      .filter(([t]) => t <= clipEnd + mergeGapSec);
        return { clipStart, clipEnd, samples };
    });
    entries.sort((a, b) => totalCmp(a.clipStart, b.clipStart));

    let group: [number, number][][] = [];
    let groupStart = 0.0;
    let groupEnd = 0.0;
    const flush = () => {
        if (group.length === 0) return;
        const start = groupStart;
        const end = groupEnd;
        const samples = group.flat();
        group = [];
        samples.sort((a, b) => totalCmp(a[0], b[0]));
        const relative = samples.map(([t, v]) => [t - start, v] as const);
        const spanEnd = end - start;
        const breakpoints = simplifyBreakpoints(relative, 0.0, spanEnd, defaultValue, tolerance);
        if (breakpoints.length > 0) {
            out.push({
                env_type: envType,
                act: [1, -1],
                seg_range: [start, start + spanEnd, qnAt(start), qnAt(start + spanEnd)],
                points: breakpoints.map(([t, v]) => [start + t, v, 0, 0, 0, 0, 0, qnAt(start + t)]),
                def_shape: null,
            });
        }
        groupStart = 0.0;
        groupEnd = 0.0;
    };

    for (const { clipStart, clipEnd, samples } of entries) {
        if (samples !== null && samples.length > 0) {
            const contiguous = group.length > 0 && clipStart <= groupEnd + mergeGapSec;
            if (!contiguous) flush();
            if (group.length === 0) {
                groupStart = clipStart;
                groupEnd = clipEnd;
            } else groupEnd = fmax(groupEnd, clipEnd);
            group.push(samples);
        } else flush();
    }
    flush();
}

function clampF64(v: number, lo: number, hi: number): number {
    if (Number.isNaN(v)) return v;
    return v < lo ? lo : v > hi ? hi : v;
}
