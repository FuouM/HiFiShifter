/**
 * Port of `interchange/reaper/import.rs`: REAPER project / clipboard data (parsed by
 * `parser.ts`) into a `TimelineState`. Design notes:
 * docs/backend/hifishifter-kernel/interchange/reaper/import.md
 */

import type {
    Clip,
    TempoPointData,
    TimelineState,
    Track,
    TrackParamsState,
} from "../../../serde/kernelSchema.gen.ts";
import { typeDefault } from "../../../serde/codec.ts";
import { defaultPitchSourceOptions } from "../../../serde/manualCodecs.ts";
import { groupClips } from "../../clipMoves.ts";
import { activeTakeIndex } from "../../clip.ts";
import { f32, fmax } from "../../numeric.ts";
import type { Result } from "../../takes.ts";
import { applyTakeToClip, syncLegacyMidiMirror } from "../../take.ts";
import { normalizeClipTakes } from "../../timeline.ts";
import { newTrackId, trackColor } from "../common.ts";
import type { ReaperData, ReaperEnvelope, ReaperTrack } from "./model.ts";
import { reaperPanToHifi } from "./pan.ts";
import { parseClipboardBytes, parseRppFile } from "./parser.ts";
import {
    MUTE_ENV_TYPES,
    MUTE_GATE_KEY,
    PAN_ENV_TYPES,
    VOL_ENV_TYPES,
    buildExtraCurvesFromAccum,
    envTypeMatches,
    envelopeIsActive,
    findActiveEnvelope,
    overwriteAccumSpan,
    reaperEnvPoints,
    reaperPanEnvPoints,
    type EnvPoint,
} from "./importEnvelopes.ts";
import { type ImportEnv, processItem } from "./importItems.ts";
import {
    type CurveAccum,
    FRAME_PERIOD,
    FrameAccum,
    buildPitchFrames,
    clampF,
    convertVolume,
    usize,
} from "./importShared.ts";

export type { ImportEnv } from "./importItems.ts";

export interface ReaperImportResult {
    timeline: TimelineState;
    skipped_files: string[];
    beats_per_bar: number;
    /** Tempo map from TEMPO / TEMPOENVEX (null when there is no real change). */
    tempo_map: TempoPointData[] | null;
}

const PROJECT_SCALE_NOTES = [0, 2, 4, 5, 7, 9, 11];

/** `import_rpp`: a `.rpp` file; relative sources resolve against its folder. */
export async function importRpp(
    path: string,
    asPitchSource: boolean,
    env: ImportEnv,
): Promise<Result<ReaperImportResult>> {
    const parsed = await parseRppFile(path, env.fs, env.paths);
    if (!parsed.ok) return parsed;
    const dir = env.paths.parent(path) ?? ".";
    const result = await convertReaperData(parsed.value, dir, 120.0, env);
    applyMidiImportPitchSource(result, asPitchSource);
    return { ok: true, value: result };
}

/**
 * `apply_midi_import_pitch_source`: sets the pitch-source flag on the MIDI projections, then
 * refreshes the legacy mirror from the takes (`Clip::sync_legacy_midi_mirror`).
 */
function applyMidiImportPitchSource(result: ReaperImportResult, asPitchSource: boolean): void {
    for (const clip of result.timeline.clips) {
        const data = clip.midi_take;
        if (data === null) continue;
        data.pitch_source = { enabled: asPitchSource, options: defaultPitchSourceOptions() };
        if (asPitchSource) data.preview.enabled = false;
    }
    for (const clip of result.timeline.clips) {
        if (clip.midi_take === null) continue;
        for (const take of clip.takes) syncLegacyMidiMirror(take);
        const active = clip.takes[activeTakeIndex(clip)];
        if (active !== undefined) applyTakeToClip(structuredClone(active), clip);
    }
}

/** What a clipboard paste targets (`import_reaper_clipboard`'s arguments). */
export interface ClipboardTarget {
    playheadSec: number;
    /** Index of the selected track in `orderedTrackIds`. */
    selectedTrackIdx: number;
    orderedTrackIds: readonly string[];
    orderedTrackVolumes: readonly number[];
    projectBpm: number;
    nextTrackOrder: number;
}

/**
 * `import_reaper_clipboard`: TRACK data makes new tracks; plain items paste onto the selected
 * track and the ones below (TRACKSKIP), aligned to the cursor.
 */
export async function importReaperClipboard(
    data: Uint8Array,
    target: ClipboardTarget,
    asPitchSource: boolean,
    env: ImportEnv,
): Promise<Result<ReaperImportResult>> {
    const parsed = parseClipboardBytes(data);
    if (!parsed.ok) return parsed;
    const result = parsed.value.is_track_data
        ? await convertReaperData(parsed.value, null, target.projectBpm, env)
        : await convertItemsToExistingTracks(parsed.value, target, env);
    applyMidiImportPitchSource(result, asPitchSource);
    return { ok: true, value: result };
}

function paramsEntry(
    params: Record<string, TrackParamsState>,
    trackId: string,
    framePeriodMs: number,
): TrackParamsState {
    let entry = params[trackId];
    if (entry === undefined) {
        entry = typeDefault("TrackParamsState") as TrackParamsState;
        entry.frame_period_ms = framePeriodMs;
        params[trackId] = entry;
    }
    return entry;
}

function projectEnd(clips: readonly Clip[]): number {
    return clips.reduce((m, c) => fmax(m, c.start_sec + c.length_sec), 32.0);
}

function totalFramesFor(end: number, framePeriodMs: number): number {
    return Math.max(usize(Math.ceil((end * 1000.0) / framePeriodMs)), 1);
}

function beatsPerBar(data: ReaperData): number {
    return data.tempo === null ? 4 : Math.min(Math.max(data.tempo.beats_per_bar, 1), 32);
}

function groupByReaperId(tl: TimelineState, groups: Map<number, string[]>): void {
    for (const ids of groups.values()) groupClips(tl, ids);
}

async function convertItemsToExistingTracks(
    data: ReaperData,
    target: ClipboardTarget,
    env: ImportEnv,
): Promise<ReaperImportResult> {
    const skippedFiles: string[] = [];
    const clips: Clip[] = [];
    const groups = new Map<number, string[]>();
    const newTracks: Track[] = [];
    const createdTrackIds = new Map<number, string>();
    const pitchByTrack = new Map<string, FrameAccum>();
    const curvesByTrack = new Map<string, CurveAccum>();
    const ids = target.orderedTrackIds;
    let nextOrder = Math.max(target.nextTrackOrder, ids.length);

    const minPosition = data.tracks
        .flatMap((t) => t.items)
        .reduce((m, item) => Math.min(m, item.position), Infinity);
    const timeOffset = Number.isFinite(minPosition) ? target.playheadSec - minPosition : 0.0;

    for (const [trackIdx, reaperTrack] of data.tracks.entries()) {
        const offset = data.track_offsets[trackIdx] ?? trackIdx;
        const targetIdx = target.selectedTrackIdx + offset;
        let targetTrackId: string;
        if (targetIdx < ids.length) targetTrackId = ids[targetIdx];
        else if (createdTrackIds.has(targetIdx)) targetTrackId = createdTrackIds.get(targetIdx)!;
        else {
            targetTrackId = newTrackId();
            newTracks.push({
                id: targetTrackId,
                name: `Track ${nextOrder + 1}`,
                parent_id: null,
                order: nextOrder,
                muted: false,
                solo: false,
                volume: 1.0,
                compose_enabled: false,
                pitch_analysis_algo: "NsfHifiganOnnx",
                color: trackColor(ids.length + newTracks.length),
            });
            createdTrackIds.set(targetIdx, targetTrackId);
            nextOrder += 1;
        }

        if (!pitchByTrack.has(targetTrackId)) pitchByTrack.set(targetTrackId, new FrameAccum());
        if (!curvesByTrack.has(targetTrackId)) curvesByTrack.set(targetTrackId, new Map());
        for (const item of reaperTrack.items) {
            const made = await processItem(
                item,
                targetTrackId,
                null,
                timeOffset,
                clips,
                skippedFiles,
                pitchByTrack.get(targetTrackId)!,
                curvesByTrack.get(targetTrackId)!,
                target.projectBpm,
                env,
            );
            if (item.group_id !== null) pushGroup(groups, item.group_id, made);
        }

        // ENVSEG track envelope segments carried by the item clipboard.
        for (const envelope of reaperTrack.envelopes) {
            if (!envelopeIsActive(envelope)) continue;
            const key = envTypeMatches(envelope.env_type, VOL_ENV_TYPES)
                ? "volume"
                : envTypeMatches(envelope.env_type, PAN_ENV_TYPES)
                  ? "pan"
                  : envTypeMatches(envelope.env_type, MUTE_ENV_TYPES)
                    ? MUTE_GATE_KEY
                    : null;
            if (key === null) continue;
            let points = key === "pan" ? reaperPanEnvPoints(envelope) : reaperEnvPoints(envelope);
            if (points.length === 0) continue;
            if (key === "volume") {
                // ENVSEG volume is absolute; curves are relative to the track fader.
                const trackVolume = target.orderedTrackVolumes[targetIdx] ?? 1.0;
                if (!(f32(Math.abs(trackVolume)) < f32(1e-6)))
                    points = points.map(([p, v, s]): EnvPoint => [p, v / trackVolume, s]);
            }
            const curves = curvesByTrack.get(targetTrackId)!;
            writeEnvseg(curves, key, points, envelope, timeOffset);
        }
    }

    const end = projectEnd(clips);
    const framePeriodMs = FRAME_PERIOD * 1000.0;
    const totalFrames = totalFramesFor(end, framePeriodMs);
    const params: Record<string, TrackParamsState> = {};
    for (const [trackId, accum] of pitchByTrack) {
        if (accum.isEmpty() || trackId === "") continue;
        const offsets = buildPitchFrames(accum, totalFrames);
        if (offsets.some((v) => Math.abs(v) > 1e-6))
            paramsEntry(params, trackId, framePeriodMs).pending_pitch_offset = offsets;
    }
    for (const [trackId, accum] of curvesByTrack) {
        const curves = buildExtraCurvesFromAccum(accum, totalFrames);
        if (curves.size === 0) continue;
        const entry = paramsEntry(params, trackId, framePeriodMs);
        for (const [k, v] of curves) entry.extra_curves[k] = v;
    }

    const timeline: TimelineState = {
        tracks: newTracks,
        clips,
        selected_track_id: null,
        selected_clip_id: null,
        bpm: 120.0,
        bar_offset_sec: 0,
        pickup_beats: 0,
        playhead_sec: 0.0,
        project_sec: end,
        params_by_root_track: params,
        project_scale_notes: [...PROJECT_SCALE_NOTES],
        tempo_map: null,
        next_track_order: nextOrder,
        disabled_group_ids: new Set(),
    };
    normalizeClipTakes(timeline);
    groupByReaperId(timeline, groups);
    return {
        timeline,
        skipped_files: skippedFiles,
        beats_per_bar: beatsPerBar(data),
        tempo_map: null,
    };
}

function pushGroup(groups: Map<number, string[]>, gid: number, ids: readonly string[]): void {
    let list = groups.get(gid);
    if (list === undefined) {
        list = [];
        groups.set(gid, list);
    }
    list.push(...ids);
}

/**
 * One ENVSEG segment. With SEG_RANGE `[start, end, startQN, endQN]` the native form has
 * project-absolute points (shifted by the segment start); older forms are segment-relative and
 * may give a length as the second value. Without SEG_RANGE points are absolute seconds.
 */
function writeEnvseg(
    curves: CurveAccum,
    key: string,
    points: EnvPoint[],
    envelope: ReaperEnvelope,
    timeOffset: number,
): void {
    const range = envelope.seg_range;
    const lastPos = (pts: EnvPoint[]) => pts[pts.length - 1]?.[0] ?? 0.0;
    if (range !== null) {
        const segStart = fmax(range[0] ?? 0.0, 0.0);
        const absolute = segStart > 1e-6 && points.every(([p]) => p >= segStart - 1e-6);
        const pts = absolute ? points.map(([p, v, s]): EnvPoint => [p - segStart, v, s]) : points;
        const spanStart = segStart + timeOffset;
        const second = range[1];
        let spanEnd: number;
        if (second !== undefined && Number.isFinite(second) && second > segStart + 1e-9)
            spanEnd = second + timeOffset;
        else if (second !== undefined && Number.isFinite(second) && second > 0.0)
            spanEnd = spanStart + second;
        else spanEnd = spanStart + lastPos(pts);
        overwriteAccumSpan(curves, key, pts, spanStart, spanEnd, spanStart);
    } else {
        const spanStart = fmax((points[0]?.[0] ?? 0.0) + timeOffset, 0.0);
        const spanEnd = lastPos(points) + timeOffset;
        overwriteAccumSpan(curves, key, points, spanStart, spanEnd, 0.0);
    }
}

/** Track depths from ISBUS: `L[i] = max(0, L[i-1] + isbus[i-1][1])`. */
function computeTrackDepths(tracks: readonly ReaperTrack[]): number[] {
    const depths: number[] = [];
    let current = 0;
    for (const track of tracks) {
        depths.push(current);
        current = Math.max(current + (track.isbus[1] ?? 0), 0);
    }
    return depths;
}

/** Parent of each track: the nearest earlier track one level up (stack walk). */
function computeParentIds(
    depths: readonly number[],
    trackIds: readonly string[],
): (string | null)[] {
    const out: (string | null)[] = [];
    const stack: Array<[number, number]> = [];
    depths.forEach((depth, i) => {
        while (stack.length > 0 && stack[stack.length - 1][0] >= depth) stack.pop();
        out.push(stack.length > 0 ? trackIds[stack[stack.length - 1][1]] : null);
        stack.push([depth, i]);
    });
    return out;
}

/**
 * TEMPO + TEMPOENVEX to a tempo map: linear ramps (shape 0) become 3 intermediate step points;
 * time signatures carry over; null unless there is a change after 0.
 */
export function buildTempoMapFromReaper(
    data: ReaperData,
    fallbackBpm: number,
): TempoPointData[] | null {
    const initial = data.tempo;
    const initialBpm = clampF(initial?.bpm ?? fallbackBpm, 10.0, 960.0);
    const initialNum = Math.min(Math.max(initial?.beats_per_bar ?? 4, 1), 32);
    const initialDen =
        initial !== null && [1, 2, 4, 8, 16, 32].includes(initial.beat_note)
            ? initial.beat_note
            : 4;
    const points: TempoPointData[] = [];
    const push = (positionSec: number, bpm: number, num: number, den: number) => {
        const position = fmax(positionSec, 0.0);
        const last = points[points.length - 1];
        if (last !== undefined && Math.abs(last.position_sec - position) < 1e-6) {
            last.bpm = bpm;
            last.numerator = num;
            last.denominator = den;
            return;
        }
        points.push({
            id: `reaper_tp_${points.length}`,
            position_sec: position,
            bpm,
            numerator: num,
            denominator: den,
            scale: null,
        });
    };
    push(0.0, initialBpm, initialNum, initialDen);
    const envelope = data.tempo_envelope;
    if (envelope === null || envelope.points.length === 0) return null;
    let num = initialNum;
    let den = initialDen;
    envelope.points.forEach((pt, i) => {
        const bpm = clampF(pt.bpm, 10.0, 960.0);
        if (pt.numerator !== null) num = Math.min(Math.max(pt.numerator, 1), 32);
        if (pt.denominator !== null) den = pt.denominator;
        push(pt.position_sec, bpm, num, den);
        const next = envelope.points[i + 1];
        if (pt.shape === 0 && next !== undefined) {
            const nextBpm = clampF(next.bpm, 10.0, 960.0);
            if (Math.abs(nextBpm - bpm) > 0.5 && next.position_sec > pt.position_sec + 1e-6) {
                const SAMPLES = 4;
                for (let k = 1; k < SAMPLES; k++) {
                    const t =
                        pt.position_sec + (next.position_sec - pt.position_sec) * (k / SAMPLES);
                    push(t, bpm + (nextBpm - bpm) * (k / SAMPLES), num, den);
                }
            }
        }
    });
    return points.length > 1 ? points : null;
}

/** `convert_reaper_data`: TRACK data into a complete timeline. */
async function convertReaperData(
    data: ReaperData,
    baseDir: string | null,
    fallbackBpm: number,
    env: ImportEnv,
): Promise<ReaperImportResult> {
    const tracks: Track[] = [];
    const clips: Clip[] = [];
    const skippedFiles: string[] = [];
    const groups = new Map<number, string[]>();
    const pitchByTrack = new Map<string, FrameAccum>();
    const curvesByTrack = new Map<string, CurveAccum>();

    const bpm = data.tempo?.bpm ?? fallbackBpm;
    const tempoMap = buildTempoMapFromReaper(data, fallbackBpm);
    const trackIds = data.tracks.map(() => newTrackId());
    const parentIds = computeParentIds(computeTrackDepths(data.tracks), trackIds);
    const volEnvs = data.tracks.map((t) => findActiveEnvelope(t.envelopes, VOL_ENV_TYPES));
    const panEnvs = data.tracks.map((t) => findActiveEnvelope(t.envelopes, PAN_ENV_TYPES));
    const gateEnvs = data.tracks.map((t) => findActiveEnvelope(t.envelopes, MUTE_ENV_TYPES));

    for (const [i, reaperTrack] of data.tracks.entries()) {
        const trackId = trackIds[i];
        // An active VOLENV2 replaces the fader: volume 1, the envelope becomes the curve.
        const volume =
            volEnvs[i] !== null
                ? 1.0
                : reaperTrack.vol_pan.length > 0
                  ? convertVolume(reaperTrack.vol_pan[0])
                  : f32(0.9);
        tracks.push({
            id: trackId,
            name: reaperTrack.name === "" ? `Track ${i + 1}` : reaperTrack.name,
            parent_id: parentIds[i],
            order: i,
            muted: (reaperTrack.mute_solo[0] ?? 0) !== 0,
            solo: (reaperTrack.mute_solo[1] ?? 0) !== 0,
            volume,
            compose_enabled: false,
            pitch_analysis_algo: "NsfHifiganOnnx",
            color: trackColor(tracks.length),
        });
        const pitch = new FrameAccum();
        const curves: CurveAccum = new Map();
        for (const item of reaperTrack.items) {
            const made = await processItem(
                item,
                trackId,
                baseDir,
                0.0,
                clips,
                skippedFiles,
                pitch,
                curves,
                bpm,
                env,
            );
            if (item.group_id !== null) pushGroup(groups, item.group_id, made);
        }
        if (!pitch.isEmpty()) pitchByTrack.set(trackId, pitch);
        if (curves.size > 0) curvesByTrack.set(trackId, curves);
    }

    const end = projectEnd(clips);
    const framePeriodMs = FRAME_PERIOD * 1000.0;
    const totalFrames = totalFramesFor(end, framePeriodMs);
    const params: Record<string, TrackParamsState> = {};

    // Track envelopes (absolute, held over the project) overwrite take promotion data.
    data.tracks.forEach((_, i) => {
        const [vol, pan, gate] = [volEnvs[i], panEnvs[i], gateEnvs[i]];
        if (vol === null && pan === null && gate === null) return;
        const trackId = trackIds[i];
        let accum = curvesByTrack.get(trackId);
        if (accum === undefined) {
            accum = new Map();
            curvesByTrack.set(trackId, accum);
        }
        if (vol !== null) overwriteAccumSpan(accum, "volume", reaperEnvPoints(vol), 0.0, end, 0.0);
        if (pan !== null) overwriteAccumSpan(accum, "pan", reaperPanEnvPoints(pan), 0.0, end, 0.0);
        if (gate !== null)
            overwriteAccumSpan(accum, MUTE_GATE_KEY, reaperEnvPoints(gate), 0.0, end, 0.0);
    });

    for (const track of tracks) {
        const accum = pitchByTrack.get(track.id);
        if (accum === undefined || accum.isEmpty()) continue;
        const offsets = buildPitchFrames(accum, totalFrames);
        if (offsets.some((v) => Math.abs(v) > 1e-6))
            paramsEntry(params, track.id, framePeriodMs).pending_pitch_offset = offsets;
    }
    for (const track of tracks) {
        const accum = curvesByTrack.get(track.id);
        if (accum === undefined) continue;
        const curves = buildExtraCurvesFromAccum(accum, totalFrames);
        if (curves.size === 0) continue;
        const entry = paramsEntry(params, track.id, framePeriodMs);
        for (const [k, v] of curves) entry.extra_curves[k] = v;
    }

    // Static track pan (VOLPAN[1]) as a constant pan curve, unless a PANENV2 replaces it.
    data.tracks.forEach((reaperTrack, i) => {
        if (panEnvs[i] !== null) return;
        const pan = reaperPanToHifi(reaperTrack.vol_pan[1] ?? 0.0);
        if (!(Number.isFinite(pan) && Math.abs(pan) > 1e-9)) return;
        const entry = paramsEntry(params, trackIds[i], framePeriodMs);
        entry.extra_curves.pan = new Array<number>(totalFrames).fill(f32(pan));
    });

    const timeline: TimelineState = {
        tracks,
        clips,
        selected_track_id: null,
        selected_clip_id: null,
        bpm,
        bar_offset_sec: 0,
        pickup_beats: 0,
        playhead_sec: 0.0,
        project_sec: end,
        params_by_root_track: params,
        project_scale_notes: [...PROJECT_SCALE_NOTES],
        tempo_map: tempoMap === null ? null : structuredClone(tempoMap),
        next_track_order: tracks.length,
        disabled_group_ids: new Set(),
    };
    normalizeClipTakes(timeline);
    groupByReaperId(timeline, groups);
    return {
        timeline,
        skipped_files: skippedFiles,
        beats_per_bar: beatsPerBar(data),
        tempo_map: tempoMap,
    };
}
