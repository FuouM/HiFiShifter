/**
 * Port of `interchange/reaper/import/items.rs`: one REAPER item (audio or MIDI takes, fades,
 * stretch markers, take envelopes) becomes one or more clips.
 */

import type { Clip, ClipTake } from "../../../serde/kernelSchema.gen.ts";
import type { HostFs, PathOps } from "../../host.ts";
import { f32, fmax, fmin } from "../../numeric.ts";
import { syncTakeFromFlat } from "../../clip.ts";
import {
    type TakeGeometry,
    consumedSec,
    forwardSourceWindow,
    forwardWindow,
    sectionFromRpp,
    sectionModeReversed,
} from "../../takeGeometry.ts";
import type { AudioHeader } from "../../wavHeader.ts";
import { clipColor, isAudioSupported, newClipId, segmentOverlapSec } from "../common.ts";
import { resolveImportPath } from "../paths.ts";
import { rustTrim } from "../rustText.ts";
import {
    activeTake,
    activeTakeEnvelopes,
    segmentOffsetLength,
    segmentVelocityAverage,
    stretchSegmentsFullCover,
    type ReaperItem,
    type ReaperTake,
} from "./model.ts";
import {
    reaperFadeAutoLengthSec,
    reaperFadeEffectiveLengthSec,
    reaperFadeManualLengthSec,
    reaperFadeShapeDir,
    resolvedPath,
} from "./parser.ts";
import {
    MUTE_ENV_TYPES,
    PAN_ENV_TYPES,
    PITCH_ENV_TYPES,
    VOL_ENV_TYPES,
    findActiveEnvelope,
    writeTakeEnvelopeFrames,
} from "./importEnvelopes.ts";
import {
    type CurveAccum,
    type FrameAccum,
    clampF,
    clampImportLength,
    clampImportPosition,
    convertVolume,
} from "./importShared.ts";
import { processMidiItem } from "./importMidi.ts";

/** What the import reads from the machine, and the settings it follows. */
export interface ImportEnv {
    fs: HostFs;
    paths: PathOps;
    /** `config::loop_new_clips_default()`: loop for items without a `LOOP` line. */
    loopNewClipsDefault: boolean;
}

/** `TakeChannelMode::from_reaper_chanmode(v).raw()`. */
export function fromReaperChanmode(v: number): number {
    const mono = (channel: number) => (channel === 1 ? 3 : channel === 2 ? 4 : 2);
    if (v >= 0 && v <= 4) return v;
    if (v >= 5 && v <= 66) return mono(v - 2);
    if (v >= 131 && v <= 194) return mono(v - 66);
    return 0;
}

/** `ChannelDecisionRecord::user(mode)`. */
function userChannelDecision(mode: number): ClipTake["channel_decision"] {
    return {
        origin: 1,
        verdict: 4,
        chosen_mode: mode,
        fingerprint: null,
        policy_sig: 0n,
        region_q: null,
    };
}

/** `Clip::default()` with the fields every import path sets the same way. */
export function baseClip(
    id: string,
    trackId: string,
    name: string,
    startSec: number,
    lengthSec: number,
): Clip {
    return {
        id,
        group_id: null,
        track_id: trackId,
        name,
        start_sec: startSec,
        length_sec: lengthSec,
        color: clipColor(),
        takes: [],
        active_take_id: null,
        clip_playback_rate: 1,
        source_path: null,
        source_path_relative: null,
        duration_sec: null,
        duration_frames: null,
        source_sample_rate: null,
        source_file_mtime: null,
        source_file_size: null,
        source_file_fingerprint: null,
        content_id: null,
        content_identity: null,
        waveform_preview: null,
        pitch_range: null,
        gain: 1,
        clip_gain: 1,
        muted: false,
        source_start_sec: 0,
        source_end_sec: 0,
        playback_rate: 1,
        reversed: false,
        channel_mode: 0,
        source_channels: null,
        loop_enabled: false,
        snap_offset_sec: 0,
        fade_in_sec: 0,
        fade_out_sec: 0,
        fade_in_curve: "",
        fade_out_curve: "",
        fade_in_shape: 0,
        fade_out_shape: 0,
        fade_in_dir: 0,
        fade_out_dir: 0,
        fade_in_s: 0,
        fade_out_s: 0,
        auto_fade_in_sec: 0,
        auto_fade_out_sec: 0,
        extra_curves: null,
        extra_params: null,
        formant_morph: null,
        midi_note_data: null,
        midi_fill_gaps: false,
        midi_take: null,
        loop_period_sec: null,
    };
}

/** (manual in, manual out, auto in, auto out): take fades first, else item fades. */
export function effectiveItemFades(
    item: ReaperItem,
    take: ReaperTake,
    itemLength: number,
): [number, number, number, number] {
    const maxLen = fmax(itemLength, 0.0);
    const fadeIn = reaperFadeEffectiveLengthSec(take.fade_in) > 1e-9 ? take.fade_in : item.fade_in;
    const fadeOut =
        reaperFadeEffectiveLengthSec(take.fade_out) > 1e-9 ? take.fade_out : item.fade_out;
    return [
        clampF(reaperFadeManualLengthSec(fadeIn), 0.0, maxLen),
        clampF(reaperFadeManualLengthSec(fadeOut), 0.0, maxLen),
        clampF(reaperFadeAutoLengthSec(fadeIn), 0.0, maxLen),
        clampF(reaperFadeAutoLengthSec(fadeOut), 0.0, maxLen),
    ];
}

/** The shared take geometry input of a parsed RPP take. */
export function takeGeometryOf(
    take: ReaperTake,
    itemLengthSec: number,
    mediaDurationSec: number | null,
    isReversed: boolean,
    isLoop: boolean,
): TakeGeometry {
    const src = take.source;
    const section =
        src !== null && src.section_start_sec !== null
            ? sectionFromRpp(src.section_mode, src.section_start_sec, src.section_length_sec)
            : null;
    return {
        start_offset_sec: take.s_offs,
        item_length_sec: itemLengthSec,
        play_rate_signed: take.play_rate[0] ?? 1.0,
        media_duration_sec: mediaDurationSec,
        section,
        reversed: isReversed,
        loop_enabled: isLoop,
    };
}

/** Take volume: `VOLPAN[2]` of the default take, `TAKEVOLPAN[1]` of an explicit one. */
export function reaperTakeVolume(values: readonly number[], explicitTake: boolean): number {
    const v = values[explicitTake ? 1 : 2];
    return v !== undefined && Number.isFinite(v) ? v : 1.0;
}

/** Item trim (`VOLPAN[0]`, REAPER item gain). */
export function itemTrimGain(item: ReaperItem): number {
    const v = item.default_take.vol_pan[0];
    return v !== undefined && Number.isFinite(v) ? v : 1.0;
}

/** The take volume knob (1 when an active VOLENV replaces it; 0 falls back for explicit takes). */
export function takeLinearGain(item: ReaperItem, take: ReaperTake, overridden: boolean): number {
    const explicitTake = item.takes.includes(take);
    const vol = overridden ? 1.0 : reaperTakeVolume(take.vol_pan, explicitTake);
    if (vol !== 0.0) return vol;
    if (!explicitTake) return 0.0;
    const fallback = reaperTakeVolume(item.default_take.vol_pan, false);
    return fallback !== 0.0 ? fallback : 0.0;
}

export function takeVolumeEnvelopeActive(take: ReaperTake): boolean {
    return findActiveEnvelope(take.envelopes, VOL_ENV_TYPES) !== null;
}

/** Index of the active take in `[default_take] + takes`. */
export function reaperActiveTakeIndex(item: ReaperItem): number {
    const selected = item.takes.findIndex((t) => t.selected);
    if (selected >= 0) return selected + 1;
    if (item.default_take.source !== null) return 0;
    const sourced = item.takes.findIndex((t) => t.source !== null);
    return sourced >= 0 ? sourced + 1 : 0;
}

/** `Path::file_stem`, "Audio" without one. */
export function clipNameFromPath(path: string, paths: PathOps): string {
    return paths.fileStem(path) ?? "Audio";
}

function itemLoop(item: ReaperItem, env: ImportEnv): boolean {
    return item.has_loop_token ? item.is_loop : env.loopNewClipsDefault;
}

function takeReversed(take: ReaperTake): boolean {
    const raw = take.play_rate[0] ?? 1.0;
    return raw < 0.0 || (take.source !== null && sectionModeReversed(take.source.section_mode));
}

/** The forward window, or `[SOFFS, SOFFS + consumed]` when the solver can't place it. */
function windowOrFallback(take: ReaperTake, g: TakeGeometry): [number, number] {
    const w =
        forwardSourceWindow(g) ??
        forwardWindow(fmax(take.s_offs, 0.0), fmax(take.s_offs, 0.0) + consumedSec(g)) ??
        forwardWindow(0.0, 0.0)!;
    return [w.start, w.end];
}

async function probe(env: ImportEnv, path: string): Promise<AudioHeader | null> {
    return env.fs.audioHeader === undefined ? null : env.fs.audioHeader(path);
}

/** One REAPER audio take to a `ClipTake` (kept even when its source is missing). */
async function buildAudioClipTake(
    item: ReaperItem,
    take: ReaperTake,
    baseDir: string | null,
    skippedFiles: string[],
    env: ImportEnv,
): Promise<ClipTake> {
    const loop = itemLoop(item, env);
    const overridden = takeVolumeEnvelopeActive(take);
    const reversed = takeReversed(take);
    const playRate = fmax(Math.abs(take.play_rate[0] ?? 1.0), 0.01);
    const rawPath = take.source === null ? "" : await resolvedPath(take.source, env.fs);
    const audioPath = resolveImportPath(rawPath, baseDir, env.paths);

    let header: AudioHeader | null = null;
    if (rawPath !== "" && (await env.fs.exists(audioPath))) {
        if (!isAudioSupported(audioPath, env.paths)) skippedFiles.push(rawPath);
        else {
            header = await probe(env, audioPath);
            if (header === null) skippedFiles.push(rawPath);
        }
    } else if (rawPath !== "") skippedFiles.push(rawPath);

    const g = takeGeometryOf(take, item.length, header?.duration_sec ?? null, reversed, loop);
    const [sourceStart, sourceEnd] = windowOrFallback(take, g);
    const mode = fromReaperChanmode(take.chan_mode);
    return {
        content_id: null,
        content_identity: null,
        id: newClipId().replace("clip_", "take_"),
        name: rustTrim(take.name) === "" ? clipNameFromPath(audioPath, env.paths) : take.name,
        gain: convertVolume(takeLinearGain(item, take, overridden)),
        source_path: rawPath === "" ? null : audioPath,
        source_path_relative: null,
        duration_sec: header?.duration_sec ?? null,
        duration_frames: header?.total_frames ?? null,
        source_sample_rate: header?.sample_rate ?? null,
        source_file_fingerprint: null,
        source_file_mtime: null,
        source_file_size: null,
        waveform_preview: null,
        pitch_range: header === null ? null : { min: -24, max: 24 },
        source_start_sec: sourceStart,
        source_end_sec: sourceEnd,
        playback_rate: clampF(f32(playRate), f32(0.1), 10),
        reversed,
        loop_enabled: loop,
        channel_mode: mode,
        source_channels: header !== null && header.channels > 0 ? header.channels : null,
        channel_decision: userChannelDecision(mode),
        midi_note_data: null,
        midi_fill_gaps: false,
        syllable_analysis: null,
        game_block_baseline: null,
        stretch_markers: [],
        envelopes: null,
        midi_take: null,
    };
}

/**
 * One REAPER item into one or more clips. `timeOffset` aligns clipboard data to the cursor (0
 * for `.rpp` import). Pitch offsets and the active take's VOL / PAN / MUTE envelopes go to the
 * target track's accumulators. Returns the ids of the clips made (for REAPER GROUP numbers).
 */
export async function processItem(
    item: ReaperItem,
    trackId: string,
    baseDir: string | null,
    timeOffset: number,
    clips: Clip[],
    skippedFiles: string[],
    pitchAccum: FrameAccum,
    curvesAccum: CurveAccum,
    projectBpm: number,
    env: ImportEnv,
): Promise<string[]> {
    const take = activeTake(item);

    if (
        take.source !== null &&
        take.source.source_type.replace(/[a-z]/g, (c) => c.toUpperCase()) === "MIDI"
    ) {
        // Mixed MIDI/audio items import the active take only; MIDI take envelopes are not used.
        if (take.source.midi_source === null) return [];
        const id = processMidiItem(
            item,
            take,
            trackId,
            timeOffset,
            take.source.midi_source,
            projectBpm,
            clips,
        );
        return id === null ? [] : [id];
    }

    if (take.source === null) return [];
    const rawPath = await resolvedPath(take.source, env.fs);
    if (rawPath === "") return [];
    const audioPath = resolveImportPath(rawPath, baseDir, env.paths);
    const readable = isAudioSupported(audioPath, env.paths) && (await env.fs.exists(audioPath));
    const header = readable ? await probe(env, audioPath) : null;
    if (!readable || header === null) skippedFiles.push(rawPath);
    const durationSec = header?.duration_sec ?? null;
    const sourceChannels = header !== null && header.channels > 0 ? header.channels : null;

    const reversed = takeReversed(take);
    const playRate = fmax(Math.abs(take.play_rate[0] ?? 1.0), 0.01);
    const pitchSemitones = take.play_rate[2] ?? 0.0;
    const overridden = takeVolumeEnvelopeActive(take);
    const takeGain = takeLinearGain(item, take, overridden);
    const muted = (item.mute[0] ?? 0) !== 0;
    const loop = itemLoop(item, env);
    const itemPos = clampImportPosition(item.position);
    const itemLength = clampImportLength(item.length);
    const [manualIn, manualOut, autoIn, autoOut] = effectiveItemFades(
        item,
        take,
        fmax(itemLength, 0.0),
    );
    const [fadeInShape, fadeInDir] = reaperFadeShapeDir(
        reaperFadeEffectiveLengthSec(take.fade_in) > 1e-9 ? take.fade_in : item.fade_in,
    );
    const [fadeOutShape, fadeOutDir] = reaperFadeShapeDir(
        reaperFadeEffectiveLengthSec(take.fade_out) > 1e-9 ? take.fade_out : item.fade_out,
    );

    const takeEnvs = activeTakeEnvelopes(item);
    const pitchEnvelope = findActiveEnvelope(takeEnvs, PITCH_ENV_TYPES);
    const takeVolEnv = overridden ? findActiveEnvelope(takeEnvs, VOL_ENV_TYPES) : null;
    const takePanEnv = findActiveEnvelope(takeEnvs, PAN_ENV_TYPES);
    const takeMuteEnv = findActiveEnvelope(takeEnvs, MUTE_ENV_TYPES);

    const media = (clip: Clip) => {
        clip.source_path = audioPath;
        clip.duration_sec = durationSec;
        clip.duration_frames = header?.total_frames ?? null;
        clip.source_sample_rate = header?.sample_rate ?? null;
        clip.pitch_range = { min: -24, max: 24 };
        clip.gain = convertVolume(takeGain);
        clip.clip_gain = convertVolume(itemTrimGain(item));
        clip.muted = muted;
        clip.reversed = reversed;
        clip.source_channels = sourceChannels;
        clip.loop_enabled = loop;
    };

    const made: string[] = [];
    const segments = stretchSegmentsFullCover(
        item.stretch_markers,
        take.s_offs,
        playRate,
        itemLength,
        durationSec,
        reversed,
    );
    if (segments.length > 0) {
        // Stretch markers: one clip per segment, active take only.
        const segCount = segments.length;
        const durations = segments.map((s) => fmax(segmentOffsetLength(s) / playRate, 0.001));
        const segClips: Clip[] = [];
        const pre: number[] = [];
        const post: number[] = [];
        let pos = itemPos + timeOffset;
        segments.forEach((seg, i) => {
            const effectiveRate = fmax(segmentVelocityAverage(seg), 0.01) * playRate;
            const d = durations[i];
            const wantPre = i > 0 ? segmentOverlapSec(durations[i - 1], d) : 0.0;
            const wantPost = i + 1 < segCount ? segmentOverlapSec(d, durations[i + 1]) : 0.0;
            const preSrc = wantPre * effectiveRate;
            const postSrc = wantPost * effectiveRate;
            const preTl = preSrc / effectiveRate;
            const postTl = postSrc / effectiveRate;
            const [srcStart, srcEnd] = reversed
                ? [seg.src_start - postSrc, fmax(seg.src_end + preSrc, seg.src_start - postSrc)]
                : [seg.src_start - preSrc, fmax(seg.src_end + postSrc, seg.src_start - preSrc)];
            const clipLength = fmax(d + preTl + postTl, 0.001);
            const baseName = clipNameFromPath(audioPath, env.paths);
            const clip = baseClip(
                newClipId(),
                trackId,
                segCount > 1 ? `${baseName} (${i + 1})` : baseName,
                pos - preTl,
                clipLength,
            );
            media(clip);
            clip.source_start_sec = srcStart;
            clip.source_end_sec = srcEnd;
            clip.playback_rate = clampF(f32(effectiveRate), f32(0.1), 10);
            clip.channel_mode = fromReaperChanmode(take.chan_mode);
            clip.snap_offset_sec =
                i === 0 ? fmin(fmax(item.snap_offs, 0.0), fmax(clipLength, 0.0)) : 0.0;
            clips.push(clip);
            made.push(clip.id);
            segClips.push(clip);
            pre.push(preTl);
            post.push(postTl);
            pos += d;
        });
        segClips.forEach((clip, i) => {
            const cap = fmax(clip.length_sec, 0.0);
            clip.fade_in_sec = fmin(i > 0 ? pre[i] + post[i - 1] : manualIn, cap);
            clip.fade_out_sec = fmin(i + 1 < segCount ? post[i] + pre[i + 1] : manualOut, cap);
            // Between segments the fades are linear; the item ends keep the imported shape.
            clip.fade_in_shape = i === 0 ? fadeInShape : 0.0;
            clip.fade_in_dir = i === 0 ? fadeInDir : 0.0;
            clip.fade_out_shape = i + 1 === segCount ? fadeOutShape : 0.0;
            clip.fade_out_dir = i + 1 === segCount ? fadeOutDir : 0.0;
            if (i === 0) clip.auto_fade_in_sec = fmin(autoIn, cap);
            if (i + 1 === segCount) clip.auto_fade_out_sec = fmin(autoOut, cap);
        });
    } else {
        const g = takeGeometryOf(take, itemLength, durationSec, reversed, loop);
        const [sourceStart, sourceEnd] = windowOrFallback(take, g);
        const takes: ClipTake[] = [];
        for (const t of [item.default_take, ...item.takes])
            takes.push(await buildAudioClipTake(item, t, baseDir, skippedFiles, env));
        const activeIdx = Math.min(reaperActiveTakeIndex(item), takes.length - 1);
        const active = takes[activeIdx];
        const clip = baseClip(
            newClipId(),
            trackId,
            rustTrim(active.name) === "" ? clipNameFromPath(audioPath, env.paths) : active.name,
            itemPos + timeOffset,
            itemLength,
        );
        clip.takes = takes;
        clip.active_take_id = active.id;
        media(clip);
        clip.source_start_sec = sourceStart;
        clip.source_end_sec = sourceEnd;
        clip.playback_rate = clampF(f32(playRate), f32(0.1), 10);
        clip.channel_mode = fromReaperChanmode(take.chan_mode);
        clip.snap_offset_sec = fmin(fmax(item.snap_offs, 0.0), fmax(itemLength, 0.0));
        clip.fade_in_sec = manualIn;
        clip.fade_out_sec = manualOut;
        clip.fade_in_shape = fadeInShape;
        clip.fade_out_shape = fadeOutShape;
        clip.fade_in_dir = fadeInDir;
        clip.fade_out_dir = fadeOutDir;
        clip.auto_fade_in_sec = autoIn;
        clip.auto_fade_out_sec = autoOut;
        syncTakeFromFlat(clip);
        clips.push(clip);
        made.push(clip.id);
    }

    writeTakeEnvelopeFrames(
        pitchAccum,
        curvesAccum,
        itemPos + timeOffset,
        itemLength,
        playRate,
        pitchSemitones,
        pitchEnvelope,
        takeVolEnv,
        takePanEnv,
        takeMuteEnv,
    );
    return made;
}
