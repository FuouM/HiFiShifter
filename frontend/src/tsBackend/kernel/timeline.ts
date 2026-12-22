/**
 * Port of the `TimelineState` methods the project model uses (state/takes.rs, params.rs,
 * payload.rs, clips/patch.rs, tracks.rs, tempo.rs).
 */

import { typeDefault } from "../serde/codec.ts";
import type {
    TempoPointData,
    TimelineState,
    Track,
    TrackParamsState,
} from "../serde/kernelSchema.gen.ts";
import {
    activeTake,
    normalizeSourceWindow,
    normalizeTakes,
    reconcileLegacyFadeFields,
    syncTakeFromFlat,
} from "./clip.ts";
import { newId } from "./ids.ts";
import { midiPitchReference } from "./midiTake.ts";
import { clamp, dedupBy, f32, fmax, partialCmp } from "./numeric.ts";
import { keyForScaleNotes } from "./scale.ts";
import { applyTakeToClip } from "./take.ts";

/** `normalize_clip_takes`: every deserialization boundary passes through here. */
export function normalizeClipTakes(tl: TimelineState): void {
    for (const clip of tl.clips) {
        reconcileLegacyFadeFields(clip);
        normalizeTakes(clip);
    }
    projectPitchReferences(tl);
}

/** `sync_clip_takes_from_flat`. */
export function syncClipTakesFromFlat(tl: TimelineState): void {
    for (const clip of tl.clips) syncTakeFromFlat(clip);
}

/** `project_pitch_references`: dangling "from MIDI clip" provenance falls back to own notes. */
export function projectPitchReferences(tl: TimelineState): number {
    const midiTakeIds = new Map<string, Set<string>>();
    const clipsWithActiveMidi = new Set<string>();
    for (const clip of tl.clips) {
        midiTakeIds.set(
            clip.id,
            new Set(clip.takes.filter((t) => t.midi_take !== null).map((t) => t.id)),
        );
        if (activeTake(clip).midi_take !== null) clipsWithActiveMidi.add(clip.id);
    }
    let repaired = 0;
    for (const clip of tl.clips) {
        let dirty = false;
        for (const take of clip.takes) {
            const data = take.midi_take;
            if (data === null) continue;
            const target = midiPitchReference(data);
            if (target === null || typeof target === "string") continue;
            const sourceClipId = target.clip_id;
            const takeId =
                target.take_id !== null && target.take_id.length > 0 ? target.take_id : null;
            const alive =
                takeId !== null
                    ? (midiTakeIds.get(sourceClipId)?.has(takeId) ?? false)
                    : clipsWithActiveMidi.has(sourceClipId);
            if (alive) continue;
            data.pitch_target = "Own";
            dirty = true;
            repaired++;
        }
        if (dirty) applyTakeToClip(structuredClone(activeTake(clip)), clip);
    }
    return repaired;
}

export function migrateLegacyCommonCurvesInEntry(entry: TrackParamsState): void {
    const curves = entry.extra_curves;
    if (!("volume" in curves)) {
        if ("hifigan_volume" in curves) {
            curves.volume = curves.hifigan_volume;
            delete curves.hifigan_volume;
        }
    } else {
        delete curves.hifigan_volume;
    }
    delete curves.dyn_edit;
    delete curves.dyn_orig;
}

/** `migrate_legacy_common_param_curves`: `hifigan_volume` -> `volume`; dead dyn keys dropped. */
export function migrateLegacyCommonParamCurves(tl: TimelineState): void {
    for (const entry of Object.values(tl.params_by_root_track))
        migrateLegacyCommonCurvesInEntry(entry);
    for (const clip of tl.clips) {
        const curves = clip.extra_curves;
        if (curves === null) continue;
        if (!("volume" in curves)) {
            if ("hifigan_volume" in curves) {
                curves.volume = curves.hifigan_volume;
                delete curves.hifigan_volume;
            }
        } else {
            delete curves.hifigan_volume;
        }
        delete curves.dyn_edit;
        delete curves.dyn_orig;
    }
}

/** `migrate_legacy_dense_pitch_edit`: a `pitch_edit` that copies `pitch_orig` becomes all-zero. */
export function migrateLegacyDensePitchEdit(tl: TimelineState): number {
    let cleared = 0;
    for (const entry of Object.values(tl.params_by_root_track)) {
        const len = entry.pitch_orig.length;
        if (len === 0 || entry.pitch_edit.length !== len) continue;
        let denseCopy = true;
        for (let i = 0; i < len; i++) {
            const orig = entry.pitch_orig[i];
            const edit = entry.pitch_edit[i];
            if (Number.isFinite(orig) && orig > 0) {
                if (!Number.isFinite(edit) || Math.abs(f32(edit - orig)) > f32(1e-3)) {
                    denseCopy = false;
                    break;
                }
            } else if (edit !== 0) {
                denseCopy = false;
                break;
            }
        }
        if (!denseCopy) continue;
        entry.pitch_edit.fill(0);
        entry.pitch_edit_user_modified = false;
        cleared++;
    }
    return cleared;
}

/** `param_defaults::extra_param_enabled`: an on/off parameter stored as 0/1. */
function extraParamEnabled(extraParams: Record<string, number>, key: string): boolean {
    return (extraParams[key] ?? 0) >= 0.5;
}

/** `TENSION_ACTIVE_EPSILON`. */
const TENSION_ACTIVE_EPSILON = f32(1.0e-3);

/** `migrate_legacy_breath_separation`: pre-v6 projects with breath curves get the switch on. */
export function migrateLegacyBreathSeparation(tl: TimelineState, projectFileVersion: number): void {
    if (projectFileVersion >= 6) return;
    const curveEdited = (curve: number[] | undefined, defaultValue: number) =>
        curve !== undefined &&
        curve.some(
            (v) => Number.isFinite(v) && Math.abs(f32(v - defaultValue)) > TENSION_ACTIVE_EPSILON,
        );
    const hasEditedCurves = (curves: Record<string, number[]>) =>
        curveEdited(curves.hifigan_tension, 0) ||
        curveEdited(curves.hifigan_growl, 0) ||
        curveEdited(curves.breath_gain, 1);

    const needsSwitch = new Set<string>();
    for (const [rootId, entry] of Object.entries(tl.params_by_root_track)) {
        if (extraParamEnabled(entry.extra_params, "breath_enabled")) continue;
        if (hasEditedCurves(entry.extra_curves)) needsSwitch.add(rootId);
    }
    for (const clip of tl.clips) {
        if (clip.extra_curves === null || !hasEditedCurves(clip.extra_curves)) continue;
        const rootId = resolveRootTrackId(tl, clip.track_id);
        if (rootId === null) continue;
        const entry = tl.params_by_root_track[rootId];
        if (!(entry !== undefined && extraParamEnabled(entry.extra_params, "breath_enabled")))
            needsSwitch.add(rootId);
    }
    for (const rootId of needsSwitch) {
        // `entry().or_default()`: the derived Default (frame period 0, not the serde default).
        const entry = (tl.params_by_root_track[rootId] ??= typeDefault(
            "TrackParamsState",
        ) as TrackParamsState);
        entry.extra_params.breath_enabled = 1;
    }
}

/** `resolve_root_track_id`: the top of a track's parent chain. */
export function resolveRootTrackId(tl: TimelineState, trackId: string): string | null {
    if (trackId.trim().length === 0) return null;
    let cur = trackId;
    for (let safety = 0; ;) {
        const parent = tl.tracks.find((t) => t.id === cur)?.parent_id ?? null;
        if (parent === null || parent.trim().length === 0) return cur;
        cur = parent;
        safety++;
        if (safety > 2048) return cur;
    }
}

/** `restore_derived_clip_fields`: `duration_sec` from frames / sample rate. */
export function restoreDerivedClipFields(tl: TimelineState): void {
    for (const clip of tl.clips) {
        if (clip.duration_sec !== null) continue;
        if (
            clip.duration_frames !== null &&
            clip.source_sample_rate !== null &&
            clip.source_sample_rate > 0
        ) {
            clip.duration_sec = clip.duration_frames / clip.source_sample_rate;
        }
    }
}

/** `normalize_clip_source_windows`. */
export function normalizeClipSourceWindows(tl: TimelineState): number {
    let repaired = 0;
    for (const clip of tl.clips) if (normalizeSourceWindow(clip)) repaired++;
    return repaired;
}

/** `clear_untrusted_channel_seals`: a user seal without a chosen mode is forged; clear it. */
export function clearUntrustedChannelSeals(tl: TimelineState): number {
    const ORIGIN_USER = 1;
    let cleared = 0;
    for (const clip of tl.clips) {
        for (const take of clip.takes) {
            const d = take.channel_decision;
            if (d !== null && d.origin === ORIGIN_USER && d.chosen_mode === null) {
                take.channel_decision = null;
                cleared++;
            }
        }
    }
    return cleared;
}

/** `normalize_track_vec`: Vec order == display order (DFS by order), orphans become roots. */
export function normalizeTrackVec(tl: TimelineState): void {
    const total = tl.tracks.length;
    if (total === 0) return;
    const tracks = tl.tracks;
    const parentKey = (p: string | null) => (p === null ? "\u0000root" : `id:${p}`);
    const byKey = (a: number, b: number) => tracks[a].order - tracks[b].order || a - b;

    const childrenOf = new Map<string, number[]>();
    tracks.forEach((t, idx) => {
        const key = parentKey(t.parent_id);
        if (!childrenOf.has(key)) childrenOf.set(key, []);
        childrenOf.get(key)!.push(idx);
    });
    for (const siblings of childrenOf.values()) siblings.sort(byKey);

    let roots = [...(childrenOf.get(parentKey(null)) ?? [])];
    const orphanIndices: number[] = [];
    tracks.forEach((t, idx) => {
        if (t.parent_id !== null && !tracks.some((p) => p.id === t.parent_id))
            orphanIndices.push(idx);
    });
    roots.push(...orphanIndices);
    roots.sort(byKey);
    roots = dedupBy(roots, (a, b) => a === b);
    for (const idx of orphanIndices) tracks[idx].parent_id = null;

    const out: Track[] = [];
    const visited = new Array<boolean>(total).fill(false);
    const siblingRank = new Map<string, number>();
    const walk = (idx: number, depth: number): void => {
        if (depth > 64 || visited[idx]) return;
        visited[idx] = true;
        const track = structuredClone(tracks[idx]);
        const key = parentKey(track.parent_id);
        const rank = siblingRank.get(key) ?? 0;
        track.order = rank;
        siblingRank.set(key, rank + 1);
        out.push(track);
        if (depth < 64) {
            for (const child of childrenOf.get(parentKey(tracks[idx].id)) ?? [])
                walk(child, depth + 1);
        }
    };
    for (const root of roots) walk(root, 0);
    const leftovers = [...Array(total).keys()].filter((idx) => !visited[idx]).sort(byKey);
    for (const idx of leftovers) tracks[idx].parent_id = null;
    for (const idx of leftovers) walk(idx, 0);

    tl.tracks = out;
    tl.next_track_order = tl.tracks.length + 1;
}

/** `normalize_tempo_map`: sorted, clamped, starting at 0 with an explicit time signature. */
export function normalizeTempoMap(tl: TimelineState): void {
    const points = tl.tempo_map;
    if (points === null) return;
    tl.tempo_map = null;
    let valid: TempoPointData[] = [];
    for (const p of points) {
        if (p.id.trim().length === 0) continue;
        p.position_sec = fmax(p.position_sec, 0);
        p.bpm = clamp(p.bpm, 10, 960);
        p.numerator = p.numerator === null ? null : Math.min(Math.max(p.numerator, 1), 32);
        p.denominator =
            p.denominator === null
                ? null
                : [1, 2, 4, 8, 16, 32].includes(p.denominator)
                  ? p.denominator
                  : 4;
        valid.push(p);
    }
    valid.sort((a, b) => partialCmp(a.position_sec, b.position_sec));
    valid = dedupBy(valid, (a, b) => Math.abs(a.position_sec - b.position_sec) < 1e-6);
    if (valid.length === 0) return;
    if (valid[0].position_sec > 1e-9) {
        valid.unshift({
            id: newId("tp"),
            position_sec: 0,
            bpm: tl.bpm,
            numerator: 4,
            denominator: 4,
            scale: {
                key: keyForScaleNotes(tl.project_scale_notes),
                name: null,
                notes: [...tl.project_scale_notes],
            },
        });
    }
    valid[0].position_sec = 0;
    if (valid[0].numerator === null || valid[0].denominator === null) {
        valid[0].numerator = valid[0].numerator ?? 4;
        valid[0].denominator = valid[0].denominator ?? 4;
    }
    tl.tempo_map = valid;
}
