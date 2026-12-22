/**
 * Ports of `note_blocks::source_note_spans`, `param_blocks/base.rs` (base blocks from Take
 * analysis) and `param_blocks/layout.rs` (the view's layout key).
 */

import type {
    BlockLabel,
    Clip,
    ClipTake,
    MidiNoteEvent,
    TakeSpan,
    TimelineState,
} from "../../serde/kernelSchema.gen.ts";
import { blake3Hex } from "../blake3.ts";
import { flattenWith } from "../midiEdit.ts";
import { compareCodePoints, roundHalfAway, totalCmp } from "../numeric.ts";
import { sourceEventId } from "../payload.ts";
import { resolveRootTrackId } from "../timeline.ts";
import {
    audibleSourceWindow,
    clipProjection,
    projectionTake,
    projectSpanPart,
    splitLoopSpanParts,
    type ClipProjection,
    type ProjectedInterval,
} from "./projection.ts";

export interface NoteBlockSpan {
    start_sec: number;
    end_sec: number;
    midi_note: number | null;
    event_id: string | null;
}

export interface BaseBlock {
    id: string;
    span: TakeSpan;
    z_order: number;
    projected: ProjectedInterval[];
    rate: number;
    projection: ClipProjection;
    note: number | null;
    event_id: string | null;
}

/** `ClipTake::pitch_source_notes`. */
export function takePitchSourceNotes(take: ClipTake): MidiNoteEvent[] | null {
    if (take.midi_take !== null)
        return take.midi_take.pitch_source.enabled
            ? flattenWith(take.midi_take, take.midi_take.pitch_source.options)
            : null;
    return take.midi_note_data === null ? null : structuredClone(take.midi_note_data);
}

/** `note_blocks::source_note_spans`: syllable analysis, then GAME baseline, then MIDI notes. */
export function sourceNoteSpans(take: ClipTake): [NoteBlockSpan[], BlockLabel] | null {
    const analyzed = (
        spans: {
            start_sec: number;
            end_sec: number;
            midi_note: number | null;
            event_id: string | null;
        }[],
    ): NoteBlockSpan[] =>
        spans.map((s) => ({
            start_sec: s.start_sec,
            end_sec: s.end_sec,
            midi_note: s.midi_note,
            event_id: s.event_id ?? sourceEventId(s.start_sec, s.end_sec),
        }));
    const analysis = take.syllable_analysis;
    if (analysis !== null && analysis.source_spans_sec.length > 0)
        return [analyzed(analysis.source_spans_sec), "Syllable"];
    const baseline = take.game_block_baseline;
    if (baseline !== null && baseline.source_spans_sec.length > 0)
        return [analyzed(baseline.source_spans_sec), "GameBaseline"];
    const notes = takePitchSourceNotes(take);
    if (notes !== null && notes.length > 0)
        return [
            notes
                .filter((n) => n.end_sec > n.start_sec)
                .map((n) => ({
                    start_sec: n.start_sec,
                    end_sec: n.end_sec,
                    midi_note: n.note,
                    event_id: sourceEventId(n.start_sec, n.end_sec),
                })),
            "MidiNote",
        ];
    return null;
}

/** `clip_layer_order`: start ascending, ties by id. */
export function clipLayerOrder(a: Clip, b: Clip): number {
    if (Math.abs(a.start_sec - b.start_sec) > 1e-9) return totalCmp(a.start_sec, b.start_sec);
    return compareCodePoints(a.id, b.id);
}

/** Clips of a root group in layer order. */
export function rootClips(tl: TimelineState, root: string): Clip[] {
    return tl.clips.filter((c) => resolveRootTrackId(tl, c.track_id) === root).sort(clipLayerOrder);
}

/** Rust `format!("{:08}", v)` for an i64. */
function pad08(v: number): string {
    const digits = Math.abs(v)
        .toString()
        .padStart(v < 0 ? 7 : 8, "0");
    return v < 0 ? `-${digits}` : digits;
}

const millis = (sec: number): number => roundHalfAway(sec * 1000);

function stableId(take: ClipTake, clip: Clip, span: TakeSpan): string {
    const identity = `${take.id}|${clip.id}|${span.cycle}|${pad08(millis(span.source_start_sec))}|${pad08(millis(span.source_end_sec))}|${span.label}`;
    return `base:${blake3Hex(new TextEncoder().encode(identity))}`;
}

function normalizedSpans(spans: NoteBlockSpan[]): NoteBlockSpan[] {
    const sorted = spans
        .filter(
            (s) =>
                Number.isFinite(s.start_sec) &&
                Number.isFinite(s.end_sec) &&
                s.end_sec > s.start_sec,
        )
        .sort((a, b) => totalCmp(a.start_sec, b.start_sec) || totalCmp(a.end_sec, b.end_sec));
    const out: NoteBlockSpan[] = [];
    for (const original of sorted) {
        const span = { ...original };
        const last = out[out.length - 1];
        if (last !== undefined && span.start_sec < last.end_sec - 1e-9)
            span.start_sec = last.end_sec;
        if (span.end_sec > span.start_sec + 1e-9) out.push(span);
    }
    return out;
}

/** `base_blocks_for_root`. */
export function baseBlocksForRoot(
    tl: TimelineState,
    root: string,
    framePeriodMs: number,
): BaseBlock[] {
    const out: BaseBlock[] = [];
    rootClips(tl, root).forEach((clip, zOrder) => {
        const take = projectionTake(clip);
        const source = sourceNoteSpans(take);
        if (source === null) return;
        const [rawSpans, label] = source;
        const projection = clipProjection(clip, take);
        const window = audibleSourceWindow(projection);
        const spans = normalizedSpans(rawSpans);
        let first = spans.findIndex((s) => !(s.end_sec <= window[0] + 1e-9));
        if (first < 0) first = spans.length;
        for (let index = first; index < spans.length; index++) {
            const normalized = spans[index];
            if (normalized.start_sec >= window[1] - 1e-9) break;
            const identity = `span:${take.id}:${index}:${pad08(millis(normalized.start_sec))}`;
            const baseSpan: TakeSpan = {
                clip_id: clip.id,
                take_id: take.id,
                cycle: 0,
                source_start_sec: normalized.start_sec,
                source_end_sec: normalized.end_sec,
                syllable_id: identity,
                label,
            };
            const parts = splitLoopSpanParts(projection, baseSpan);
            parts.forEach((part, partIndex) => {
                const syllableId = parts.length > 1 ? `${identity}:part${partIndex}` : identity;
                for (const interval of projectSpanPart(projection, part, framePeriodMs)) {
                    if (interval.cycle < part.span.cycle) continue;
                    const cycleSpan = {
                        ...part.span,
                        cycle: interval.cycle,
                        syllable_id: syllableId,
                    };
                    out.push({
                        id: stableId(take, clip, cycleSpan),
                        span: cycleSpan,
                        z_order: zOrder,
                        projected: [interval],
                        rate: projection.effective_rate,
                        projection,
                        note: normalized.midi_note,
                        event_id: normalized.event_id,
                    });
                }
            });
        }
    });
    return out;
}

/** `analysis_window_status` (pitch_analysis/syllable.rs). */
function analysisWindowStatus(
    analyzed: readonly number[],
    window: [number, number],
    hasSpans: boolean,
): "missing" | "current" | "stale" {
    if (!hasSpans) return "missing";
    return window[0] >= analyzed[0] - 1e-6 && window[1] <= analyzed[1] + 1e-6 ? "current" : "stale";
}

/** `root_analysis_pending`: an audio clip of the root still waits for syllable analysis. */
export function rootAnalysisPending(tl: TimelineState, root: string): boolean {
    return tl.clips.some((clip) => {
        if (resolveRootTrackId(tl, clip.track_id) !== root) return false;
        const take = projectionTake(clip);
        const notes = takePitchSourceNotes(take);
        const analysis = take.syllable_analysis;
        return (
            clip.source_path !== null &&
            (notes === null || notes.length === 0) &&
            (analysis === null ||
                analysisWindowStatus(
                    analysis.analyzed_window_sec,
                    audibleSourceWindow(clipProjection(clip, take)),
                    analysis.source_spans_sec.length > 0,
                ) !== "current")
        );
    });
}

/** Little-endian byte sink for blake3 keys. */
class Bytes {
    private readonly parts: number[] = [];
    private readonly scratch = new DataView(new ArrayBuffer(8));

    text(s: string): void {
        this.parts.push(...new TextEncoder().encode(s));
    }
    raw(...bytes: number[]): void {
        this.parts.push(...bytes);
    }
    private take(n: number): void {
        for (let i = 0; i < n; i++) this.parts.push(this.scratch.getUint8(i));
    }
    f64(v: number): void {
        this.scratch.setFloat64(0, v, true);
        this.take(8);
    }
    f32(v: number): void {
        this.scratch.setFloat32(0, v, true);
        this.take(4);
    }
    u32(v: number): void {
        this.scratch.setUint32(0, v >>> 0, true);
        this.take(4);
    }
    u64(v: number): void {
        this.scratch.setBigUint64(0, BigInt.asUintN(64, BigInt(v)), true);
        this.take(8);
    }
    hex(): string {
        return blake3Hex(Uint8Array.from(this.parts));
    }
}

/** `layout_key`: every clip / take input that changes the projection. */
export function layoutKey(tl: TimelineState, root: string, framePeriodMs: number): string {
    const h = new Bytes();
    h.text("param_blocks_layout_v1");
    h.u32(Math.min(roundHalfAway(Math.max(framePeriodMs, 0.1) * 1000), 0xffffffff));
    h.text(root);
    for (const clip of rootClips(tl, root)) {
        h.text(clip.id);
        h.f64(clip.start_sec);
        h.f64(clip.length_sec);
        h.f64(clip.duration_sec ?? 0);
        h.f64(clip.clip_playback_rate);
        h.raw(clip.reversed ? 1 : 0, clip.loop_enabled ? 1 : 0);
        h.f64(clip.loop_period_sec ?? 0);
        const take = projectionTake(clip);
        h.text(take.id);
        h.f64(take.source_start_sec);
        h.f64(take.source_end_sec);
        h.f64(take.playback_rate);
        h.raw(take.reversed ? 1 : 0, take.loop_enabled ? 1 : 0);
        h.f64(take.duration_sec ?? 0);
        h.u64(take.duration_frames ?? 0);
        h.u32(take.source_sample_rate ?? 0);
        const spansOf = (
            spans: { start_sec: number; end_sec: number; midi_note: number | null }[],
        ) => {
            for (const span of spans) {
                h.f64(span.start_sec);
                h.f64(span.end_sec);
                h.f32(span.midi_note ?? Number.NaN);
            }
        };
        const analysis = take.syllable_analysis;
        if (analysis !== null) {
            h.text(analysis.algorithm);
            h.u32(analysis.algorithm_version);
            h.text(analysis.source_digest);
            h.f64(analysis.analyzed_window_sec[0]);
            h.f64(analysis.analyzed_window_sec[1]);
            spansOf(analysis.source_spans_sec);
        }
        const baseline = take.game_block_baseline;
        if (baseline !== null) {
            h.u64(baseline.revision);
            h.f64(baseline.analyzed_window_sec[0]);
            h.f64(baseline.analyzed_window_sec[1]);
            spansOf(baseline.source_spans_sec);
        }
        for (const note of takePitchSourceNotes(take) ?? []) {
            h.f64(note.start_sec);
            h.f64(note.end_sec);
            h.f32(note.note);
        }
    }
    return `layout:${h.hex()}`;
}
