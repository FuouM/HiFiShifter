/**
 * Port of src-tauri `project_fragment.rs`: a self-contained piece of a project (tracks, clips,
 * root params and, for clip selections, each clip's automation slice) for the timeline
 * clipboard, track copy / paste and project merge, its MessagePack form (`rmp_serde`,
 * named fields), and the merge of a fragment into a timeline with every id remapped.
 */

import { decode, encode, SerdeError } from "../serde/codec.ts";
import { MANUAL_DEFAULTS } from "../serde/manualCodecs.ts";
import type {
    Clip,
    LinkedParamCurvesPayload,
    ParamBlockEditSet,
    PitchAnalysisAlgo,
    TimelineState,
    Track,
    TrackParamsState,
} from "../serde/kernelSchema.gen.ts";
import { ser, toMsgpack, type Ser } from "../serde/ser.ts";
import { isWireObject, parseMsgpackWire, type Wire } from "../serde/wire.ts";
import { normalizeTakes, reconcileLegacyFadeFields } from "./clip.ts";
import { DEFAULT_FRAME_PERIOD_MS, defaultTimelineState } from "./defaults.ts";
import { clipFrameWindow } from "./frameGrid.ts";
import { newId } from "./ids.ts";
import { roundHalfAway } from "./interchange/rustText.ts";
import {
    applyLinkedParamsToRootRange,
    automationCurvePadValue,
    ensureParamsForRoot,
    extractLinkedParamsFromRootRange,
} from "./linkedParams.ts";
import { fmax, fmin } from "./numeric.ts";
import { remapTakeIds } from "./split.ts";
import { ensureProjectEndSec } from "./takes.ts";
import { normalizeTrackVec, resolveRootTrackId } from "./timeline.ts";

/** `ErrorCode` texts of the fragment builders. */
export const FRAGMENT_ERROR = {
    noClipsSelected: "no_clips_selected",
    noTracksSelected: "no_tracks_selected",
    trackNotFound: "track_not_found",
} as const;

export type ProjectFragmentKind = "clips" | "tracks" | "project";

export interface ProjectFragment {
    version: number;
    kind: ProjectFragmentKind;
    source_project_name: string;
    timeline: TimelineState;
    /** Per-source-clip automation slices of a clip selection (empty for tracks / project). */
    linked_params_by_clip: Record<string, LinkedParamCurvesPayload>;
}

// ── MessagePack form ────────────────────────────────────────────────────────────────────

/** `ProjectFragment::encode`: `rmp_serde::to_vec_named` (fields in declaration order). */
export function encodeFragment(f: ProjectFragment): Uint8Array {
    const entries: [string, Ser][] = [
        ["version", ser.int(f.version)],
        ["kind", f.kind],
        ["source_project_name", f.source_project_name],
        ["timeline", encode("TimelineState", f.timeline)],
    ];
    const linked = Object.keys(f.linked_params_by_clip).sort();
    if (linked.length > 0)
        entries.push([
            "linked_params_by_clip",
            ser.map(
                linked.map((k) => [
                    k,
                    encode("LinkedParamCurvesPayload", f.linked_params_by_clip[k]),
                ]),
            ),
        ]);
    return toMsgpack(ser.map(entries));
}

const KINDS: readonly string[] = ["clips", "tracks", "project"];

function field(obj: Record<string, Wire>, key: string): Wire {
    if (!(key in obj)) throw new SerdeError("", `missing field \`${key}\``);
    return obj[key];
}

/**
 * `ProjectFragment::decode`: the named-field MessagePack form, versions 1 and 2. (rmp_serde
 * also reads a struct written as an array; no HiFiShifter writer produces one.)
 */
export function decodeFragment(
    bytes: Uint8Array,
): { ok: true; value: ProjectFragment } | { ok: false; error: string } {
    let fragment: ProjectFragment;
    try {
        const w = parseMsgpackWire(bytes);
        if (!isWireObject(w))
            throw new SerdeError("", "invalid type, expected struct ProjectFragment");
        const version = field(w, "version");
        if (
            !(typeof version === "number" || typeof version === "bigint") ||
            !Number.isInteger(Number(version)) ||
            Number(version) < 0 ||
            Number(version) > 0xffff_ffff
        )
            throw new SerdeError("", "invalid value for `version`, expected u32");
        const kind = field(w, "kind");
        if (typeof kind !== "string" || !KINDS.includes(kind))
            throw new SerdeError("", "unknown variant for `kind`");
        const name = field(w, "source_project_name");
        if (typeof name !== "string") throw new SerdeError("", "invalid type, expected a string");
        const linked: Record<string, LinkedParamCurvesPayload> = {};
        const rawLinked = w.linked_params_by_clip;
        if (rawLinked !== undefined) {
            if (!isWireObject(rawLinked)) throw new SerdeError("", "invalid type, expected a map");
            for (const [k, v] of Object.entries(rawLinked))
                linked[k] = decode("LinkedParamCurvesPayload", v) as LinkedParamCurvesPayload;
        }
        fragment = {
            version: Number(version),
            kind: kind as ProjectFragmentKind,
            source_project_name: name,
            timeline: decode("TimelineState", field(w, "timeline")) as TimelineState,
            linked_params_by_clip: linked,
        };
    } catch (e) {
        return { ok: false, error: `clipboard_parse_failed: ${(e as Error).message}` };
    }
    if (fragment.version !== 1 && fragment.version !== 2)
        return {
            ok: false,
            error: `clipboard_parse_failed: unsupported version ${fragment.version}`,
        };
    return { ok: true, value: fragment };
}

// ── building ────────────────────────────────────────────────────────────────────────────

const clipEndSec = (clip: Clip) => fmax(clip.start_sec + clip.length_sec, 0);
const maxClipEndSec = (tl: TimelineState) => tl.clips.reduce((m, c) => fmax(m, clipEndSec(c)), 0);

/** `Clip::clear_waveform_preview_caches`: the projection and every take. */
export function clearWaveformPreviewCaches(clip: Clip): void {
    clip.waveform_preview = null;
    for (const take of clip.takes) take.waveform_preview = null;
}

function minimalTimelineShell(source: TimelineState): TimelineState {
    const tl = defaultTimelineState();
    tl.bpm = source.bpm;
    tl.playhead_sec = source.playhead_sec;
    tl.project_sec = source.project_sec;
    tl.project_scale_notes = [...source.project_scale_notes];
    tl.selected_track_id = null;
    tl.selected_clip_id = null;
    tl.next_track_order = 1;
    return tl;
}

function withAncestors(tl: TimelineState, trackIds: readonly string[]): Set<string> {
    const selected = new Set<string>();
    for (const start of trackIds) {
        let cursor: string | null = start;
        while (cursor !== null) {
            if (selected.has(cursor)) break;
            selected.add(cursor);
            const id: string = cursor;
            cursor = tl.tracks.find((t) => t.id === id)?.parent_id ?? null;
        }
    }
    return selected;
}

function withAncestorsAndDescendants(tl: TimelineState, trackIds: readonly string[]): Set<string> {
    const selected = withAncestors(tl, trackIds);
    const queue = [...trackIds];
    while (queue.length > 0) {
        const id = queue.pop()!;
        for (const child of tl.tracks.filter((t) => t.parent_id === id))
            if (!selected.has(child.id)) {
                selected.add(child.id);
                queue.push(child.id);
            }
    }
    return selected;
}

/** The source's Vec order is its display order: filtering keeps it. */
const orderedSelectedTracks = (tl: TimelineState, selected: Set<string>): Track[] =>
    tl.tracks.filter((t) => selected.has(t.id)).map((t) => structuredClone(t));

function selectedClips(tl: TimelineState, clipIds: readonly string[]): Clip[] {
    const unique = new Set(clipIds);
    return tl.clips.filter((c) => unique.has(c.id)).map((c) => structuredClone(c));
}

/**
 * `build_clip_fragment`. A selection that covers every clip of each root it touches becomes
 * a tracks fragment of those roots (whole groups with their full curves).
 */
export function buildClipFragment(
    tl: TimelineState,
    clipIds: readonly string[],
    sourceProjectName: string,
): { ok: true; value: ProjectFragment } | { ok: false; error: string } {
    const clips = selectedClips(tl, clipIds);
    if (clips.length === 0) return { ok: false, error: FRAGMENT_ERROR.noClipsSelected };

    const selectedIds = new Set(clips.map((c) => c.id));
    const roots = new Set<string>();
    for (const clip of clips) {
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root !== null) roots.add(root);
    }
    const fullSubtrees =
        roots.size > 0 &&
        [...roots].every((root) =>
            tl.clips
                .filter((c) => resolveRootTrackId(tl, c.track_id) === root)
                .every((c) => selectedIds.has(c.id)),
        );
    if (fullSubtrees) return buildTrackFragment(tl, [...roots].sort(), sourceProjectName);

    const owning = [...new Set(clips.map((c) => c.track_id))].sort();
    const fragmentTl = minimalTimelineShell(tl);
    fragmentTl.tracks = orderedSelectedTracks(tl, withAncestors(tl, owning));
    for (const clip of clips) clearWaveformPreviewCaches(clip);
    fragmentTl.clips = clips;
    fragmentTl.project_sec = Math.ceil(fmax(maxClipEndSec(fragmentTl), 4));
    fragmentTl.next_track_order = fragmentTl.tracks.length + 1;

    const source = structuredClone(tl);
    const linked: Record<string, LinkedParamCurvesPayload> = {};
    for (const clip of fragmentTl.clips) {
        const root = resolveRootTrackId(source, clip.track_id);
        if (root === null) continue;
        linked[clip.id] = extractLinkedParamsFromRootRange(
            source,
            root,
            clip.start_sec,
            clip.length_sec,
        );
    }
    return {
        ok: true,
        value: {
            version: 2,
            kind: "clips",
            source_project_name: sourceProjectName,
            timeline: fragmentTl,
            linked_params_by_clip: linked,
        },
    };
}

/** `build_track_fragment`: the tracks with their ancestors and descendants. */
export function buildTrackFragment(
    tl: TimelineState,
    trackIds: readonly string[],
    sourceProjectName: string,
): { ok: true; value: ProjectFragment } | { ok: false; error: string } {
    if (trackIds.length === 0) return { ok: false, error: FRAGMENT_ERROR.noTracksSelected };
    const selected = withAncestorsAndDescendants(tl, trackIds);
    const tracks = orderedSelectedTracks(tl, selected);
    if (tracks.length === 0) return { ok: false, error: FRAGMENT_ERROR.trackNotFound };

    const fragmentTl = minimalTimelineShell(tl);
    fragmentTl.tracks = tracks;
    fragmentTl.clips = tl.clips
        .filter((c) => selected.has(c.track_id))
        .map((c) => {
            const clip = structuredClone(c);
            clearWaveformPreviewCaches(clip);
            return clip;
        });
    fragmentTl.project_sec = Math.ceil(fmax(maxClipEndSec(fragmentTl), 4));
    fragmentTl.next_track_order = fragmentTl.tracks.length + 1;
    for (const [root, params] of Object.entries(tl.params_by_root_track))
        if (selected.has(root)) fragmentTl.params_by_root_track[root] = structuredClone(params);
    return {
        ok: true,
        value: {
            version: 2,
            kind: "tracks",
            source_project_name: sourceProjectName,
            timeline: fragmentTl,
            linked_params_by_clip: {},
        },
    };
}

/** `build_project_fragment`: the whole timeline (taken, not copied). */
export function buildProjectFragment(
    tl: TimelineState,
    sourceProjectName: string,
): ProjectFragment {
    for (const clip of tl.clips) clearWaveformPreviewCaches(clip);
    tl.project_sec = Math.ceil(fmax(maxClipEndSec(tl), 4));
    return {
        version: 2,
        kind: "project",
        source_project_name: sourceProjectName,
        timeline: tl,
        linked_params_by_clip: {},
    };
}

// ── merging ─────────────────────────────────────────────────────────────────────────────

export type FragmentTrackPlacement = "append_at_end" | "selected_tracks_relative";

export interface FragmentMergeOptions {
    /** The earliest imported clip lands here; spacing is kept. */
    anchorSec: number | null;
    trackPlacement: FragmentTrackPlacement;
}

export interface FragmentMergeResult {
    created_track_ids: string[];
    created_clip_ids: string[];
    imported_track_count: number;
    imported_clip_count: number;
}

/** `SynthPipelineKind::from_track_algo` as far as the curve pads tell kinds apart. */
const isHifigan = (algo: PitchAnalysisAlgo | undefined) =>
    algo === undefined ? false : algo === "NsfHifiganOnnx" || algo === "Unknown";

function shiftCurve(curve: readonly number[], delta: number, pad: number): number[] {
    if (delta === 0) return [...curve];
    if (delta > 0) return [...Array<number>(delta).fill(pad), ...curve];
    const n = -delta;
    return n >= curve.length ? [] : curve.slice(n);
}

/** `shift_track_params_for_merge`: the bulk curves move with the pasted clips. */
function shiftTrackParams(
    params: TrackParamsState,
    delta: number,
    hifigan: boolean,
): TrackParamsState {
    const out = structuredClone(params);
    out.param_block_edits = MANUAL_DEFAULTS.ParamBlockEditSet() as ParamBlockEditSet;
    out.param_block_view = null;
    out.pitch_orig = shiftCurve(params.pitch_orig, delta, 0);
    out.pitch_edit = shiftCurve(params.pitch_edit, delta, 0);
    out.tension_edit = shiftCurve(params.tension_edit, delta, 0);
    out.pending_pitch_offset =
        params.pending_pitch_offset === null
            ? null
            : shiftCurve(params.pending_pitch_offset, delta, 0);
    out.extra_curves = Object.fromEntries(
        Object.entries(params.extra_curves).map(([k, c]) => [
            k,
            shiftCurve(c, delta, automationCurvePadValue(hifigan, k)),
        ]),
    );
    return out;
}

function writeShiftedRange(
    dst: number[],
    src: readonly number[],
    start: number,
    count: number,
    pad: number,
): void {
    while (dst.length < start + count) dst.push(pad);
    for (let i = start; i < start + count; i++) dst[i] = src[i] ?? pad;
}

/** `apply_shifted_params_range`: copy semantics into an existing root, the pasted span only. */
function applyShiftedParamsRange(
    tl: TimelineState,
    root: string,
    shifted: TrackParamsState,
    startSec: number,
    lengthSec: number,
    hifigan: boolean,
): void {
    ensureParamsForRoot(tl, root);
    const [start, end] = clipFrameWindow(startSec, lengthSec, fmax(DEFAULT_FRAME_PERIOD_MS, 0.1));
    const count = end - start;
    const entry = tl.params_by_root_track[root];
    if (entry === undefined) return;
    writeShiftedRange(entry.pitch_orig, shifted.pitch_orig, start, count, 0);
    if (shifted.pitch_edit_user_modified && shifted.pitch_edit.some((v) => v !== 0)) {
        writeShiftedRange(entry.pitch_edit, shifted.pitch_edit, start, count, 0);
        entry.pitch_edit_user_modified = true;
    }
    writeShiftedRange(entry.tension_edit, shifted.tension_edit, start, count, 0);
    for (const [key, curve] of Object.entries(entry.extra_curves)) {
        const pad = automationCurvePadValue(hifigan, key);
        const src = shifted.extra_curves[key] ?? Array<number>(count).fill(pad);
        writeShiftedRange(curve, src, start, count, pad);
    }
    for (const [key, src] of Object.entries(shifted.extra_curves)) {
        if (key in entry.extra_curves) continue;
        const curve: number[] = [];
        writeShiftedRange(curve, src, start, count, automationCurvePadValue(hifigan, key));
        entry.extra_curves[key] = curve;
    }
}

function pushClonedTrack(tl: TimelineState, source: Track, parentId: string | null): string {
    const id = newId("track");
    const order = tl.next_track_order;
    tl.next_track_order += 1;
    tl.tracks.push({ ...structuredClone(source), id, parent_id: parentId, order });
    return id;
}

/** Display order: roots by order, children depth-first after their parent (depth ≤ 64). */
function displayTrackOrder(tl: TimelineState): string[] {
    const byParent = new Map<string | null, Track[]>();
    for (const t of tl.tracks) {
        const list = byParent.get(t.parent_id) ?? [];
        list.push(t);
        byParent.set(t.parent_id, list);
    }
    for (const list of byParent.values()) list.sort((a, b) => a.order - b.order);
    const out: string[] = [];
    const walk = (t: Track, depth: number) => {
        if (depth > 64) return;
        out.push(t.id);
        for (const child of byParent.get(t.id) ?? []) walk(child, depth + 1);
    };
    for (const root of byParent.get(null) ?? []) walk(root, 0);
    return out;
}

function clipTracksInDisplayOrder(source: TimelineState): Track[] {
    const withClips = new Set(source.clips.map((c) => c.track_id));
    if (withClips.size === 0) return [];
    return displayTrackOrder(source)
        .filter((id) => withClips.has(id))
        .map((id) => source.tracks.find((t) => t.id === id)!)
        .filter((t) => t !== undefined);
}

function pushTrackAtDisplayEnd(tl: TimelineState, source: Track): string {
    const maxRootOrder = tl.tracks
        .filter((t) => t.parent_id === null)
        .reduce((m, t) => Math.max(m, t.order), Number.NEGATIVE_INFINITY);
    const order = Math.max(
        tl.next_track_order,
        (Number.isFinite(maxRootOrder) ? maxRootOrder : 0) + 1,
    );
    tl.next_track_order = order + 1;
    const id = newId("track");
    tl.tracks.push({ ...structuredClone(source), id, parent_id: null, order });
    return id;
}

/**
 * `merge_project_fragment`: every imported id is remapped, so a paste can repeat. Clips keep
 * their spacing from `anchorSec`; params follow the clips (copy semantics into existing
 * roots, wholesale into new ones); the first pasted clip becomes the selection.
 */
export function mergeProjectFragment(
    tl: TimelineState,
    fragment: ProjectFragment,
    options: FragmentMergeOptions,
): FragmentMergeResult {
    const source = fragment.timeline;
    const empty = {
        created_track_ids: [],
        created_clip_ids: [],
        imported_track_count: 0,
        imported_clip_count: 0,
    };
    if (source.tracks.length === 0 && source.clips.length === 0) return empty;

    const minStart = source.clips.reduce((m, c) => fmin(m, c.start_sec), Infinity);
    const offset =
        Number.isFinite(minStart) && options.anchorSec !== null ? options.anchorSec - minStart : 0;

    const trackMap = new Map<string, string>();
    const sourceTracks = source.tracks;
    const preExisting = new Set(tl.tracks.map((t) => t.id));
    const sourceRoots = sourceTracks
        .filter((t) => t.parent_id === null)
        .sort((a, b) => a.order - b.order);

    if (options.trackPlacement === "append_at_end") {
        for (const root of sourceRoots) trackMap.set(root.id, pushClonedTrack(tl, root, null));
        for (const t of sourceTracks) {
            if (t.parent_id === null) continue;
            const parent = trackMap.get(t.parent_id);
            if (parent === undefined) continue;
            trackMap.set(t.id, pushClonedTrack(tl, t, parent));
        }
    } else {
        const clipTracks = clipTracksInDisplayOrder(source);
        const display = displayTrackOrder(tl);
        const selectedIndex =
            tl.selected_track_id === null ? -1 : display.indexOf(tl.selected_track_id);
        const from = selectedIndex < 0 ? 0 : selectedIndex;
        clipTracks.forEach((t, i) => {
            let mapped = display[from + i];
            if (mapped === undefined) {
                mapped = pushTrackAtDisplayEnd(tl, t);
                display.push(mapped);
            }
            trackMap.set(t.id, mapped);
        });
        // Params are keyed by source root: an unmapped root (clips on a child) goes to the
        // target root of its first clip-bearing descendant.
        for (const sourceRoot of Object.keys(source.params_by_root_track).sort()) {
            if (trackMap.has(sourceRoot)) continue;
            const carrier = clipTracks.find((t) => resolveRootTrackId(source, t.id) === sourceRoot);
            const mapped = carrier === undefined ? undefined : trackMap.get(carrier.id);
            const target = mapped === undefined ? null : resolveRootTrackId(tl, mapped);
            if (target !== null) trackMap.set(sourceRoot, target);
        }
    }

    const clipMap = new Map<string, string>();
    const groupMap = new Map<string, string>();
    const created: string[] = [];
    for (const sourceClip of source.clips) {
        const mappedTrack = trackMap.get(sourceClip.track_id);
        if (mappedTrack === undefined) continue;
        const clip = structuredClone(sourceClip);
        reconcileLegacyFadeFields(clip);
        clip.id = newId("clip");
        clip.track_id = mappedTrack;
        if (sourceClip.group_id !== null) {
            let g = groupMap.get(sourceClip.group_id);
            if (g === undefined) {
                g = newId("group");
                groupMap.set(sourceClip.group_id, g);
            }
            clip.group_id = g;
        } else clip.group_id = null;
        clip.start_sec = fmax(clip.start_sec + offset, 0);
        // Project the takes first, then drop the previews (the other way round writes stale
        // take previews back into the projection).
        normalizeTakes(clip);
        clearWaveformPreviewCaches(clip);
        remapTakeIds(clip);
        clipMap.set(sourceClip.id, clip.id);
        ensureProjectEndSec(tl, clipEndSec(clip));
        tl.clips.push(clip);
        created.push(clip.id);
    }

    for (const sourceRoot of Object.keys(source.params_by_root_track).sort()) {
        const params = source.params_by_root_track[sourceRoot];
        const mappedRoot = trackMap.get(sourceRoot);
        if (mappedRoot === undefined) continue;
        const hifigan = isHifigan(
            sourceTracks.find((t) => t.id === sourceRoot)?.pitch_analysis_algo,
        );
        const delta = roundHalfAway((offset * 1000) / fmax(params.frame_period_ms, 0.1));
        const shifted = shiftTrackParams(params, delta, hifigan);
        if (preExisting.has(mappedRoot)) {
            for (const id of clipMap.values()) {
                const clip = tl.clips.find((c) => c.id === id);
                if (clip === undefined || resolveRootTrackId(tl, clip.track_id) !== mappedRoot)
                    continue;
                applyShiftedParamsRange(
                    tl,
                    mappedRoot,
                    shifted,
                    clip.start_sec,
                    clip.length_sec,
                    hifigan,
                );
            }
        } else {
            tl.params_by_root_track[mappedRoot] = shifted;
        }
        if (params.pitch_edit_user_modified) {
            const track = tl.tracks.find((t) => t.id === mappedRoot);
            if (track !== undefined) track.compose_enabled = true;
        }
    }

    for (const sourceClipId of Object.keys(fragment.linked_params_by_clip).sort()) {
        const mappedId = clipMap.get(sourceClipId);
        const clip = mappedId === undefined ? undefined : tl.clips.find((c) => c.id === mappedId);
        if (clip === undefined) continue;
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root === null) continue;
        applyLinkedParamsToRootRange(
            tl,
            root,
            clip.start_sec,
            fragment.linked_params_by_clip[sourceClipId],
        );
    }

    for (const g of source.disabled_group_ids) {
        const mapped = groupMap.get(g);
        if (mapped !== undefined) tl.disabled_group_ids.add(mapped);
    }

    const createdTracks = sourceTracks.flatMap((t) => {
        const mapped = trackMap.get(t.id);
        return mapped === undefined ? [] : [mapped];
    });
    if (created.length > 0) {
        tl.selected_clip_id = created[0];
        const clip = tl.clips.find((c) => c.id === created[0]);
        if (clip !== undefined) {
            tl.selected_track_id = clip.track_id;
            tl.playhead_sec = clip.start_sec;
        }
    } else {
        const first = sourceTracks[0] === undefined ? undefined : trackMap.get(sourceTracks[0].id);
        if (first !== undefined) tl.selected_track_id = first;
    }

    const result = {
        created_track_ids: createdTracks,
        created_clip_ids: created,
        imported_track_count: new Set(trackMap.values()).size,
        imported_clip_count: created.length,
    };
    normalizeTrackVec(tl);
    return result;
}
