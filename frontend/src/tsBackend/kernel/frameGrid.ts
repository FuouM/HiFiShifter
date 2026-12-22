/**
 * Port of `frame_grid.rs`: the single seconds <-> frames conversion of the project parameter
 * grid. Frame indices are `usize` in Rust; every value here is a non-negative integer.
 */

/** Frame-period floor (ms); `f64::max` keeps 0.1 when the period is NaN. */
function periodMs(framePeriodMs: number): number {
    return Number.isNaN(framePeriodMs) ? 0.1 : Math.max(framePeriodMs, 0.1);
}

/** `frame_at_time`: the nearest frame; negative and non-finite map to 0. */
export function frameAtTime(sec: number, framePeriodMs: number): number {
    const frames = (sec * 1000) / periodMs(framePeriodMs);
    if (!Number.isFinite(frames) || frames <= 0) return 0;
    return Math.round(frames);
}

/** `frame_count_for_length`: round, and any non-zero length takes at least one frame. */
export function frameCountForLength(lengthSec: number, framePeriodMs: number): number {
    const frames = (lengthSec * 1000) / periodMs(framePeriodMs);
    if (!Number.isFinite(frames) || frames <= 0) return 0;
    return Math.max(Math.round(frames), 1);
}

/** `clip_frame_window`: `[start, end)` a clip occupies (positioning semantics). */
export function clipFrameWindow(
    startSec: number,
    lengthSec: number,
    framePeriodMs: number,
): [number, number] {
    const start = frameAtTime(startSec, framePeriodMs);
    return [start, start + frameCountForLength(lengthSec, framePeriodMs)];
}

/** `frame_span_covering`: every frame that intersects `[start, end)` (floor / ceil). */
export function frameSpanCovering(
    startSec: number,
    endSec: number,
    framePeriodMs: number,
): [number, number] {
    const fp = periodMs(framePeriodMs);
    const toFrame = (sec: number) => {
        const frames = (sec * 1000) / fp;
        return Number.isFinite(frames) && frames > 0 ? frames : 0;
    };
    const start = Math.floor(toFrame(startSec));
    const end = Math.ceil(toFrame(endSec));
    return [start, Math.max(end, start)];
}

/** `clip_frame_cover`: the cover span united with the clip's own window (clearing). */
export function clipFrameCover(
    startSec: number,
    lengthSec: number,
    framePeriodMs: number,
): [number, number] {
    const [exactStart, exactEnd] = clipFrameWindow(startSec, lengthSec, framePeriodMs);
    const [coverStart, coverEnd] = frameSpanCovering(startSec, startSec + lengthSec, framePeriodMs);
    return [Math.min(coverStart, exactStart), Math.max(coverEnd, exactEnd)];
}
