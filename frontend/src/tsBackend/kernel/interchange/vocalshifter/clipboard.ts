/**
 * Port of `interchange/vocalshifter/clipboard.rs`: a VocalShifter clipboard project
 * (`.clb.vshp` / `.clb.vsp`) into a timeline to paste.
 *
 * With selected items, only those are imported: the earliest one lands on the playhead and the
 * VocalShifter tracks they sit on map, in index order, onto the existing tracks from the
 * selected one, with new tracks past the last. Without selected items, every item of the
 * selected VocalShifter tracks is imported at its own position onto new tracks
 * (`import_vsp_clipboard_selected_tracks`).
 */

import type { Track } from "../../../serde/kernelSchema.gen.ts";
import { clamp, fmax, fmin, partialCmp } from "../../numeric.ts";
import type { Result } from "../../takes.ts";
import { newTrackId, trackColor } from "../common.ts";
import { parseVspFile, type VspFile } from "./format.ts";
import {
    algoOf,
    algoTypeToHs,
    buildRootParams,
    convertVolume,
    newPlacement,
    noteSynthMode,
    placeVspItem,
    placementEnd,
    vspTimeline,
    type VspImportEnv,
    type VspImportResult,
} from "./import.ts";

/** `ErrorCode::NoSelectedItems`. */
export const NO_SELECTED_ITEMS = "no_selected_items";

/** `import_vsp_clipboard`. `selectedTrackIdx` indexes `orderedTrackIds`. */
export async function importVspClipboard(
    data: Uint8Array,
    vspFileDir: string,
    playheadSec: number,
    selectedTrackIdx: number,
    orderedTrackIds: readonly string[],
    nextTrackOrder: number,
    env: VspImportEnv,
): Promise<Result<VspImportResult>> {
    const parsed = parseVspFile(data, env.encoding);
    if (typeof parsed === "string") return { ok: false, error: parsed };
    const { project, tracks: vspTracks, itemBases, itemExts } = parsed;
    const sampleRate = Math.max(project.sample_rate, 1);

    const selected = itemBases.flatMap((base, i) => (base.selected ? [i] : []));
    if (selected.length === 0)
        return importSelectedTracks(parsed, vspFileDir, orderedTrackIds, nextTrackOrder, env);

    const minStart = selected.reduce(
        (m, i) => fmin(m, itemBases[i].start_sample / sampleRate),
        Number.MAX_VALUE,
    );
    const timeOffset = Number.isFinite(minStart) ? playheadSec - minStart : 0;
    const trackIndices = [...new Set(selected.map((i) => itemBases[i].track_index))].sort(
        (a, b) => a - b,
    );
    const offsetOf = new Map(trackIndices.map((idx, offset) => [idx, offset]));

    const placed = newPlacement();
    const newTracks: Track[] = [];
    const created = new Map<number, string>();
    let nextOrder = Math.max(nextTrackOrder, orderedTrackIds.length);
    const bpm = project.bpm > 0 ? project.bpm : 120;

    for (const i of selected) {
        const base = itemBases[i];
        const ext = itemExts[i];
        const target = selectedTrackIdx + (offsetOf.get(base.track_index) ?? 0);
        let trackId =
            target < orderedTrackIds.length ? orderedTrackIds[target] : created.get(target);
        if (trackId === undefined) {
            trackId = newTrackId();
            const vspTrack =
                base.track_index >= 0 && base.track_index < vspTracks.length
                    ? vspTracks[base.track_index]
                    : undefined;
            newTracks.push({
                id: trackId,
                name: vspTrack?.name ?? `Track ${nextOrder + 1}`,
                parent_id: null,
                order: nextOrder,
                muted: false,
                solo: false,
                volume: 1,
                compose_enabled: false,
                pitch_analysis_algo: algoOf(ext !== undefined && algoTypeToHs(ext.algo_type)[0]),
                color: trackColor(orderedTrackIds.length + newTracks.length),
            });
            created.set(target, trackId);
            nextOrder += 1;
        }
        noteSynthMode(placed, trackId, ext);
        await placeVspItem(
            env,
            placed,
            { sampleRate, bpm, vspFileDir },
            base,
            ext,
            trackId,
            timeOffset,
            () => {},
        );
    }

    const projectEnd = placementEnd(placed);
    const params = buildRootParams(
        placed,
        [...created.values(), ...orderedTrackIds],
        projectEnd,
        "skip_empty",
    );
    for (const track of newTracks) if (track.id in params) track.compose_enabled = true;
    return {
        ok: true,
        value: {
            timeline: vspTimeline(
                newTracks,
                placed.clips,
                fmax(project.bpm, 1),
                projectEnd,
                params,
                nextOrder,
            ),
            skipped_files: placed.skipped,
            beats_per_bar: clamp(project.time_sig_num, 1, 32),
        },
    };
}

/** `import_vsp_clipboard_selected_tracks`: every item of the selected tracks, kept in place. */
async function importSelectedTracks(
    parsed: VspFile,
    vspFileDir: string,
    orderedTrackIds: readonly string[],
    nextTrackOrder: number,
    env: VspImportEnv,
): Promise<Result<VspImportResult>> {
    const { project, tracks: vspTracks, itemBases, itemExts } = parsed;
    const sampleRate = Math.max(project.sample_rate, 1);
    const selectedTracks = vspTracks.flatMap((t, i) => (t.selected ? [i] : []));
    if (selectedTracks.length === 0) return { ok: false, error: NO_SELECTED_ITEMS };
    const onSelected = (trackIndex: number) => selectedTracks.includes(trackIndex);

    const key = (idx: number, w: boolean, m: number) => `${idx}|${w}|${m}`;
    const pairOf = (i: number): [boolean, number] =>
        itemExts[i] === undefined ? [false, 1] : algoTypeToHs(itemExts[i].algo_type);
    const earliest = new Map<string, number>();
    itemBases.forEach((base, i) => {
        if (!onSelected(base.track_index)) return;
        const k = key(base.track_index, ...pairOf(i));
        const start = base.start_sample / sampleRate;
        const current = earliest.get(k) ?? Infinity;
        if (Number.isFinite(start) && start < current) earliest.set(k, start);
    });

    const hsTracks: Track[] = [];
    const trackMap = new Map<string, string>();
    let trackOrder = Math.max(nextTrackOrder, orderedTrackIds.length);
    for (const idx of selectedTracks) {
        const vt = vspTracks[idx];
        const pairs: [boolean, number][] = [];
        itemBases.forEach((base, i) => {
            if (base.track_index !== idx) return;
            const pair = pairOf(i);
            if (!pairs.some(([w, m]) => w === pair[0] && m === pair[1])) pairs.push(pair);
        });
        // Split tracks are ordered by the first item of each algorithm. Rust iterates a
        // `HashSet` here, so ties keep an unspecified order; this port keeps first appearance.
        const sorted =
            pairs.length > 1
                ? pairs.sort((a, b) =>
                      partialCmp(
                          earliest.get(key(idx, ...a)) ?? Infinity,
                          earliest.get(key(idx, ...b)) ?? Infinity,
                      ),
                  )
                : [pairs[0] ?? [false, 1]];
        for (const [w, m] of sorted) {
            const id = newTrackId();
            hsTracks.push({
                id,
                name: vt.name,
                parent_id: null,
                order: trackOrder,
                muted: vt.muted,
                solo: vt.solo,
                volume: convertVolume(vt.volume),
                compose_enabled: false,
                pitch_analysis_algo: algoOf(w),
                color: trackColor(orderedTrackIds.length + hsTracks.length),
            });
            trackMap.set(key(idx, w, m), id);
            trackOrder += 1;
        }
    }

    const placed = newPlacement();
    const bpm = project.bpm > 0 ? project.bpm : 120;
    for (const [i, base] of itemBases.entries()) {
        if (!onSelected(base.track_index)) continue;
        const ext = itemExts[i];
        // Every pair of a selected track has its own track, so the exact key always resolves.
        const trackId = trackMap.get(key(base.track_index, ...pairOf(i)));
        if (trackId === undefined) continue;
        noteSynthMode(placed, trackId, ext);
        await placeVspItem(
            env,
            placed,
            { sampleRate, bpm, vspFileDir },
            base,
            ext,
            trackId,
            0,
            () => {},
        );
    }

    const projectEnd = placementEnd(placed);
    const params = buildRootParams(
        placed,
        hsTracks.map((t) => t.id),
        projectEnd,
        "nan_gaps",
    );
    for (const track of hsTracks) if (track.id in params) track.compose_enabled = true;
    return {
        ok: true,
        value: {
            timeline: vspTimeline(
                hsTracks,
                placed.clips,
                fmax(project.bpm, 1),
                projectEnd,
                params,
                trackOrder,
            ),
            skipped_files: placed.skipped,
            beats_per_bar: clamp(project.time_sig_num, 1, 32),
        },
    };
}
