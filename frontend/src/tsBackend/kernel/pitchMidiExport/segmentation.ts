/**
 * Port of `pitch_midi_export.rs`: which audio lies under an entry's pitch curve, the note
 * boundaries GAME left there, and the note candidates of the whole entry.
 *
 * GAME inference is not ported. A current GAME analysis stored in the project is used as in
 * Rust; audio without one takes the path Rust takes without a model: the classic scan, with
 * a `GAME_MODEL_UNAVAILABLE` warning.
 */

import type { Clip, ClipTake, TakeSpan, TimelineState } from "../../serde/kernelSchema.gen.ts";
import { activeTake, clipSourceMediaDurationSec } from "../clip.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "../defaults.ts";
import { clamp, roundHalfAway as round, totalCmp } from "../numeric.ts";
import { sourceDigest } from "../paramBlocks.ts";
import {
    audibleSourceWindow,
    clipProjection,
    projectSpan,
    projectSpanPart,
    splitLoopSpanParts,
} from "../paramBlocks/projection.ts";
import { clipPitchSourceNotes } from "../pitchReference.ts";
import { resolveRootTrackId } from "../timeline.ts";
import type { MidiExportTrackEntry } from "../pitchMidiExport.ts";
import {
    candidateForRange,
    collectLegacyCandidates,
    pitchBendRangeSemitones,
    type NoteCandidate,
} from "./candidates.ts";

/** `PitchMidiSegmentationMode`. */
export type SegmentationMode = "auto" | "legacy";

/** `PitchMidiExportWarning`. */
export interface ExportWarning {
    code: string;
    message: string;
}

/** `PitchBasis`: where the curve was read from. */
export type PitchBasis = { t: "track" } | { t: "clipAudio" | "clipNotes"; clipId: string };

/** `PitchCurveRead`: `originSec` is the project time of the first frame. */
export interface PitchCurveRead {
    values: number[];
    framePeriodMs: number;
    originSec: number;
    basis: PitchBasis;
}

type Range = [number, number];

interface AudioUnit {
    clip: Clip;
    take: ClipTake;
    sourceDigest: string;
    analysisWindow: Range;
    coverage: Range[];
}

/** `PitchMidiExportPreview` as serde writes it. */
export interface ExportPreview {
    ok: true;
    gameAvailable: boolean;
    gameUnavailableReason: string | null;
    totalSec: number;
    audioCoveredSec: number;
    audioUncoveredSec: number;
    gameWindowCount: number;
    gameUnitCount: number;
    legacyUnitCount: number;
    tracks: {
        name: string;
        startSec: number;
        endSec: number;
        audioCoveredSec: number;
        audioUncoveredSec: number;
        gameWindowCount: number;
    }[];
}

const GAME_ALGORITHM = "game_d3pm_v1";
const GAME_ALGORITHM_VERSION = 1;
const GAME_WINDOW_PAD_SEC = 1;
const GAME_MAX_WINDOW_SEC = 30;
export const GAME_UNAVAILABLE = "GAME inference is not available in the TypeScript backend";

const valid = (start: number, end: number) =>
    Number.isFinite(start) && Number.isFinite(end) && end > start + 1e-9;
const byBounds = (a: Range, b: Range) => totalCmp(a[0], b[0]) || totalCmp(a[1], b[1]);

/** `union_ranges`. */
function unionRanges(ranges: Range[]): Range[] {
    const out: Range[] = [];
    for (const [start, end] of ranges.filter((r) => valid(...r)).sort(byBounds)) {
        const last = out.at(-1);
        if (last !== undefined && start <= last[1] + 1e-9) last[1] = Math.max(last[1], end);
        else out.push([start, end]);
    }
    return out;
}

/** `trim_overlapping_intervals`: no duplicates, the head of an overlapping interval cut. */
function trimOverlapping(intervals: Range[]): Range[] {
    const kept: Range[] = [];
    for (const [from, end] of intervals.filter((r) => valid(...r)).sort(byBounds)) {
        const last = kept.at(-1);
        let start = from;
        if (last !== undefined) {
            if (Math.abs(start - last[0]) <= 1e-9 && Math.abs(end - last[1]) <= 1e-9) continue;
            if (start < last[1] - 1e-9) start = last[1];
        }
        if (end > start + 1e-9) kept.push([start, end]);
    }
    return kept;
}

const nonBlank = (path: string | null) => (path !== null && path.trim() !== "" ? path : null);
const activeSourcePath = (clip: Clip, take: ClipTake) =>
    nonBlank(take.source_path) ?? nonBlank(clip.source_path);

const anyPositive = (values: readonly number[]) => values.some((v) => v > 0);

/** `prefers_clip_pitch_source`: off Compose, or without track pitch, the clip is read first. */
export function prefersClipPitchSource(tl: TimelineState, entry: MidiExportTrackEntry): boolean {
    if (entry.clipId === null) return false;
    const compose = tl.tracks.find((t) => t.id === entry.rootTrackId)?.compose_enabled ?? false;
    const params = tl.params_by_root_track[entry.rootTrackId];
    const trackHasPitch =
        params !== undefined && (anyPositive(params.pitch_orig) || anyPositive(params.pitch_edit));
    return !compose || !trackHasPitch;
}

/** `preview_pitch_basis`: the basis the export will use, told without any analysis. */
function previewPitchBasis(tl: TimelineState, entry: MidiExportTrackEntry): PitchBasis {
    if (!prefersClipPitchSource(tl, entry)) return { t: "track" };
    const clip = tl.clips.find((c) => c.id === entry.clipId);
    if (clip === undefined) return { t: "track" };
    if (clipPitchSourceNotes(clip) !== null) return { t: "clipNotes", clipId: clip.id };
    if (clip.takes.length === 0 || activeSourcePath(clip, activeTake(clip)) === null)
        return { t: "track" };
    return { t: "clipAudio", clipId: clip.id };
}

/** A syllable span of a take, for the projections. */
const takeSpan = (clip: Clip, take: ClipTake, start: number, end: number): TakeSpan => ({
    clip_id: clip.id,
    take_id: take.id,
    cycle: 0,
    source_start_sec: start,
    source_end_sec: end,
    syllable_id: null,
    label: "Syllable",
});

/** `plan_audio_units`: the audio behind an entry's curve and the project ranges it covers. */
function planAudioUnits(
    tl: TimelineState,
    entry: MidiExportTrackEntry,
    basis: PitchBasis,
    framePeriodMs: number,
): AudioUnit[] {
    const fp = Math.max(framePeriodMs, 0.1);
    if (basis.t === "clipNotes" || !valid(entry.startSec, entry.endSec)) return [];
    const clips = tl.clips.filter((clip) =>
        basis.t === "clipAudio"
            ? clip.id === basis.clipId
            : resolveRootTrackId(tl, clip.track_id) === entry.rootTrackId,
    );
    const units: AudioUnit[] = [];
    for (const clip of clips) {
        if (clip.takes.length === 0 || clipPitchSourceNotes(clip) !== null) continue;
        const take = activeTake(clip);
        if (activeSourcePath(clip, take) === null) continue;
        const projection = clipProjection(clip, take);
        const audible = audibleSourceWindow(projection);
        const media = clipSourceMediaDurationSec(clip) ?? Infinity;
        const window: Range = [Math.max(audible[0], 0), Math.min(audible[1], media)];
        if (!valid(...window)) continue;
        const coverage = unionRanges(
            projectSpan(projection, takeSpan(clip, take, ...window), fp).map((interval): Range => [
                Math.max((interval.start_frame * fp) / 1000, entry.startSec),
                Math.min((interval.end_frame_exclusive * fp) / 1000, entry.endSec),
            ]),
        );
        if (coverage.length === 0) continue;
        units.push({
            clip,
            take,
            sourceDigest: sourceDigest(clip, DEFAULT_FRAME_PERIOD_MS),
            analysisWindow: audible,
            coverage,
        });
    }
    return units;
}

/** `merged_window_count`: how many inferences these source windows need. */
function mergedWindowCount(windows: Range[]): number {
    const merged = unionRanges(
        windows
            .filter((w) => valid(...w))
            .map(([start, end]) => [
                Math.max(start - GAME_WINDOW_PAD_SEC, 0),
                end + GAME_WINDOW_PAD_SEC,
            ]),
    );
    let count = 0;
    for (const [lo, hi] of merged) {
        if (hi - lo <= GAME_MAX_WINDOW_SEC) {
            count += 1;
            continue;
        }
        for (let cursor = lo; cursor < hi - 1e-9; count += 1)
            cursor = Math.min(cursor + GAME_MAX_WINDOW_SEC, hi);
    }
    return count;
}

/** `preview_pitch_midi_export`: the planning alone; nothing is read or analysed. */
export function previewPitchMidiExport(
    tl: TimelineState,
    entries: readonly MidiExportTrackEntry[],
): ExportPreview {
    const preview: ExportPreview = {
        ok: true,
        gameAvailable: false,
        gameUnavailableReason: GAME_UNAVAILABLE,
        totalSec: 0,
        audioCoveredSec: 0,
        audioUncoveredSec: 0,
        gameWindowCount: 0,
        gameUnitCount: 0,
        legacyUnitCount: 0,
        tracks: [],
    };
    for (const entry of entries) {
        const total = Math.max(entry.endSec - entry.startSec, 0);
        const units = planAudioUnits(
            tl,
            entry,
            previewPitchBasis(tl, entry),
            DEFAULT_FRAME_PERIOD_MS,
        );
        const windows = mergedWindowCount(units.map((unit) => unit.analysisWindow));
        const coverage = unionRanges(
            units.flatMap((unit) => unit.coverage.map((r): Range => [...r])),
        );
        const sum = coverage.reduce((acc, [start, end]) => acc + (end - start), 0);
        const covered = Math.max(Math.min(sum, total), 0);
        const uncovered = Math.max(total - covered, 0);
        if (covered <= 1e-9) preview.legacyUnitCount += 1;
        preview.gameUnitCount += units.length;
        preview.gameWindowCount += windows;
        preview.totalSec += total;
        preview.audioCoveredSec += covered;
        preview.audioUncoveredSec += uncovered;
        preview.tracks.push({
            name: entry.name,
            startSec: entry.startSec,
            endSec: entry.endSec,
            audioCoveredSec: covered,
            audioUncoveredSec: uncovered,
            gameWindowCount: windows,
        });
    }
    return preview;
}

/** `cached_game_spans`: the voiced spans of a stored GAME analysis that is still current. */
function cachedGameSpans(unit: AudioUnit): Range[] | null {
    const analysis = unit.take.syllable_analysis;
    if (
        analysis === null ||
        analysis.algorithm !== GAME_ALGORITHM ||
        analysis.algorithm_version !== GAME_ALGORITHM_VERSION ||
        analysis.source_digest !== unit.sourceDigest
    )
        return null;
    const [from, to] = analysis.analyzed_window_sec;
    const [start, end] = unit.analysisWindow;
    // `covers_window`; written so that a NaN bound fails.
    if (!(to >= from && start >= from - 1e-6 && end <= to + 1e-6)) return null;
    const spans = analysis.source_spans_sec
        .map((span): Range => [span.start_sec, span.end_sec])
        .filter((r) => valid(...r));
    return spans.length > 0 ? spans : null;
}

/** `projected_note_spans_from_source_spans`: source spans in project time, inside the clip. */
function projectedNoteSpans(clip: Clip, take: ClipTake, spans: Range[], fpIn: number): Range[] {
    const projection = clipProjection(clip, take);
    const fp = Math.max(fpIn, 0.1);
    const clipStart = Math.max(clip.start_sec, 0);
    const clipEnd = clipStart + Math.max(clip.length_sec, 0);
    const out: Range[] = [];
    for (const span of spans) {
        for (const part of splitLoopSpanParts(projection, takeSpan(clip, take, ...span))) {
            for (const interval of projectSpanPart(projection, part, fp)) {
                if (interval.cycle < part.span.cycle) continue;
                const start = Math.max((interval.start_frame * fp) / 1000, clipStart);
                const end = Math.min((interval.end_frame_exclusive * fp) / 1000, clipEnd);
                if (end > start) out.push([start, end]);
            }
        }
    }
    return out.sort(byBounds);
}

/** `mark_claimed`: the frames whose time lies in `coverage` (sorted, disjoint). */
function markClaimed(claimed: boolean[], originSec: number, fp: number, coverage: Range[]): void {
    const step = Math.max(fp, 1e-6) / 1000;
    let k = 0;
    for (let i = 0; i < claimed.length; i++) {
        const time = originSec + i * step;
        while (k < coverage.length && time >= coverage[k][1] - 1e-9) k += 1;
        if (k < coverage.length && time >= coverage[k][0] - 1e-9 && time < coverage[k][1] - 1e-9)
            claimed[i] = true;
    }
}

/** `index_ranges_from_intervals`: frame ranges, the head of an overlapping range cut. */
function indexRanges(intervals: Range[], originSec: number, fp: number, count: number): Range[] {
    const index = (sec: number) => clamp(round(((sec - originSec) * 1000) / fp), 0, count);
    const kept: Range[] = [];
    const ranges = intervals
        .map(([start, end]): Range => [index(start), index(end)])
        .filter(([start, end]) => end > start)
        .sort((a, b) => a[0] - b[0] || a[1] - b[1]);
    for (const [from, end] of ranges) {
        const start = Math.max(from, kept.at(-1)?.[1] ?? 0);
        if (end > start) kept.push([start, end]);
    }
    return kept;
}

/** `PitchMidiTrackCandidates`. */
export interface TrackCandidates {
    hasPitch: boolean;
    framePeriodMs: number;
    originSec: number;
    candidates: NoteCandidate[];
    gameNotes: number;
    legacyNotes: number;
    fallbackRanges: number;
    bendRangeClamped: boolean;
}

/** `assemble_track_candidates`: GAME notes where GAME covers the curve, the scan elsewhere. */
function assembleTrack(
    entry: MidiExportTrackEntry,
    read: PitchCurveRead,
    game: { unit: AudioUnit; spans: Range[] }[],
    mode: SegmentationMode,
    slidesAsPitchBend: boolean,
): TrackCandidates {
    const fp = Math.max(read.framePeriodMs, 1e-6);
    const { values, originSec } = read;
    const claimed = new Array<boolean>(values.length).fill(false);
    const gameIntervals: Range[] = [];
    for (const { unit, spans } of game) {
        markClaimed(claimed, originSec, fp, unit.coverage);
        for (const [start, end] of projectedNoteSpans(unit.clip, unit.take, spans, fp)) {
            for (const [from, to] of unit.coverage) {
                const clipped: Range = [Math.max(start, from), Math.min(end, to)];
                if (!valid(...clipped)) continue;
                gameIntervals.push([
                    Math.max(clipped[0], entry.startSec),
                    Math.min(clipped[1], entry.endSec),
                ]);
            }
        }
    }
    const candidates: NoteCandidate[] = [];
    for (const [start, end] of indexRanges(
        trimOverlapping(gameIntervals),
        originSec,
        fp,
        values.length,
    )) {
        const candidate = candidateForRange(values, start, end, "game");
        if (candidate !== null) candidates.push(candidate);
    }
    const gameNotes = candidates.length;
    let fallbackRanges = 0;
    for (let cursor = 0; cursor < values.length;) {
        if (claimed[cursor]) {
            cursor += 1;
            continue;
        }
        const start = cursor;
        while (cursor < values.length && !claimed[cursor]) cursor += 1;
        const run = values.slice(start, cursor);
        if (mode === "auto" && run.some((v) => Number.isFinite(v) && v > 0)) fallbackRanges += 1;
        candidates.push(...collectLegacyCandidates(run, fp, start, slidesAsPitchBend));
    }
    candidates.sort((a, b) => a.start - b.start || a.end - b.end);
    return {
        hasPitch: anyPositive(values),
        framePeriodMs: fp,
        originSec,
        candidates,
        gameNotes,
        legacyNotes: candidates.length - gameNotes,
        fallbackRanges,
        bendRangeClamped: slidesAsPitchBend && pitchBendRangeSemitones(candidates)[1],
    };
}

/** `compute_pitch_midi_candidates_with_cancel` after the curves were read (`null`: unreadable). */
export function segmentTracks(
    tl: TimelineState,
    entries: readonly MidiExportTrackEntry[],
    reads: readonly (PitchCurveRead | null)[],
    mode: SegmentationMode,
    slidesAsPitchBend: boolean,
): { tracks: (TrackCandidates | null)[]; warnings: ExportWarning[] } {
    const warnings: ExportWarning[] = [];
    // `push_warning`: one per code.
    const warn = (code: string, message: string) => {
        if (!warnings.some((w) => w.code === code)) warnings.push({ code, message });
    };
    const game = reads.map((read, index) => {
        if (read === null || mode === "legacy") return [];
        const units = planAudioUnits(tl, entries[index], read.basis, read.framePeriodMs);
        return units.flatMap((unit) => {
            const spans = cachedGameSpans(unit);
            if (spans !== null) return [{ unit, spans }];
            warn(
                "GAME_MODEL_UNAVAILABLE",
                "GAME model directory was not found; classic curve segmentation is used",
            );
            return [];
        });
    });
    const tracks = reads.map((read, index) => {
        if (read === null) return null;
        const { name } = entries[index];
        if (mode === "auto" && read.basis.t === "clipNotes")
            warn(
                "GAME_SKIPPED_PITCH_SOURCE",
                `${name} uses MIDI pitch notes, not audio; classic segmentation is used`,
            );
        const track = assembleTrack(entries[index], read, game[index], mode, slidesAsPitchBend);
        if (track.bendRangeClamped)
            warn(
                "GAME_PITCH_RANGE_CLAMPED",
                `${name} exceeds the 24-semitone pitch bend range; the bend range was clamped`,
            );
        return track;
    });
    return { tracks, warnings };
}
