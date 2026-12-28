/**
 * Port of `interchange/vocalshifter.rs` `import_vsp`: a VocalShifter project into a timeline.
 * Tracks that mix algorithms are split; MIDI items become pitch-reference clips; audio items
 * with three or more time markers become one clip per segment with cross-fades; the per-point
 * PIT / FRM / VOL / DYN / PAN / BRE values become `pitch_edit` and the extra curves of the root.
 */

import type {
    Clip,
    MidiNoteEvent,
    PitchAnalysisAlgo,
    TimelineState,
    Track,
    TrackParamsState,
} from "../../../serde/kernelSchema.gen.ts";
import { typeDefault } from "../../../serde/codec.ts";
import type { HostFs, PathOps } from "../../host.ts";
import { parseMidiBytes } from "../../midiImport.ts";
import { clamp, f32, fmax, fmin, partialCmp } from "../../numeric.ts";
import type { Result } from "../../takes.ts";
import { normalizeClipTakes } from "../../timeline.ts";
import type { WavInfo } from "../../wavHeader.ts";
import {
    VIDEO_EXTENSIONS,
    isAudioSupported,
    newClipId,
    newTrackId,
    segmentOverlapSec,
    trackColor,
} from "../common.ts";
import { resolveImportPath } from "../paths.ts";
import { baseClip } from "../reaper/importItems.ts";
import {
    parseVspFile,
    type VspItemBase,
    type VspItemExt,
    type VspPitchPoint,
    type VspTimeMarker,
} from "./format.ts";

/** `VSP_PITCH_TO_MIDI`: VocalShifter pitch 6000 is MIDI 60. */
const VSP_PITCH_TO_MIDI = 1.0 / 100.0;
/** `CTRP_FRAME_PERIOD`: seconds between Ctrp points. */
export const CTRP_FRAME_PERIOD = 0.005;
const SUPPORTED_MIDI_EXTS = ["mid", "midi", "smf"];

export interface VspImportEnv {
    fs: HostFs;
    paths: PathOps;
    /** `config::loop_new_clips_default()`. */
    loopNewClipsDefault: boolean;
    /** The system code page's encoding label (`get_system_encoding`). */
    encoding: string;
}

export interface VspImportResult {
    timeline: TimelineState;
    skipped_files: string[];
    beats_per_bar: number;
}

export interface PitchFrameAccumulator {
    sum: number;
    weight: number;
    disabled_weight: number;
}

export interface ExtraCurveAccumulator {
    formant_shift_sum: number;
    vol_sum: number;
    dyn_orig_sum: number;
    dyn_edit_sum: number;
    pan_sum: number;
    breathiness_sum: number;
    weight: number;
    formant_weight: number;
}

const pitchAcc = (): PitchFrameAccumulator => ({ sum: 0, weight: 0, disabled_weight: 0 });
const curveAcc = (): ExtraCurveAccumulator => ({
    formant_shift_sum: 0,
    vol_sum: 0,
    dyn_orig_sum: 0,
    dyn_edit_sum: 0,
    pan_sum: 0,
    breathiness_sum: 0,
    weight: 0,
    formant_weight: 0,
});

/** `algo_type_to_hs`: `(is_world, synth_mode)`. */
export function algoTypeToHs(algoType: number): [boolean, number] {
    switch (algoType) {
        case 0:
        case 4:
            return [false, 0];
        case 1:
            return [false, 1];
        case 2:
            return [false, 2];
        case 8:
            return [true, 0];
        default:
            return [false, 1];
    }
}

export const algoOf = (isWorld: boolean): PitchAnalysisAlgo =>
    isWorld ? "WorldDll" : "VocalShifterVslib";

/** `convert_volume`. */
export const convertVolume = (v: number) => clamp(f32(v), 0, 1);

function isMidiFile(path: string, paths: PathOps): boolean {
    const ext = paths.extension(path);
    return ext !== null && SUPPORTED_MIDI_EXTS.some((e) => e.toLowerCase() === ext.toLowerCase());
}

/** `read_audio_info_for_import`: video gets a header probe only. */
async function readAudioInfo(env: VspImportEnv, path: string): Promise<WavInfo | null> {
    const ext = env.paths.extension(path)?.toLowerCase();
    if (ext !== undefined && VIDEO_EXTENSIONS.includes(ext)) {
        const header = env.fs.audioHeader === undefined ? null : await env.fs.audioHeader(path);
        return header === null ? null : { ...header, waveform_preview: [] };
    }
    return env.fs.audioInfo === undefined ? null : env.fs.audioInfo(path, 4096);
}

async function readFile(fs: HostFs, path: string): Promise<Uint8Array | null> {
    const stat = await fs.stat(path);
    return stat === null ? null : fs.readRange(path, 0, stat.size);
}

/** `create_midi_clip_from_file`. */
export async function createMidiClipFromFile(
    env: Pick<VspImportEnv, "fs" | "paths">,
    midiPath: string,
    trackId: string,
    startSec: number,
    playbackRate: number,
    bpm: number,
): Promise<Result<Clip>> {
    const bytes = await readFile(env.fs, midiPath);
    if (bytes === null) return { ok: false, error: "io_error" };
    const parsed = parseMidiBytes(bytes, bpm);
    if (!parsed.ok) return parsed;
    const notes: MidiNoteEvent[] = parsed.value.track_notes.flat();
    notes.sort((a, b) => partialCmp(a.start_sec, b.start_sec));
    if (notes.length === 0) return { ok: false, error: "MIDI file contains no notes" };
    const rate = fmax(playbackRate, 0.01);
    const firstStart = notes.reduce((m, n) => fmin(m, n.start_sec), Infinity);
    for (const n of notes) {
        n.start_sec -= firstStart;
        n.end_sec -= firstStart;
    }
    const lastEnd = notes.reduce((m, n) => fmax(m, n.end_sec), 0);
    const minNote = notes.reduce((m, n) => fmin(m, n.note), 127);
    const maxNote = notes.reduce((m, n) => fmax(m, n.note), 0);
    const clip = baseClip(
        newClipId(),
        trackId,
        env.paths.fileStem(midiPath) ?? "MIDI",
        startSec,
        fmax(lastEnd / rate, 0.1),
    );
    clip.color = "cyan";
    clip.pitch_range = { min: minNote, max: maxNote };
    clip.source_end_sec = lastEnd;
    clip.playback_rate = f32(rate);
    clip.midi_note_data = notes;
    return { ok: true, value: clip };
}

function audioClip(
    trackId: string,
    name: string,
    startSec: number,
    lengthSec: number,
    audioPath: string,
    info: WavInfo,
    window: [number, number],
    rate: number,
    loop: boolean,
): Clip {
    const clip = baseClip(newClipId(), trackId, name, startSec, lengthSec);
    clip.source_path = audioPath;
    clip.duration_sec = info.duration_sec;
    clip.duration_frames = info.total_frames;
    clip.source_sample_rate = info.sample_rate;
    clip.waveform_preview = info.waveform_preview.slice();
    clip.pitch_range = { min: -24, max: 24 };
    [clip.source_start_sec, clip.source_end_sec] = window;
    clip.playback_rate = clamp(rate, f32(0.1), 10);
    clip.source_channels = info.channels > 0 ? info.channels : null;
    clip.loop_enabled = loop;
    return clip;
}

/**
 * Visits the timeline frames a segment covers, with the Ctrp point each samples and its weight.
 * (The kernel also creates an empty per-track entry for a segment that covers no point; an
 * empty entry reads like a missing one, so the port creates entries on the first frame.)
 */
function forSegmentFrames(
    points: readonly VspPitchPoint[],
    srcStart: number,
    srcEnd: number,
    clipStart: number,
    playbackRate: number,
    visit: (frame: number, point: VspPitchPoint, weight: number) => void,
): void {
    if (points.length === 0) return;
    const rate = fmax(playbackRate, 0.0001);
    const clipEnd = clipStart + fmax(srcEnd - srcStart, 0) / rate;
    if (clipEnd <= clipStart) return;
    const startFrame = Math.max(Math.floor(clipStart / CTRP_FRAME_PERIOD), 0);
    const endFrame = Math.max(Math.ceil(clipEnd / CTRP_FRAME_PERIOD), 0);
    for (let frame = startFrame; frame <= endFrame; frame++) {
        const t = frame * CTRP_FRAME_PERIOD;
        if (t < clipStart || t > clipEnd) continue;
        const src = srcStart + (t - clipStart) * rate;
        if (src < srcStart || src > srcEnd) continue;
        const point = points[Math.max(Math.round(src / CTRP_FRAME_PERIOD), 0)];
        if (point === undefined) continue;
        // Fades are always 0 at the import's call sites: the weight is 1.
        visit(frame, point, 1.0);
    }
}

/** `write_pitch_data_for_segment`. */
function writePitchData(
    entry: () => PitchFrameAccumulator[],
    points: readonly VspPitchPoint[],
    srcStart: number,
    srcEnd: number,
    clipStart: number,
    rate: number,
): void {
    forSegmentFrames(points, srcStart, srcEnd, clipStart, rate, (frame, point, weight) => {
        const accs = entry();
        while (accs.length <= frame) accs.push(pitchAcc());
        const acc = accs[frame];
        if (point.disabled) {
            acc.disabled_weight += weight;
            return;
        }
        const midi = point.pitch * VSP_PITCH_TO_MIDI;
        if (midi > 0) {
            acc.sum += midi * weight;
            acc.weight += weight;
        }
    });
}

/** `write_extra_curves_for_segment`. */
function writeExtraCurves(
    entry: () => ExtraCurveAccumulator[],
    points: readonly VspPitchPoint[],
    srcStart: number,
    srcEnd: number,
    clipStart: number,
    rate: number,
): void {
    forSegmentFrames(points, srcStart, srcEnd, clipStart, rate, (frame, point, weight) => {
        const accs = entry();
        while (accs.length <= frame) accs.push(curveAcc());
        const acc = accs[frame];
        if (!point.disabled) {
            acc.formant_shift_sum += point.formant * weight;
            acc.formant_weight += weight;
        }
        acc.vol_sum += point.vol * weight;
        acc.dyn_orig_sum += point.dyn_orig * weight;
        acc.dyn_edit_sum += point.dyn_edit * weight;
        acc.pan_sum += point.pan * weight;
        acc.breathiness_sum += point.bre * weight;
        acc.weight += weight;
    });
}

/** `build_extra_curves_from_accumulators`: DYN is folded into `volume`. */
export function buildExtraCurves(
    accs: readonly ExtraCurveAccumulator[],
    totalFrames: number,
): Record<string, number[]> {
    const formant = Array<number>(totalFrames).fill(0);
    const volume = Array<number>(totalFrames).fill(1);
    const pan = Array<number>(totalFrames).fill(0);
    const breathiness = Array<number>(totalFrames).fill(0);
    accs.forEach((acc, i) => {
        if (i >= totalFrames || !(acc.weight > 0)) return;
        const w = acc.weight;
        formant[i] = acc.formant_weight > 0 ? f32(acc.formant_shift_sum / acc.formant_weight) : 0;
        const avgDynOrig = acc.dyn_orig_sum / w;
        const multiplier = Math.abs(avgDynOrig) < 1e-12 ? 1 : acc.dyn_edit_sum / w / avgDynOrig;
        volume[i] = f32((acc.vol_sum / w) * multiplier);
        pan[i] = f32(acc.pan_sum / w);
        breathiness[i] = f32(acc.breathiness_sum / w);
    });
    return { formant_shift_cents: formant, volume, pan, breathiness };
}

/** `build_imported_track_params`: `pitch_orig` is never forged by an import. */
export function buildImportedTrackParams(
    framePeriodMs: number,
    pitchEdit: number[],
    extraCurves: Record<string, number[]>,
    extraParams: Record<string, number>,
): TrackParamsState {
    const p = typeDefault("TrackParamsState") as TrackParamsState;
    p.frame_period_ms = framePeriodMs;
    p.pitch_orig = [];
    p.pitch_edit = pitchEdit;
    p.pitch_edit_user_modified = pitchEdit.some((v) => Number.isFinite(v) && v > 0);
    p.extra_curves = extraCurves;
    p.extra_params = extraParams;
    p.pending_pitch_offset = null;
    return p;
}

/** The stretch rate of a two-marker item, `(src_dur / new_dur)` with 1 ms floors. */
function twoMarkerRate(m: readonly VspTimeMarker[], sampleRate: number): [number, number] {
    const srcDur = fmax((m[1].original_pos - m[0].original_pos) / sampleRate, 0.001);
    const newDur = fmax((m[1].new_pos - m[0].new_pos) / sampleRate, 0.001);
    return [srcDur / newDur, newDur];
}

/** `import_vsp`. `vspFileDir` resolves relative item paths. */
export async function importVsp(
    data: Uint8Array,
    vspFileDir: string,
    env: VspImportEnv,
): Promise<Result<VspImportResult>> {
    const parsed = parseVspFile(data, env.encoding);
    if (typeof parsed === "string") return { ok: false, error: parsed };
    const { project, tracks: vspTracks, itemBases, itemExts } = parsed;
    const sampleRate = Math.max(project.sample_rate, 1);
    const bpm = project.bpm > 0 ? project.bpm : 120;

    // ─── step 1: tracks (a track mixing algorithms is split) ───
    const key = (idx: number, w: boolean, m: number) => `${idx}|${w}|${m}`;
    const trackAlgoMap = new Map<string, string>();
    const hsTracks: Track[] = [];
    let trackOrder = 0;
    const pairOf = (i: number): [boolean, number] =>
        itemExts[i] === undefined ? [false, 1] : algoTypeToHs(itemExts[i].algo_type);
    const trackAlgos = new Map<number, [boolean, number][]>();
    const earliest = new Map<string, number>();
    itemBases.forEach((base, i) => {
        const pair = pairOf(i);
        const set = trackAlgos.get(base.track_index) ?? [];
        if (!set.some(([w, m]) => w === pair[0] && m === pair[1])) set.push(pair);
        trackAlgos.set(base.track_index, set);
        const k = key(base.track_index, ...pair);
        const start = base.start_sample / sampleRate;
        const current = earliest.get(k) ?? Infinity;
        if (Number.isFinite(start) && start < current) earliest.set(k, start);
    });
    const pushTrack = (
        name: string,
        muted: boolean,
        solo: boolean,
        volume: number,
        algo: PitchAnalysisAlgo,
    ) => {
        const id = newTrackId();
        hsTracks.push({
            id,
            name,
            parent_id: null,
            order: trackOrder,
            muted,
            solo,
            volume,
            compose_enabled: false,
            pitch_analysis_algo: algo,
            color: trackColor(hsTracks.length),
        });
        trackOrder += 1;
        return id;
    };
    vspTracks.forEach((vt, idx) => {
        const algos = trackAlgos.get(idx);
        if (algos !== undefined && algos.length > 1) {
            // Ordered by the first item of each algorithm. Rust iterates a `HashSet` here, so
            // ties keep an unspecified order; this port keeps first appearance.
            const sorted = algos
                .slice()
                .sort((a, b) =>
                    partialCmp(
                        earliest.get(key(idx, ...a)) ?? Infinity,
                        earliest.get(key(idx, ...b)) ?? Infinity,
                    ),
                );
            for (const [w, m] of sorted)
                trackAlgoMap.set(
                    key(idx, w, m),
                    pushTrack(vt.name, vt.muted, vt.solo, convertVolume(vt.volume), algoOf(w)),
                );
        } else {
            const [w, m] = algos?.[0] ?? [false, 1];
            trackAlgoMap.set(
                key(idx, w, m),
                pushTrack(vt.name, vt.muted, vt.solo, convertVolume(vt.volume), algoOf(w)),
            );
        }
    });
    for (const base of itemBases) {
        const idx = base.track_index;
        if (idx >= 0 && idx < vspTracks.length) continue;
        if ([...trackAlgoMap.keys()].some((k) => k.startsWith(`${idx}|`))) continue;
        trackAlgoMap.set(
            key(idx, false, 1),
            pushTrack(`Track ${idx + 1}`, false, false, 1, "NsfHifiganOnnx"),
        );
    }
    const trackFor = (trackIndex: number, pair: [boolean, number]): string =>
        trackAlgoMap.get(key(trackIndex, ...pair)) ??
        [...trackAlgoMap.entries()].find(([k]) => k.startsWith(`${trackIndex}|`))?.[1] ??
        hsTracks[0]?.id ??
        "";

    // ─── step 2: clips ───
    const placed = newPlacement();
    for (const [i, base] of itemBases.entries()) {
        const ext = itemExts[i];
        const trackId = trackFor(base.track_index, pairOf(i));
        await placeVspItem(
            env,
            placed,
            { sampleRate, bpm, vspFileDir },
            base,
            ext,
            trackId,
            0,
            () => noteSynthMode(placed, trackId, ext),
        );
    }

    // ─── steps 3–5: project length, root params, the timeline ───
    const projectEnd = placementEnd(placed);
    const params = buildRootParams(
        placed,
        hsTracks.map((t) => t.id),
        projectEnd,
        "skip_empty",
    );
    for (const track of hsTracks) if (track.id in params) track.compose_enabled = true;
    return {
        ok: true,
        value: {
            timeline: vspTimeline(hsTracks, placed.clips, bpm, projectEnd, params, trackOrder),
            skipped_files: placed.skipped,
            beats_per_bar: clamp(project.time_sig_num, 1, 32),
        },
    };
}

/** What placing the items of a project collects. */
export interface VspPlacement {
    clips: Clip[];
    skipped: string[];
    pitchData: Map<string, PitchFrameAccumulator[]>;
    curveData: Map<string, ExtraCurveAccumulator[]>;
    synthMode: Map<string, number>;
}

export const newPlacement = (): VspPlacement => ({
    clips: [],
    skipped: [],
    pitchData: new Map(),
    curveData: new Map(),
    synthMode: new Map(),
});

/** Records the synth mode of a track's first item that has an `Itmp` block. */
export function noteSynthMode(p: VspPlacement, trackId: string, ext: VspItemExt | undefined): void {
    if (ext !== undefined && !p.synthMode.has(trackId))
        p.synthMode.set(trackId, algoTypeToHs(ext.algo_type)[1]);
}

/**
 * Places one item on `trackId`, `offsetSec` later than its project position: a MIDI file
 * becomes a pitch-reference clip, audio one clip (or one per time-marker segment, cross-faded)
 * whose Ctrp points are written to the track's accumulators. A missing or unreadable file is
 * listed as skipped. `onFound` runs once the file exists (where `import_vsp` records the synth
 * mode; the clipboard import records it before the checks).
 */
export async function placeVspItem(
    env: VspImportEnv,
    p: VspPlacement,
    project: { sampleRate: number; bpm: number; vspFileDir: string },
    base: VspItemBase,
    ext: VspItemExt | undefined,
    trackId: string,
    offsetSec: number,
    onFound: () => void,
): Promise<void> {
    const { sampleRate } = project;
    const audioPath = resolveImportPath(base.audio_path, project.vspFileDir, env.paths);
    const itemStart = base.start_sample / sampleRate + offsetSec;
    const markers = ext?.time_markers ?? [];
    const pitchEntry = () => p.pitchData.get(trackId) ?? p.pitchData.set(trackId, []).get(trackId)!;
    const curveEntry = () => p.curveData.get(trackId) ?? p.curveData.set(trackId, []).get(trackId)!;

    if (isMidiFile(audioPath, env.paths)) {
        if (!(await env.fs.exists(audioPath))) {
            p.skipped.push(base.audio_path);
            return;
        }
        onFound();
        const rate = markers.length === 2 ? fmax(twoMarkerRate(markers, sampleRate)[0], 0.01) : 1;
        const clip = await createMidiClipFromFile(
            env,
            audioPath,
            trackId,
            itemStart,
            rate,
            project.bpm,
        );
        if (clip.ok) p.clips.push(clip.value);
        else p.skipped.push(base.audio_path);
        return;
    }
    if (!isAudioSupported(audioPath, env.paths) || !(await env.fs.exists(audioPath))) {
        p.skipped.push(base.audio_path);
        return;
    }
    onFound();
    const info = await readAudioInfo(env, audioPath);
    if (info === null) {
        p.skipped.push(base.audio_path);
        return;
    }
    const sourceDuration = info.duration_sec;
    const points = ext?.pitch_points ?? [];
    const stem = env.paths.fileStem(audioPath) ?? "Audio";

    if (markers.length >= 3) {
        // Non-linear stretch: one clip per marker segment, cross-faded.
        const segCount = markers.length - 1;
        const segDur = Array.from({ length: segCount }, (_, s) =>
            fmax((markers[s + 1].new_pos - markers[s].new_pos) / sampleRate, 0.001),
        );
        const segClips: Clip[] = [];
        const pre: number[] = [];
        const post: number[] = [];
        for (let s = 0; s < segCount; s++) {
            const srcStart = markers[s].original_pos / sampleRate;
            const srcEnd = markers[s + 1].original_pos / sampleRate;
            const srcDur = fmax(srcEnd - srcStart, 0.001);
            const newStart = markers[s].new_pos / sampleRate;
            const newDur = segDur[s];
            const rate = f32(srcDur / newDur);
            const wantPre = s > 0 ? segmentOverlapSec(segDur[s - 1], newDur) : 0;
            const wantPost = s + 1 < segCount ? segmentOverlapSec(newDur, segDur[s + 1]) : 0;
            const rate64 = fmax(rate, 0.0001);
            const segSrcStart = fmax(srcStart - wantPre * rate64, 0);
            const segSrcEnd = fmin(srcEnd + wantPost * rate64, fmax(sourceDuration, srcEnd));
            const actualPre = (srcStart - segSrcStart) / rate64;
            const actualPost = fmax(segSrcEnd - srcEnd, 0) / rate64;
            const clipStart = itemStart + newStart - actualPre;
            const clipLength = fmax(newDur + actualPre + actualPost, 0.001);
            const clip = audioClip(
                trackId,
                `${stem} (${s + 1})`,
                clipStart,
                clipLength,
                audioPath,
                info,
                [segSrcStart, segSrcEnd],
                rate,
                env.loopNewClipsDefault,
            );
            p.clips.push(clip);
            segClips.push(clip);
            pre.push(actualPre);
            post.push(actualPost);
            writePitchData(pitchEntry, points, segSrcStart, segSrcEnd, clipStart, rate64);
            writeExtraCurves(curveEntry, points, segSrcStart, segSrcEnd, clipStart, rate64);
        }
        segClips.forEach((clip, s) => {
            const maxLen = fmax(clip.length_sec, 0);
            clip.fade_in_sec = s > 0 ? fmin(pre[s] + post[s - 1], maxLen) : 0;
            clip.fade_out_sec = s + 1 < segCount ? fmin(post[s] + pre[s + 1], maxLen) : 0;
        });
    } else {
        const [rate64, length] =
            markers.length === 2 ? twoMarkerRate(markers, sampleRate) : [1, sourceDuration];
        const rate = f32(rate64);
        p.clips.push(
            audioClip(
                trackId,
                stem,
                itemStart,
                length,
                audioPath,
                info,
                [0, sourceDuration],
                rate,
                env.loopNewClipsDefault,
            ),
        );
        writePitchData(pitchEntry, points, 0, sourceDuration, itemStart, rate);
        writeExtraCurves(curveEntry, points, 0, sourceDuration, itemStart, rate);
    }
}

/** The project length: the last clip end, at least 32 s. */
export const placementEnd = (p: VspPlacement): number =>
    p.clips.reduce((m, c) => fmax(m, c.start_sec + c.length_sec), 32.0);

/**
 * The root params of the given tracks that got pitch data: `pitch_edit` is the weighted mean of
 * the enabled points per frame. `"skip_empty"` leaves frames without enabled points at 0;
 * `"nan_gaps"` (`import_vsp_clipboard_selected_tracks`) divides regardless, so those frames
 * inside the written range are NaN.
 */
export function buildRootParams(
    p: VspPlacement,
    trackIds: Iterable<string>,
    projectEnd: number,
    gaps: "skip_empty" | "nan_gaps",
): Record<string, TrackParamsState> {
    const framePeriodMs = CTRP_FRAME_PERIOD * 1000;
    const params: Record<string, TrackParamsState> = {};
    for (const id of trackIds) {
        const points = p.pitchData.get(id);
        if (points === undefined || points.length === 0) continue;
        const totalFrames = Math.max(Math.ceil((projectEnd * 1000) / framePeriodMs), 1);
        const pitchEdit = Array<number>(totalFrames).fill(0);
        for (const [f, acc] of points.entries()) {
            if (f >= totalFrames) break;
            if (gaps === "nan_gaps" || acc.weight > 0) pitchEdit[f] = f32(acc.sum / acc.weight);
        }
        const curves = p.curveData.get(id);
        const extraParams: Record<string, number> = {};
        const sm = p.synthMode.get(id);
        if (sm !== undefined) extraParams.synth_mode = sm;
        params[id] = buildImportedTrackParams(
            framePeriodMs,
            pitchEdit,
            curves === undefined ? {} : buildExtraCurves(curves, totalFrames),
            extraParams,
        );
    }
    return params;
}

/** The imported timeline, its takes normalized. */
export function vspTimeline(
    tracks: Track[],
    clips: Clip[],
    bpm: number,
    projectEnd: number,
    params: Record<string, TrackParamsState>,
    nextTrackOrder: number,
): TimelineState {
    const timeline: TimelineState = {
        tracks,
        clips,
        selected_track_id: null,
        selected_clip_id: null,
        bpm,
        bar_offset_sec: 0,
        pickup_beats: 0,
        playhead_sec: 0,
        project_sec: projectEnd,
        params_by_root_track: params,
        project_scale_notes: [0, 2, 4, 5, 7, 9, 11],
        tempo_map: null,
        next_track_order: nextTrackOrder,
        disabled_group_ids: new Set(),
    };
    normalizeClipTakes(timeline);
    return timeline;
}
