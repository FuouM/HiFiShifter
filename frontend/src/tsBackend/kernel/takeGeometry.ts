/**
 * Port of `take_geometry.rs`: the one solver for a take's forward source window (REAPER import,
 * ARA). `TakeGeometry` methods become functions over a plain object.
 */

import { fmax, fmin } from "./numeric.ts";

export const SECTION_MODE_WHOLE_SOURCE = 1;
export const SECTION_MODE_REVERSED = 2;

export function sectionModeReversed(mode: number): boolean {
    return (mode & SECTION_MODE_REVERSED) !== 0;
}

export function sectionModeWholeSource(mode: number): boolean {
    return (mode & SECTION_MODE_WHOLE_SOURCE) !== 0;
}

export interface SourceSection {
    start_sec: number;
    length_sec: number | null;
}

/** `section_from_rpp`: `MODE 1/3` is the whole media, so no section. */
export function sectionFromRpp(
    mode: number,
    startSec: number,
    lengthSec: number | null,
): SourceSection | null {
    if (sectionModeWholeSource(mode)) return null;
    return { start_sec: startSec, length_sec: lengthSec };
}

/** `ForwardWindow`: finite `start <= end`. */
export interface ForwardWindow {
    readonly start: number;
    readonly end: number;
}

export function forwardWindow(start: number, end: number): ForwardWindow | null {
    return Number.isFinite(start) && Number.isFinite(end) && start <= end ? { start, end } : null;
}

export interface TakeGeometry {
    start_offset_sec: number;
    item_length_sec: number;
    play_rate_signed: number;
    media_duration_sec: number | null;
    section: SourceSection | null;
    reversed: boolean | null;
    loop_enabled: boolean;
}

/** `f64::clamp` (NaN stays NaN; Rust panics on `min > max`, this returns `max`). */
function clampF(v: number, lo: number, hi: number): number {
    if (Number.isNaN(v)) return v;
    return v < lo ? lo : v > hi ? hi : v;
}

export function playRateMagnitude(g: TakeGeometry): number {
    return Number.isFinite(g.play_rate_signed) ? fmax(Math.abs(g.play_rate_signed), 0.01) : 1.0;
}

export function consumedSec(g: TakeGeometry): number {
    return fmax(g.item_length_sec, 0.0) * playRateMagnitude(g);
}

function sourceBounds(g: TakeGeometry): [number, number, boolean] {
    const minBound = g.section === null ? 0.0 : fmax(g.section.start_sec, 0.0);
    const maxBound = takeAxisSec(g.section, g.media_duration_sec, null) ?? Infinity;
    return [minBound, maxBound, g.section !== null];
}

export function axisSec(g: TakeGeometry): number | null {
    const [, maxBound] = sourceBounds(g);
    return Number.isFinite(maxBound) ? maxBound : null;
}

function sourceAnchor(
    g: TakeGeometry,
    minBound: number,
    maxBound: number,
    hasSection: boolean,
): number | null {
    if (g.reversed === null) return null;
    const reversed = g.reversed;
    const sectionStart = g.section?.start_sec ?? 0.0;
    const soffsNonneg = fmax(g.start_offset_sec, 0.0);
    let primary: number;
    if (hasSection) primary = reversed ? maxBound - soffsNonneg : sectionStart + soffsNonneg;
    else if (reversed) {
        if (!Number.isFinite(maxBound)) return null;
        primary = maxBound - soffsNonneg;
    } else primary = clampF(g.start_offset_sec, -1_000_000.0, maxBound);

    let anchor =
        hasSection || reversed
            ? clampF(primary, minBound, maxBound)
            : Number.isFinite(primary)
              ? primary
              : 0.0;
    if (hasSection && !reversed) {
        const alt = clampF(soffsNonneg, minBound, maxBound);
        if (maxBound - alt > maxBound - anchor) anchor = alt;
    }
    return anchor;
}

/** `forward_source_window`: `null` when the direction is unknown or the anchor can't be found. */
export function forwardSourceWindow(g: TakeGeometry): ForwardWindow | null {
    const [minBound, maxBound, hasSection] = sourceBounds(g);
    const consumed = consumedSec(g);
    if (g.reversed === null) return null;
    const reversed = g.reversed;
    const anchor = sourceAnchor(g, minBound, maxBound, hasSection);
    if (anchor === null) return null;
    let start: number;
    let end: number;
    if (g.loop_enabled) {
        if (reversed) {
            start = fmin(minBound, anchor);
            end = anchor;
        } else {
            start = anchor;
            end = Number.isFinite(maxBound) ? fmax(maxBound, anchor) : anchor + consumed;
        }
    } else if (reversed) {
        end = anchor;
        start = fmin(fmax(end - consumed, minBound), end);
    } else {
        start = anchor;
        end = anchor + consumed;
    }
    return forwardWindow(start, end);
}

/** `loop_period_sec`: the section length, else the media duration. */
export function loopPeriodSec(g: TakeGeometry): number | null {
    const len = g.section?.length_sec ?? null;
    if (len !== null && Number.isFinite(len) && len > 1e-9) return len;
    const d = g.media_duration_sec;
    return d !== null && Number.isFinite(d) && d > 1e-9 ? d : null;
}

/** `take_axis_sec`: the section end and the first usable duration, whichever is smaller. */
export function takeAxisSec(
    section: SourceSection | null,
    araDuration: number | null,
    decodedDuration: number | null,
): number | null {
    let axis = Infinity;
    if (section !== null) {
        const start = fmax(section.start_sec, 0.0);
        const len = section.length_sec;
        if (len !== null && Number.isFinite(len) && len > 0.0)
            axis = fmin(axis, fmax(start + len, start));
    }
    for (const candidate of [araDuration, decodedDuration]) {
        if (candidate !== null && Number.isFinite(candidate) && candidate > 0.0) {
            axis = fmin(axis, candidate);
            break;
        }
    }
    return Number.isFinite(axis) ? axis : null;
}
