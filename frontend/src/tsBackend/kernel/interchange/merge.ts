/**
 * Port of `interchange/merge.rs`: the tail every import shares (append the imported tracks,
 * push the clips, merge the per-root params, enable Compose, extend the project length), plus
 * the paste-target derivation of the REAPER paste command. Undo, the audio engine and
 * pitch-analysis scheduling stay with the caller.
 */

import type { Clip, TimelineState, Track, TrackParamsState } from "../../serde/kernelSchema.gen.ts";
import { activeTakeIndex } from "../clip.ts";
import { automationCurvePadValue } from "../linkedParams.ts";
import { midiHasPitchSource } from "../midiTake.ts";
import { f32, fmax } from "../numeric.ts";
import { normalizeTrackVec, resolveRootTrackId } from "../timeline.ts";
import { effectiveTrackVolume } from "./reaper/export.ts";
import type { ClipboardTarget } from "./reaper/import.ts";

/** How imported per-root params join the existing ones (`ParamsMerge`). */
export type ParamsMerge = "replace" | "reaper_paste" | "vocalshifter_paste";

const EPS = f32(1e-6);

/** `append_imported_tracks`: new tracks go after the existing roots, then the Vec is normalized. */
export function appendImportedTracks(tl: TimelineState, tracks: readonly Track[]): void {
    if (tracks.length === 0) return;
    const rootBase = tl.tracks.filter((t) => t.parent_id === null).length;
    for (const track of tracks) tl.tracks.push({ ...track, order: rootBase });
    normalizeTrackVec(tl);
}

/** `merge_import`. Params are visited in key order, as the Rust `BTreeMap`. */
export function mergeImport(
    tl: TimelineState,
    tracks: readonly Track[],
    clips: readonly Clip[],
    params: Record<string, TrackParamsState>,
    mode: ParamsMerge,
    composeTracks: readonly string[],
): void {
    appendImportedTracks(tl, tracks);
    tl.clips.push(...clips);
    const entries = Object.keys(params)
        .sort()
        .map((k) => [k, params[k]] as const);
    if (mode === "replace") for (const [id, p] of entries) tl.params_by_root_track[id] = p;
    else if (mode === "reaper_paste") mergeReaperPasteParams(tl, entries);
    else mergeVocalShifterPasteParams(tl, entries);

    for (const track of tl.tracks)
        if (composeTracks.includes(track.id) && !track.compose_enabled)
            track.compose_enabled = true;
    tl.project_sec = tl.clips.reduce(
        (acc, c) => fmax(acc, c.start_sec + c.length_sec),
        tl.project_sec,
    );
}

/** `Clip::has_pitch_source`. */
export function clipHasPitchSource(clip: Clip): boolean {
    const take = clip.takes[activeTakeIndex(clip)];
    if (take !== undefined) {
        const has =
            take.midi_take !== null
                ? midiHasPitchSource(take.midi_take)
                : take.midi_note_data !== null;
        if (has) return true;
    }
    const isMidiTake = take !== undefined && take.midi_take !== null;
    return clip.midi_note_data !== null && !isMidiTake;
}

/** `pitch_source_roots`: roots holding a MIDI pitch-reference clip (sorted; Rust leaves it unspecified). */
export function pitchSourceRoots(tl: TimelineState): string[] {
    const roots = new Set<string>();
    for (const clip of tl.clips) {
        if (!clipHasPitchSource(clip)) continue;
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root !== null) roots.add(root);
    }
    return [...roots].sort();
}

/** `tracks_with_pitch_offset`: roots of a REAPER paste whose pending offset is non-zero. */
export function tracksWithPitchOffset(params: Record<string, TrackParamsState>): string[] {
    return Object.keys(params)
        .sort()
        .filter((id) => (params[id].pending_pitch_offset ?? []).some((v) => Math.abs(v) > 1e-6));
}

function mergeReaperPasteParams(
    tl: TimelineState,
    entries: readonly (readonly [string, TrackParamsState])[],
): void {
    for (const [trackId, imported] of entries) {
        const rootId = resolveRootTrackId(tl, trackId) ?? trackId;
        const existing = tl.params_by_root_track[rootId] as TrackParamsState | undefined;
        if (existing === undefined) {
            tl.params_by_root_track[rootId] = imported;
            continue;
        }
        const offsets = imported.pending_pitch_offset;
        if (offsets !== null && offsets !== undefined)
            existing.pending_pitch_offset = offsets.slice();
        for (const key of Object.keys(imported.extra_curves).sort())
            mergeExtraCurveSpan(existing, key, imported.extra_curves[key]);
    }
}

/** `merge_extra_curve_span`: overwrite only the imported curve's non-default span. */
export function mergeExtraCurveSpan(
    existing: TrackParamsState,
    key: string,
    imported: readonly number[],
): void {
    const pad = key === "volume" || key === "hifigan_volume" ? 1.0 : 0.0;
    const differs = (v: number) => Math.abs(f32(v - pad)) > EPS;
    const first = imported.findIndex(differs);
    if (first < 0) return;
    let last = first;
    for (let i = imported.length - 1; i >= first; i--)
        if (differs(imported[i])) {
            last = i;
            break;
        }
    const required = last + 1;
    const curve = (existing.extra_curves[key] ??= Array<number>(required).fill(pad));
    while (curve.length < required) curve.push(pad);
    for (let i = first; i <= last; i++) curve[i] = imported[i];
}

function mergeVocalShifterPasteParams(
    tl: TimelineState,
    entries: readonly (readonly [string, TrackParamsState])[],
): void {
    for (const [trackId, imported] of entries) {
        // `SynthPipelineKind::from_track_algo`, NSF-HiFiGAN when the track is missing.
        const algo = tl.tracks.find((t) => t.id === trackId)?.pitch_analysis_algo;
        const hifigan = algo === undefined || algo === "NsfHifiganOnnx" || algo === "Unknown";
        const existing = tl.params_by_root_track[trackId] as TrackParamsState | undefined;
        if (existing === undefined) {
            tl.params_by_root_track[trackId] = imported;
            continue;
        }
        if (imported.pitch_edit_user_modified) {
            const len = Math.max(existing.pitch_edit.length, imported.pitch_edit.length);
            if (existing.pitch_edit.length < len) {
                while (existing.pitch_edit.length < len) existing.pitch_edit.push(0);
                // `resize` truncates as well as grows.
                existing.pitch_orig.length = Math.min(existing.pitch_orig.length, len);
                while (existing.pitch_orig.length < len) existing.pitch_orig.push(0);
            }
            imported.pitch_edit.forEach((v, i) => {
                if (v <= 0.0 || i >= existing.pitch_edit.length) return;
                const current = existing.pitch_edit[i];
                if (!(Number.isFinite(current) && Math.abs(current) > EPS))
                    existing.pitch_edit[i] = v;
            });
            existing.pitch_edit_user_modified = true;
        }
        for (const key of Object.keys(imported.extra_curves).sort()) {
            const incoming = imported.extra_curves[key];
            const pad = automationCurvePadValue(hifigan, key);
            const curve = (existing.extra_curves[key] ??= Array<number>(incoming.length).fill(pad));
            while (curve.length < incoming.length) curve.push(pad);
            incoming.forEach((v, i) => {
                if (Math.abs(f32(v - pad)) > EPS && i < curve.length) curve[i] = v;
            });
        }
        for (const key of Object.keys(imported.extra_params).sort())
            existing.extra_params[key] = imported.extra_params[key];
    }
}

/**
 * The REAPER paste command's target (`paste_reaper_clipboard`): the playhead, the selected
 * track's index in display order, every track's chained fader gain, the BPM and the order for
 * new tracks (the larger of the counter and the highest order + 1).
 */
export function reaperPasteTarget(tl: TimelineState): ClipboardTarget {
    const ids = tl.tracks.map((t) => t.id);
    const selected = tl.selected_track_id === null ? -1 : ids.indexOf(tl.selected_track_id);
    const maxOrder = tl.tracks.reduce((acc, t) => Math.max(acc, t.order), Number.NEGATIVE_INFINITY);
    return {
        playheadSec: tl.playhead_sec,
        selectedTrackIdx: selected < 0 ? 0 : selected,
        orderedTrackIds: ids,
        orderedTrackVolumes: tl.tracks.map((t) => effectiveTrackVolume(tl, t.id)),
        projectBpm: tl.bpm,
        nextTrackOrder: Math.max(tl.next_track_order, (tl.tracks.length === 0 ? 0 : maxOrder) + 1),
    };
}
