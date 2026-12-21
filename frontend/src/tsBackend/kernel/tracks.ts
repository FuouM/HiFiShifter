/**
 * Port of `state/tracks.rs`: the track command layer (add, add a tree, clone, move, remove,
 * mix state, selection). Every entry point that changes the track set, hierarchy or order
 * ends with `normalizeTrackVec`, so `tracks` order is display order.
 */

import type { TimelineState, Track } from "../serde/kernelSchema.gen.ts";
import { trackPaletteColor } from "./defaults.ts";
import { applyTrackMixPatch } from "./editOps.ts";
import { clampGain } from "./gain.ts";
import { newId } from "./ids.ts";
import { f32 } from "./numeric.ts";
import { normalizeTrackVec } from "./timeline.ts";

/** `TrackTreeNode` (wire names). */
export interface TrackTreeNode {
    name: string;
    parentIndex?: number | null;
}

function newTrack(tl: TimelineState, name: string, parentId: string | null): Track {
    const track: Track = {
        id: newId("track"),
        name,
        parent_id: parentId,
        order: tl.next_track_order,
        muted: false,
        solo: false,
        volume: 1,
        compose_enabled: false,
        pitch_analysis_algo: "NsfHifiganOnnx",
        color: trackPaletteColor(tl.tracks.length),
    };
    tl.next_track_order += 1;
    return track;
}

/** Sibling sort key `(order, Vec index)`. */
function byOrderThenIndex(tracks: readonly Track[]) {
    return (a: number, b: number) => tracks[a].order - tracks[b].order || a - b;
}

/** `place_track_among_siblings`: insert at `targetIndex` among the siblings, then normalize. */
function placeTrackAmongSiblings(tl: TimelineState, trackId: string, targetIndex: number): void {
    const ownIdx = tl.tracks.findIndex((t) => t.id === trackId);
    if (ownIdx < 0) return;
    const parentId = tl.tracks[ownIdx].parent_id;
    const siblings: number[] = [];
    tl.tracks.forEach((t, idx) => {
        if (t.parent_id === parentId && t.id !== trackId) siblings.push(idx);
    });
    siblings.sort(byOrderThenIndex(tl.tracks));
    siblings.splice(Math.min(targetIndex, siblings.length), 0, ownIdx);
    siblings.forEach((idx, rank) => {
        tl.tracks[idx].order = rank;
    });
    normalizeTrackVec(tl);
}

/** `add_track`: appends (or inserts at `index` among its siblings) and selects it. */
export function addTrack(
    tl: TimelineState,
    name: string | null,
    parentTrackId: string | null,
    index: number | null,
): string {
    const track = newTrack(tl, name ?? "Track", parentTrackId);
    tl.tracks.push(track);
    if (index !== null) placeTrackAmongSiblings(tl, track.id, index);
    else normalizeTrackVec(tl);
    tl.selected_track_id = track.id;
    return track.id;
}

/**
 * `add_track_tree`: a whole subtree in one batch; returns the new ids by input index. A
 * `parentIndex` not before the node makes it a root. Roots are placed from `insertIndex` on.
 */
export function addTrackTree(
    tl: TimelineState,
    nodes: readonly TrackTreeNode[],
    insertIndex: number | null,
): string[] {
    const ids: string[] = [];
    const rootIndices: number[] = [];
    nodes.forEach((node, index) => {
        const parent = node.parentIndex ?? null;
        const parentId = parent !== null && parent < index ? (ids[parent] ?? null) : null;
        if (parentId === null) rootIndices.push(index);
        const track = newTrack(tl, node.name, parentId);
        tl.tracks.push(track);
        ids.push(track.id);
    });
    normalizeTrackVec(tl);
    if (insertIndex !== null) {
        rootIndices.forEach((nodeIndex, offset) =>
            placeTrackAmongSiblings(tl, ids[nodeIndex], insertIndex + offset),
        );
    }
    if (rootIndices.length > 0) tl.selected_track_id = ids[rootIndices[0]];
    return ids;
}

/** Breadth-first: `trackId` and all its descendants. */
function subtreeIds(tl: TimelineState, trackId: string, limit = Infinity): string[] {
    const all = [trackId];
    for (let idx = 0; idx < all.length;) {
        const cur = all[idx];
        for (const t of tl.tracks) if (t.parent_id === cur) all.push(t.id);
        idx++;
        if (idx > limit) break;
    }
    return all;
}

/**
 * `duplicate_track`: a child track is cloned alone (with its clips); a root track with its
 * whole subtree, clips and root parameters. The clone goes right after the source.
 */
export function duplicateTrack(tl: TimelineState, trackId: string): string[] {
    const source = tl.tracks.find((t) => t.id === trackId);
    if (!source) return [];

    if (source.parent_id === null) {
        const allIds = subtreeIds(tl, trackId, 4096);
        const idMap = new Map(allIds.map((old) => [old, newId("track")]));
        const newTrackIds: string[] = [];
        for (const oldId of allIds) {
            const src = tl.tracks.find((t) => t.id === oldId);
            if (!src) continue;
            const cloned = structuredClone(src);
            cloned.id = idMap.get(oldId)!;
            cloned.parent_id = src.parent_id === null ? null : (idMap.get(src.parent_id) ?? null);
            if (oldId === trackId) cloned.name = `${cloned.name} (Copy)`;
            tl.tracks.push(cloned);
            newTrackIds.push(cloned.id);
        }
        const clips = tl.clips.filter((c) => allIds.includes(c.track_id));
        for (const clip of clips) {
            const cloned = structuredClone(clip);
            cloned.id = newId("clip");
            cloned.track_id = idMap.get(clip.track_id)!;
            tl.clips.push(cloned);
        }
        const newRootId = idMap.get(trackId)!;
        const params = tl.params_by_root_track[trackId];
        if (params !== undefined) tl.params_by_root_track[newRootId] = structuredClone(params);
        let sourceRank = 0;
        for (const t of tl.tracks) {
            if (t.id === trackId) break;
            if (t.parent_id === null) sourceRank++;
        }
        placeTrackAmongSiblings(tl, newRootId, sourceRank + 1);
        tl.selected_track_id = newRootId;
        return newTrackIds;
    }

    const parentId = source.parent_id;
    const rank = tl.tracks
        .filter((t) => t.parent_id === parentId)
        .findIndex((t) => t.id === trackId);
    const sourceRank = rank < 0 ? 0 : rank;
    const cloned = structuredClone(source);
    cloned.id = newId("track");
    cloned.name = `${cloned.name} (Copy)`;
    tl.tracks.push(cloned);
    const clips = tl.clips.filter((c) => c.track_id === trackId);
    for (const clip of clips) {
        const copy = structuredClone(clip);
        copy.id = newId("clip");
        copy.track_id = cloned.id;
        tl.clips.push(copy);
    }
    placeTrackAmongSiblings(tl, cloned.id, sourceRank + 1);
    tl.selected_track_id = cloned.id;
    return [cloned.id];
}

/** `duplicate_track_to`: clone, then move the clone's root to the drop target. */
export function duplicateTrackTo(
    tl: TimelineState,
    trackId: string,
    parentTrackId: string | null,
    targetIndex: number,
): string[] {
    const ids = duplicateTrack(tl, trackId);
    if (ids.length > 0) moveTrack(tl, ids[0], targetIndex, parentTrackId);
    return ids;
}

/** `remove_track`: the track, its descendants and their clips; the last root stays. */
export function removeTrack(tl: TimelineState, trackId: string): void {
    const target = tl.tracks.find((t) => t.id === trackId);
    if (target !== undefined && target.parent_id === null) {
        if (tl.tracks.filter((t) => t.parent_id === null).length <= 1) return;
    }
    const remove = new Set(subtreeIds(tl, trackId));
    tl.clips = tl.clips.filter((c) => !remove.has(c.track_id));
    tl.tracks = tl.tracks.filter((t) => !remove.has(t.id));
    if (tl.selected_track_id === trackId) tl.selected_track_id = tl.tracks[0]?.id ?? null;
    const selectedClip = tl.selected_clip_id;
    if (selectedClip !== null && !tl.clips.some((c) => c.id === selectedClip))
        tl.selected_clip_id = null;
    normalizeTrackVec(tl);
}

/**
 * `move_track`: reparent and place among the new siblings. A parent that is missing, the
 * track itself or one of its descendants is refused (no cycles).
 */
export function moveTrack(
    tl: TimelineState,
    trackId: string,
    targetIndex: number,
    parentTrackId: string | null,
): void {
    if (parentTrackId !== null) {
        if (parentTrackId === trackId) return;
        if (!tl.tracks.some((t) => t.id === parentTrackId)) return;
        let cursor = parentTrackId;
        for (let safety = 0; ;) {
            const next = tl.tracks.find((t) => t.id === cursor)?.parent_id ?? null;
            if (next === null) break;
            if (next === trackId) return;
            cursor = next;
            safety++;
            if (safety > tl.tracks.length) return;
        }
    }
    const track = tl.tracks.find((t) => t.id === trackId);
    if (track) track.parent_id = parentTrackId;
    placeTrackAmongSiblings(tl, trackId, targetIndex);
}

/** `set_track_state` (app policy: volume clamped, colour and name accepted). */
export function setTrackState(
    tl: TimelineState,
    trackId: string,
    state: {
        muted?: boolean | null;
        solo?: boolean | null;
        volume?: number | null;
        composeEnabled?: boolean | null;
        pitchAnalysisAlgo?: Track["pitch_analysis_algo"] | null;
        color?: string | null;
        name?: string | null;
    },
): void {
    const track = tl.tracks.find((t) => t.id === trackId);
    if (!track) return;
    applyTrackMixPatch(
        {
            muted: state.muted,
            solo: state.solo,
            volume: state.volume == null ? null : clampGain(f32(state.volume)),
            compose_enabled: state.composeEnabled,
            pitch_analysis_algo: state.pitchAnalysisAlgo,
        },
        track,
    );
    if (state.color != null) track.color = state.color;
    if (state.name != null) {
        const trimmed = state.name.trim();
        if (trimmed.length > 0) track.name = trimmed;
    }
}

/** `select_track`: only an existing track. */
export function selectTrack(tl: TimelineState, trackId: string): void {
    if (tl.tracks.some((t) => t.id === trackId)) tl.selected_track_id = trackId;
}

/** `visual_track_ids`: DFS display order (top to bottom), as the track payload. */
export function visualTrackIds(tl: TimelineState): string[] {
    const byParent = new Map<string | null, Track[]>();
    for (const t of tl.tracks) {
        const group = byParent.get(t.parent_id) ?? [];
        group.push(t);
        byParent.set(t.parent_id, group);
    }
    // Stable sort by order (Rust `sort_by_key` is stable).
    for (const group of byParent.values()) group.sort((a, b) => a.order - b.order);
    const out: string[] = [];
    const walk = (t: Track): void => {
        out.push(t.id);
        for (const child of byParent.get(t.id) ?? []) walk(child);
    };
    for (const root of byParent.get(null) ?? []) walk(root);
    return out;
}
