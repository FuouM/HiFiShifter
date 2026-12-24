/**
 * Which part of a project an export renders and under which file names: ranges, separated
 * targets and name patterns of `commands/synth.rs`.
 */

import type { OutputFormat, TimelineState, Track } from "../serde/kernelSchema.gen.ts";
import { outputName, withFormatExtension } from "./exportSpec.ts";
import type { PathOps } from "./host.ts";
import { applyTimeFormat, sanitizeFileNameSegment, type ZonedDateTime } from "./strftime.ts";

export type TargetKind = "root" | "sub";
export interface SeparatedTarget {
    kind: TargetKind;
    trackId: string;
}
export interface ResolvedTarget {
    kind: TargetKind;
    track: Track;
    /** 1-based place in the track list as shown. */
    trackIndex: number;
    includedTrackIds: Set<string>;
}

/** Replaces every `<Token>` in turn. A value is taken as it is, `$` included. */
export function fillTokens(template: string, tokens: Record<string, string>): string {
    let out = template;
    for (const [token, value] of Object.entries(tokens))
        out = out.replaceAll(`<${token}>`, () => value);
    return out;
}

/** `apply_time_format`; throws where chrono panics (`%#z`). */
export function formatTime(template: string, time: ZonedDateTime): string {
    const [text] = applyTimeFormat(template, time);
    if (text === null) throw new Error("time format panicked");
    return text;
}

/** `normalize_export_range`: `[start, end]` in seconds. Throws the command's message. */
export function exportRange(
    tl: TimelineState,
    range: { kind: "all" | "custom"; startSec: number | null; endSec: number | null },
): [number, number] {
    const last = tl.clips.reduce((end, c) => Math.max(end, c.start_sec + c.length_sec), 0);
    if (range.kind === "all") return [0, last];
    const clamp = (v: number, min: number) => Math.min(Math.max(v, min), last);
    const start = clamp(range.startSec ?? 0, 0);
    const end = clamp(range.endSec ?? last, start);
    if (end <= start) throw new Error("Custom export range must have end > start");
    return [start, end];
}

/** `build_quick_export_timeline_and_range`: the selected clips alone, and their span. */
export function quickExportScene(
    tl: TimelineState,
    clipIds: readonly string[],
): { scene: TimelineState; startSec: number; endSec: number } {
    if (clipIds.length === 0) throw new Error("quick export requires at least one clip");
    const clips = tl.clips.filter((c) => clipIds.includes(c.id));
    if (clips.length === 0) throw new Error("quick export could not find selected clips");
    return {
        scene: { ...tl, clips, selected_clip_id: null },
        startSec: Math.min(...clips.map((c) => Math.max(c.start_sec, 0))),
        endSec: Math.max(0, ...clips.map((c) => c.start_sec + c.length_sec)),
    };
}

/** The timeline with only these tracks and their clips. */
export function tracksScene(tl: TimelineState, included: ReadonlySet<string>): TimelineState {
    const tracks = tl.tracks.filter((t) => included.has(t.id));
    const kept = new Set(tracks.map((t) => t.id));
    return { ...tl, tracks, clips: tl.clips.filter((c) => kept.has(c.track_id)) };
}

/** Children of `parentId` in display order. */
const children = (tracks: readonly Track[], parentId: string | null): Track[] =>
    tracks.filter((t) => t.parent_id === parentId).sort((a, b) => a.order - b.order);

/** A track and everything under it, depth first; adds to `seen`, which also ends cycles. */
function subtree(tracks: readonly Track[], track: Track, seen: Set<string>): Track[] {
    if (seen.has(track.id)) return [];
    seen.add(track.id);
    return [track, ...children(tracks, track.id).flatMap((t) => subtree(tracks, t, seen))];
}

/** The ids of a track and everything under it. */
export function subtreeIds(tracks: readonly Track[], track: Track): Set<string> {
    const ids = new Set<string>();
    subtree(tracks, track, ids);
    return ids;
}

/** `build_display_track_order`; tracks outside the tree (a missing parent, a cycle) come last. */
export function displayTrackOrder(tracks: readonly Track[]): Track[] {
    const seen = new Set<string>();
    const shown = children(tracks, null).flatMap((t) => subtree(tracks, t, seen));
    return [...shown, ...tracks.filter((t) => !seen.has(t.id))];
}

/** The track and its ancestors, nearest first. */
export function trackLineage(tracks: readonly Track[], track: Track): Track[] {
    const out: Track[] = [];
    let cursor: Track | undefined = track;
    while (cursor !== undefined && !out.includes(cursor)) {
        out.push(cursor);
        const parent: string | null = cursor.parent_id;
        cursor = tracks.find((t) => t.id === parent);
    }
    return out;
}

/**
 * `resolve_separated_targets`: a root target is the whole tree of the track's root, a sub target
 * the track with its ancestors (their gain counts). Duplicates are dropped, the rest sorted as
 * shown.
 */
export function resolveSeparatedTargets(
    tracks: readonly Track[],
    targets: readonly SeparatedTarget[],
): ResolvedTarget[] {
    const shown = displayTrackOrder(tracks);
    const out: ResolvedTarget[] = [];
    for (const { kind, trackId } of targets) {
        const selected = tracks.find((t) => t.id === trackId);
        if (selected === undefined) throw new Error(`Track not found: ${trackId}`);
        const line = trackLineage(tracks, selected);
        const track = kind === "root" ? line[line.length - 1] : selected;
        if (out.some((t) => t.kind === kind && t.track.id === track.id)) continue;
        out.push({
            kind,
            track,
            trackIndex: shown.indexOf(track) + 1,
            includedTrackIds:
                kind === "root" ? subtreeIds(tracks, track) : new Set(line.map((t) => t.id)),
        });
    }
    const rank = (t: ResolvedTarget) => 2 * t.trackIndex + (t.kind === "root" ? 0 : 1);
    return out.sort((a, b) => rank(a) - rank(b));
}

/** How many digits the index tokens of a separated export have. */
export const indexWidth = (tracks: readonly Track[]): number =>
    String(Math.max(tracks.length, 1)).length;

export interface NameContext {
    ops: PathOps;
    pattern: string;
    projectName: string;
    indexWidth: number;
    format: OutputFormat;
    time: ZonedDateTime;
    /** Relative paths given out so far. */
    used: Set<string>;
}

/** `build_unique_export_file_name`: a path relative to the output folder; may have folders. */
export function uniqueExportFileName(
    ctx: NameContext,
    target: ResolvedTarget,
    exportIndex: number,
): string {
    const { ops, format, used } = ctx;
    const digits = (n: number) => String(n).padStart(ctx.indexWidth, "0");
    const filled = fillTokens(ctx.pattern, {
        TrackIndex: digits(target.trackIndex),
        ExportIndex: digits(exportIndex),
        TrackName: target.track.name,
        TrackType: target.kind === "root" ? "Root" : "Sub",
        TrackId: target.track.id,
        ProjectName: ctx.projectName,
    });
    const segments = formatTime(filled, ctx.time)
        .split(/[/\\]/)
        .map(sanitizeFileNameSegment)
        .filter((s) => s !== "" && s !== "." && s !== "..");
    const extension = outputName(format);
    const name =
        segments.pop() ??
        `${digits(exportIndex)}_${sanitizeFileNameSegment(target.track.name)}.${extension}`;
    const at = (file: string) => [...segments, file].join(ops.sep);

    const file = withFormatExtension(name, format);
    let path = at(file);
    for (let seq = 2; used.has(path); seq++) path = at(`${ops.fileStem(file)}_${seq}.${extension}`);
    used.add(path);
    return path;
}
