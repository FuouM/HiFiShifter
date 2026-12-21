/**
 * Port of `param_blocks/projection.rs`: the single projection from a Clip / Take source domain
 * to project frames and back. Frames are u32 in the kernel; every frame here is a
 * non-negative integer at most `MAX_FRAME`.
 */

import type { Clip, ClipTake, TakeSpan } from "../../serde/kernelSchema.gen.ts";
import { activeTake } from "../clip.ts";
import { midiEffectiveLengthSec } from "../midiTake.ts";
import { asU32, fmax, roundHalfAway, totalCmp } from "../numeric.ts";
import { takeFromClip } from "../take.ts";

export const MAX_FRAME = 1_000_000;
export const SOURCE_EPS = 1e-12;
export const WINDOW_EPS = 1e-9;

export interface ClipProjection {
    clip_id: string;
    take_id: string;
    project_start_sec: number;
    project_length_sec: number;
    source_window_start_sec: number;
    source_window_end_sec: number;
    media_duration_sec: number | null;
    effective_rate: number;
    reversed: boolean;
    loop_enabled: boolean;
    loop_cycle_sec: number | null;
}

export interface ProjectedInterval {
    cycle: number;
    start_frame: number;
    end_frame_exclusive: number;
    cut_start: boolean;
    cut_end: boolean;
}

export interface LoopSpanPart {
    span: TakeSpan;
    cut_start: boolean;
    cut_end: boolean;
}

/** Rust `f64::rem_euclid`. */
export function remEuclid(value: number, modulus: number): number {
    const r = value % modulus;
    return r < 0 ? r + Math.abs(modulus) : r;
}

const u32Add = (a: number, b: number): number => Math.min(a + b, 0xffffffff);

export function windowIntersection(
    span: [number, number],
    window: [number, number],
): [number, number] | null {
    const start = fmax(span[0], window[0]);
    const end = Math.min(span[1], window[1]);
    return end > start + SOURCE_EPS ? [start, end] : null;
}

export function positiveIntervalToFrames(
    start: number,
    end: number,
    visibleEnd: number,
): [number, number] | null {
    if (end > start) return [start, end];
    return start < MAX_FRAME && start < visibleEnd ? [start, start + 1] : null;
}

export function cutFlagsForIntersection(
    span: [number, number],
    window: [number, number],
    reversed: boolean,
): [boolean, boolean] {
    return reversed
        ? [span[1] > window[1] + WINDOW_EPS, span[0] < window[0] - WINDOW_EPS]
        : [span[0] < window[0] - WINDOW_EPS, span[1] > window[1] + WINDOW_EPS];
}

function finitePositive(value: number, fallback: number): number {
    return Number.isFinite(value) && value > 1e-9 ? value : fallback;
}

/** `ClipTake::midi_content_length_sec`. */
export function takeMidiContentLengthSec(take: ClipTake): number | null {
    if (take.midi_take !== null) {
        const length = midiEffectiveLengthSec(take.midi_take);
        if (Number.isFinite(length) && length > 1e-9) return length;
    }
    if (take.midi_note_data === null) return null;
    const end = take.midi_note_data.reduce((acc, n) => fmax(acc, n.end_sec), 0);
    return Number.isFinite(end) && end > 0 ? end : null;
}

function takeMediaDuration(take: ClipTake): number | null {
    const frames = take.duration_frames;
    const rate = take.source_sample_rate;
    if (frames !== null && rate !== null && rate > 0 && frames > 0) return frames / rate;
    const duration = take.duration_sec;
    if (duration !== null && Number.isFinite(duration) && duration > 0) return duration;
    return takeMidiContentLengthSec(take);
}

/** The take a projection reads: the active take, or one built from a take-less clip. */
export function projectionTake(clip: Clip): ClipTake {
    return clip.takes.length === 0 ? takeFromClip(clip, null) : activeTake(clip);
}

/** `ClipProjection::from_clip_take`. */
export function clipProjection(clip: Clip, take: ClipTake): ClipProjection {
    const itemRate = finitePositive(clip.clip_playback_rate, 1);
    const rate = finitePositive(take.playback_rate, 1) * itemRate;
    const span = fmax(fmax(clip.length_sec, 0) * rate, 0);
    let windowStart: number;
    let windowEnd: number;
    if (take.loop_enabled) [windowStart, windowEnd] = [take.source_start_sec, take.source_end_sec];
    else if (take.reversed)
        [windowStart, windowEnd] = [take.source_end_sec - span, take.source_end_sec];
    else [windowStart, windowEnd] = [take.source_start_sec, take.source_start_sec + span];
    const mediaDuration = takeMediaDuration(take);
    let loopCycle: number | null = null;
    if (take.loop_enabled) {
        const period = clip.loop_period_sec;
        const candidate =
            period !== null && Number.isFinite(period) && period > 1e-9
                ? period
                : (mediaDuration ?? Math.abs(take.source_end_sec - take.source_start_sec));
        loopCycle = Number.isFinite(candidate) && candidate > 1e-9 ? candidate : null;
    }
    return {
        clip_id: clip.id,
        take_id: take.id,
        project_start_sec: clip.start_sec,
        project_length_sec: fmax(clip.length_sec, 0),
        source_window_start_sec: windowStart,
        source_window_end_sec: windowEnd,
        media_duration_sec: mediaDuration,
        effective_rate: rate,
        reversed: take.reversed,
        loop_enabled: take.loop_enabled && loopCycle !== null,
        loop_cycle_sec: loopCycle,
    };
}

function loopAnchor(p: ClipProjection): number {
    if (p.reversed)
        return p.media_duration_sec !== null
            ? Math.min(p.source_window_end_sec, p.media_duration_sec)
            : p.source_window_end_sec;
    return p.source_window_start_sec;
}

/** `audible_source_window`. */
export function audibleSourceWindow(p: ClipProjection): [number, number] {
    const span = fmax(fmax(p.project_length_sec, 0) * p.effective_rate, 0);
    let start: number;
    let end: number;
    if (p.loop_enabled) {
        const anchor = loopAnchor(p);
        const cycle = p.loop_cycle_sec ?? 0;
        const media = p.media_duration_sec;
        const wraps = (duration: number): boolean =>
            p.reversed
                ? anchor - cycle < -1e-9 || anchor > duration + 1e-9
                : anchor + cycle > duration + 1e-9 || anchor < -1e-9;
        if (media !== null && media > 1e-9 && (cycle >= media - 1e-9 || wraps(media))) {
            [start, end] = [0, media];
        } else if (cycle > 1e-9 && Number.isFinite(anchor) && anchor >= -1e-9) {
            [start, end] = p.reversed ? [anchor - cycle, anchor] : [anchor, anchor + cycle];
        } else {
            [start, end] = [p.source_window_start_sec, p.source_window_end_sec];
        }
    } else if (p.reversed) {
        [start, end] = [p.source_window_end_sec - span, p.source_window_end_sec];
    } else {
        [start, end] = [p.source_window_start_sec, p.source_window_start_sec + span];
    }
    if (!Number.isFinite(start) || !Number.isFinite(end)) return [0, 0];
    return [Math.min(start, end), Math.max(start, end)];
}

/** `ClipProjection::to_frame`. */
export function toFrame(sec: number, framePeriodMs: number): number {
    const frame = roundHalfAway((sec * 1000) / fmax(framePeriodMs, 0.1));
    if (!Number.isFinite(frame)) return 0;
    return Math.min(Math.max(frame, 0), MAX_FRAME);
}

function visibleFrames(p: ClipProjection, framePeriodMs: number): [number, number] {
    const start = toFrame(p.project_start_sec, framePeriodMs);
    const end = toFrame(p.project_start_sec + p.project_length_sec, framePeriodMs);
    return [start, Math.max(end, start)];
}

function projectNonLoop(p: ClipProjection, sourceSec: number): number {
    return p.reversed
        ? p.project_start_sec + (p.source_window_end_sec - sourceSec) / p.effective_rate
        : p.project_start_sec + (sourceSec - p.source_window_start_sec) / p.effective_rate;
}

/** `project_span`. */
export function projectSpan(
    p: ClipProjection,
    span: TakeSpan,
    framePeriodMsIn: number,
): ProjectedInterval[] {
    const framePeriodMs = fmax(framePeriodMsIn, 0.1);
    const [visibleStart, visibleEnd] = visibleFrames(p, framePeriodMs);
    if (visibleEnd <= visibleStart) return [];
    if (p.loop_enabled) {
        const out = splitLoopSpanParts(p, span).flatMap((part) =>
            projectSpanPart(p, part, framePeriodMs),
        );
        return out.sort(
            (a, b) =>
                a.start_frame - b.start_frame ||
                a.end_frame_exclusive - b.end_frame_exclusive ||
                a.cycle - b.cycle,
        );
    }
    return projectNonLoopInterval(p, span, framePeriodMs, visibleStart, visibleEnd);
}

/** `project_span_part`. */
export function projectSpanPart(
    p: ClipProjection,
    part: LoopSpanPart,
    framePeriodMsIn: number,
): ProjectedInterval[] {
    const framePeriodMs = fmax(framePeriodMsIn, 0.1);
    const [visibleStart, visibleEnd] = visibleFrames(p, framePeriodMs);
    if (visibleEnd <= visibleStart) return [];
    if (!p.loop_enabled) {
        const intervals = projectNonLoopInterval(
            p,
            part.span,
            framePeriodMs,
            visibleStart,
            visibleEnd,
        );
        for (const interval of intervals) {
            interval.cut_start ||= part.cut_start;
            interval.cut_end ||= part.cut_end;
        }
        return intervals;
    }
    const cycleSec = p.loop_cycle_sec;
    if (cycleSec === null || !(cycleSec > 1e-9)) return [];
    const rate = fmax(p.effective_rate, 1e-9);
    const cycleTimelineSec = cycleSec / rate;
    if (cycleTimelineSec <= 1e-9) return [];
    const anchor = loopAnchor(p);
    const phase = p.reversed
        ? remEuclid(anchor - part.span.source_end_sec, cycleSec)
        : remEuclid(part.span.source_start_sec - anchor, cycleSec);
    const widthSec = fmax(part.span.source_end_sec - part.span.source_start_sec, 0);
    const lengthSec = fmax(Math.min(widthSec / rate, fmax((cycleSec - phase) / rate, 0)), 0);
    if (lengthSec <= SOURCE_EPS) return [];
    const clipStart = p.project_start_sec;
    const clipEnd = clipStart + p.project_length_sec;
    const out: ProjectedInterval[] = [];
    let cycle = part.span.cycle;
    let startLocal = phase / rate + cycleTimelineSec * part.span.cycle;
    while (startLocal < p.project_length_sec - WINDOW_EPS && out.length < 20_000) {
        const rawStart = clipStart + startLocal;
        const rawEnd = rawStart + lengthSec;
        const start = Math.max(toFrame(rawStart, framePeriodMs), visibleStart);
        let end = Math.min(toFrame(rawEnd, framePeriodMs), visibleEnd);
        if (
            end <= start &&
            rawEnd > rawStart + SOURCE_EPS &&
            rawStart < clipEnd - WINDOW_EPS &&
            rawEnd > clipStart + WINDOW_EPS &&
            start < visibleEnd
        )
            end = Math.min(u32Add(start, 1), visibleEnd);
        if (end > start)
            out.push({
                cycle,
                start_frame: start,
                end_frame_exclusive: end,
                cut_start: part.cut_start || rawStart < clipStart - WINDOW_EPS,
                cut_end: part.cut_end || rawEnd > clipEnd + WINDOW_EPS,
            });
        startLocal += cycleTimelineSec;
        cycle = u32Add(cycle, 1);
    }
    return out;
}

function projectNonLoopInterval(
    p: ClipProjection,
    span: TakeSpan,
    framePeriodMs: number,
    visibleStart: number,
    visibleEnd: number,
): ProjectedInterval[] {
    const window = audibleSourceWindow(p);
    const hit = windowIntersection([span.source_start_sec, span.source_end_sec], window);
    if (hit === null) return [];
    const a = projectNonLoop(p, hit[0]);
    const b = projectNonLoop(p, hit[1]);
    const start = Math.max(toFrame(Math.min(a, b), framePeriodMs), visibleStart);
    const end = Math.min(toFrame(Math.max(a, b), framePeriodMs), visibleEnd);
    const frames = positiveIntervalToFrames(start, end, visibleEnd);
    if (frames === null) return [];
    const [cutStart, cutEnd] = cutFlagsForIntersection(
        [span.source_start_sec, span.source_end_sec],
        window,
        p.reversed,
    );
    return [
        {
            cycle: 0,
            start_frame: frames[0],
            end_frame_exclusive: frames[1],
            cut_start: cutStart,
            cut_end: cutEnd,
        },
    ];
}

/** `source_at_projected_frame`: frame -> source seconds as a local affine map. */
export function sourceAtProjectedFrame(
    p: ClipProjection,
    frame: number,
    cycle: number,
    framePeriodMs: number,
): number | null {
    const projectSec = (frame * fmax(framePeriodMs, 0.1)) / 1000;
    const localSec = projectSec - p.project_start_sec;
    if (localSec < -1e-9 || localSec > p.project_length_sec + 1e-9) return null;
    const rate = fmax(p.effective_rate, 1e-9);
    if (p.loop_enabled) {
        if (p.loop_cycle_sec === null) return null;
        const cycleTimelineSec = p.loop_cycle_sec / rate;
        const offsetSec = localSec - cycle * cycleTimelineSec;
        const anchor = loopAnchor(p);
        let source = p.reversed ? anchor - offsetSec * rate : anchor + offsetSec * rate;
        const media = p.media_duration_sec;
        if (media !== null && media > 1e-9) {
            if (source < -1e-9 || source > media + 1e-9) source = remEuclid(source, media);
            else if (Math.abs(source - media) <= 1e-9) source = media;
        }
        return Number.isFinite(source) ? source : null;
    }
    const source = p.reversed
        ? p.source_window_end_sec - localSec * rate
        : p.source_window_start_sec + localSec * rate;
    return Number.isFinite(source) ? source : null;
}

/** `normalize_loop_span`. */
export function normalizeLoopSpan(p: ClipProjection, span: TakeSpan): TakeSpan[] {
    return splitLoopSpanParts(p, span).map((part) => part.span);
}

const cloneSpan = (span: TakeSpan): TakeSpan => ({ ...span });
const clonePart = (part: LoopSpanPart): LoopSpanPart => ({ ...part, span: cloneSpan(part.span) });

function markLowEdgeCut(part: LoopSpanPart, reversed: boolean): void {
    if (reversed) part.cut_end = true;
    else part.cut_start = true;
}

function markHighEdgeCut(part: LoopSpanPart, reversed: boolean): void {
    if (reversed) part.cut_start = true;
    else part.cut_end = true;
}

/** `split_loop_span_parts`: fragments that each live inside one loop cycle. */
export function splitLoopSpanParts(p: ClipProjection, span: TakeSpan): LoopSpanPart[] {
    const whole = (): LoopSpanPart[] => [
        { span: cloneSpan(span), cut_start: false, cut_end: false },
    ];
    if (!p.loop_enabled) return whole();
    const cycleSec = p.loop_cycle_sec;
    if (cycleSec === null || !(cycleSec > 1e-9)) return whole();
    if (!Number.isFinite(span.source_start_sec) || !Number.isFinite(span.source_end_sec)) return [];
    const width = span.source_end_sec - span.source_start_sec;
    if (width <= SOURCE_EPS) return [];
    const md = p.media_duration_sec;
    const media = md !== null && Number.isFinite(md) && md > WINDOW_EPS ? md : cycleSec;
    const anchor = loopAnchor(p);
    const out: LoopSpanPart[] = [];
    if (width > cycleSec + WINDOW_EPS) {
        let start = span.source_start_sec;
        let cycle = span.cycle;
        let index = 0;
        while (start < span.source_end_sec - SOURCE_EPS && index < 20_000) {
            const end = Math.min(start + cycleSec, span.source_end_sec);
            const last = end >= span.source_end_sec - SOURCE_EPS;
            const [cutStart, cutEnd] = p.reversed ? [!last, index > 0] : [index > 0, !last];
            const chunk = {
                ...cloneSpan(span),
                cycle,
                source_start_sec: start,
                source_end_sec: end,
            };
            out.push(
                ...splitLoopPiece(
                    p,
                    { span: chunk, cut_start: cutStart, cut_end: cutEnd },
                    media,
                    anchor,
                ),
            );
            start = end;
            cycle = u32Add(cycle, 1);
            index += 1;
        }
    } else {
        out.push(
            ...splitLoopPiece(
                p,
                { span: cloneSpan(span), cut_start: false, cut_end: false },
                media,
                anchor,
            ),
        );
    }
    // A stable sort, as `sort_by`.
    return out.sort(
        (a, b) =>
            totalCmp(a.span.source_start_sec, b.span.source_start_sec) ||
            totalCmp(a.span.source_end_sec, b.span.source_end_sec) ||
            a.span.cycle - b.span.cycle,
    );
}

function splitLoopPiece(
    p: ClipProjection,
    part: LoopSpanPart,
    media: number,
    anchor: number,
): LoopSpanPart[] {
    const reversed = p.reversed;
    const queue: LoopSpanPart[] = [part];
    const wrapped: LoopSpanPart[] = [];
    let guard = 0;
    for (let current = queue.pop(); current !== undefined; current = queue.pop()) {
        guard += 1;
        // The kernel logs the dropped fragments here; only degenerate input reaches it.
        if (guard > 20_000) break;
        const lo = current.span.source_start_sec;
        const hi = current.span.source_end_sec;
        if (hi <= lo + SOURCE_EPS) continue;
        if (lo < -WINDOW_EPS) {
            if (hi <= WINDOW_EPS) {
                current.span.source_start_sec = media + lo;
                current.span.source_end_sec = media + hi;
                queue.push(current);
            } else {
                const tail = clonePart(current);
                tail.span.source_start_sec = media + lo;
                tail.span.source_end_sec = media;
                markHighEdgeCut(tail, reversed);
                const head = current;
                head.span.source_start_sec = 0;
                head.span.source_end_sec = hi;
                markLowEdgeCut(head, reversed);
                queue.push(tail, head);
            }
        } else if (lo >= media - WINDOW_EPS) {
            current.span.source_start_sec = lo - media;
            current.span.source_end_sec = hi - media;
            queue.push(current);
        } else if (hi > media + WINDOW_EPS) {
            const tail = clonePart(current);
            tail.span.source_end_sec = media;
            markHighEdgeCut(tail, reversed);
            const head = current;
            head.span.source_start_sec = 0;
            head.span.source_end_sec = hi - media;
            markLowEdgeCut(head, reversed);
            queue.push(tail, head);
        } else {
            wrapped.push(current);
        }
    }
    const out: LoopSpanPart[] = [];
    for (const piece of wrapped) {
        const lo = piece.span.source_start_sec;
        const hi = piece.span.source_end_sec;
        if (lo < anchor - WINDOW_EPS && hi > anchor + WINDOW_EPS) {
            const left = clonePart(piece);
            left.span.source_end_sec = anchor;
            markHighEdgeCut(left, reversed);
            const right = piece;
            right.span.source_start_sec = anchor;
            markLowEdgeCut(right, reversed);
            out.push(left, right);
        } else {
            out.push(piece);
        }
    }
    return out;
}

/** `source_width_to_frames`. */
export function sourceWidthToFrames(
    p: ClipProjection,
    widthSec: number,
    framePeriodMs: number,
): number {
    const frames = (fmax(widthSec, 0) * 1000) / fmax(framePeriodMs, 0.1) / p.effective_rate;
    return Math.min(Math.max(roundHalfAway(frames), 0), MAX_FRAME);
}

/** Rust `(x).round() as u32` for a frame position computed from seconds. */
export function secToFrameU32(sec: number, framePeriodMs: number): number {
    return asU32(roundHalfAway((fmax(sec, 0) * 1000) / fmax(framePeriodMs, 0.1)));
}
