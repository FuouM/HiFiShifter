/**
 * Port of `TimelineState::duplicate_clips_bulk` (`state/clips/bulk.rs`): copies of clips on
 * the same, offset, mapped or new tracks, optionally with their parameter edits; copies of
 * grouped clips go into new groups.
 */

import type {
    Clip,
    DuplicateClipsBulkPayload,
    LinkedParamCurvesPayload,
    TimelineState,
} from "../serde/kernelSchema.gen.ts";
import { syncTakeFromFlat } from "./clip.ts";
import { newId, newUuid } from "./ids.ts";
import { applyLinkedParamsToRootRange, extractLinkedParamsFromRootRange } from "./linkedParams.ts";
import { clamp, fmax } from "./numeric.ts";
import { remapTakeIds } from "./split.ts";
import { ensureProjectEndSec } from "./takes.ts";
import { resolveRootTrackId } from "./timeline.ts";
import { addTrack } from "./tracks.ts";

/** Returns the new clip ids in source order. */
export function duplicateClipsBulk(tl: TimelineState, p: DuplicateClipsBulkPayload): string[] {
    const uniqueIds = [...new Set(p.source_clip_ids)];
    const sources: Clip[] = uniqueIds.flatMap((id) => {
        const clip = tl.clips.find((c) => c.id === id);
        return clip === undefined ? [] : [structuredClone(clip)];
    });
    if (sources.length === 0) return [];
    const originalGroupIds = sources.map((c) => c.group_id);

    const trackIndexById = new Map(tl.tracks.map((t, i) => [t.id, i] as const));
    const orderedSourceTrackIds = [...new Set(sources.map((c) => c.track_id))].sort(
        (a, b) =>
            (trackIndexById.get(a) ?? Number.MAX_SAFE_INTEGER) -
            (trackIndexById.get(b) ?? Number.MAX_SAFE_INTEGER),
    );

    const explicit = new Map<string, string>();
    if (p.place_on_selected_track && tl.selected_track_id !== null) {
        const selectedIndex = tl.tracks.findIndex((t) => t.id === tl.selected_track_id);
        if (selectedIndex >= 0) {
            const neededLast = selectedIndex + Math.max(orderedSourceTrackIds.length - 1, 0);
            while (tl.tracks.length <= neededLast) addTrack(tl, "Track", null, null);
            orderedSourceTrackIds.forEach((sourceTrackId, offset) => {
                const target = tl.tracks[selectedIndex + offset];
                if (target !== undefined) explicit.set(sourceTrackId, target.id);
            });
        }
    }

    const newTracks = new Map<string, string>();
    if (p.track_mode === "NewTracks")
        for (const sourceTrackId of orderedSourceTrackIds)
            newTracks.set(sourceTrackId, addTrack(tl, "Track", null, null));

    // Extract every source's edits before any copy writes its own.
    const linkedByIndex: Array<LinkedParamCurvesPayload | null> = sources.map((source) => {
        if (!p.copy_linked_params || !(source.length_sec > 0)) return null;
        const root = resolveRootTrackId(tl, source.track_id);
        return root === null
            ? null
            : extractLinkedParamsFromRootRange(tl, root, source.start_sec, source.length_sec);
    });

    const created: string[] = [];
    sources.forEach((source, sourceIndex) => {
        let target: string;
        const mapped = explicit.get(source.track_id);
        const mode = p.track_mode;
        if (mapped !== undefined) target = mapped;
        else if (mode === "SameTrack") target = source.track_id;
        else if (mode === "NewTracks") target = newTracks.get(source.track_id) ?? source.track_id;
        else if (mode.variant === "OffsetTracks") {
            const from = trackIndexById.get(source.track_id) ?? 0;
            const to = clamp(from + mode.offset, 0, Math.max(tl.tracks.length - 1, 0));
            target = tl.tracks[to]?.id ?? source.track_id;
        } else target = mode.mapping[source.track_id] ?? source.track_id;

        const newRoot = resolveRootTrackId(tl, target);
        const linked = linkedByIndex[sourceIndex];
        const copy = structuredClone(source);
        copy.id = newId("clip");
        syncTakeFromFlat(copy);
        remapTakeIds(copy);
        copy.track_id = target;
        copy.start_sec = fmax(copy.start_sec + p.delta_sec, 0);
        if (p.rename_copies ?? true) copy.name = `${copy.name} Copy`;
        ensureProjectEndSec(tl, copy.start_sec + copy.length_sec);
        created.push(copy.id);
        tl.clips.push(copy);
        if (linked !== null && newRoot !== null)
            applyLinkedParamsToRootRange(tl, newRoot, copy.start_sec, linked);
    });

    const groupRemap = new Map<string, string>();
    for (const gid of originalGroupIds)
        if (gid !== null && !groupRemap.has(gid)) groupRemap.set(gid, newUuid());
    if (groupRemap.size > 0) {
        const createdSet = new Set(created);
        for (const clip of tl.clips) {
            if (!createdSet.has(clip.id) || clip.group_id === null) continue;
            const next = groupRemap.get(clip.group_id);
            if (next !== undefined) clip.group_id = next;
        }
    }

    if (p.select_created_clips) {
        tl.selected_clip_id = created[0] ?? null;
        const first = tl.clips.find((c) => c.id === created[0]);
        if (first !== undefined) {
            tl.selected_track_id = first.track_id;
            tl.playhead_sec = first.start_sec;
        }
    }
    return created;
}
