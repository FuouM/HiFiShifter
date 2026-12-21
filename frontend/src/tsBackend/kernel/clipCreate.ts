/**
 * Port of clip creation with media (`state/clips/add.rs`: `add_clip` with a source path,
 * `import_audio_item`; `state/clips/bulk.rs`: `create_clips_bulk`; `state/clips/patch.rs`:
 * `apply_channel_decision_to_clip`). The disk reads Rust does inline (file metadata, the
 * fingerprint, the WAV preview or a video's header) go through `HostFs` before the state
 * change, which stays synchronous (`addClip` in `midiEdit.ts`).
 */

import type {
    CreateClipTemplatePayload,
    CreateClipsBulkPayload,
    TimelineState,
} from "../serde/kernelSchema.gen.ts";
import { syncTakeFromFlat } from "./clip.ts";
import { emptyClipPatch, patchClipState, type ClipPolicy } from "./clipPatch.ts";
import { applyResolution, type ChannelResolution } from "./channelPolicy.ts";
import { computeFileFingerprint, populateClipFileMetadata } from "./fileMeta.ts";
import type { HostFs, PathOps } from "./host.ts";
import { newId } from "./ids.ts";
import { isVideoExtension } from "./interchange/common.ts";
import { applyLinkedParamsToClip } from "./linkedParams.ts";
import { setClipPitchReferenceNotes } from "./midiClipImport.ts";
import { addClip, type NewClipMedia } from "./midiEdit.ts";
import { remapTakeIds } from "./split.ts";
import { applyTakeToClip } from "./take.ts";
import { ensureProjectEndSec } from "./takes.ts";
import type { WavInfo } from "./wavHeader.ts";

/** What clip creation reads from the host. */
export interface ClipMediaEnv {
    fs: HostFs;
    paths: PathOps;
}

/**
 * `try_read_audio_header_only` for video (no preview: the frontend asks for peaks on demand),
 * else `try_read_wav_info(path, 4096)`.
 */
async function readImportInfo(env: ClipMediaEnv, path: string): Promise<WavInfo | null> {
    if (isVideoExtension(path, env.paths)) {
        const header = env.fs.audioHeader ? await env.fs.audioHeader(path) : null;
        return header === null ? null : { ...header, waveform_preview: [] };
    }
    return env.fs.audioInfo ? env.fs.audioInfo(path, 4096) : null;
}

/**
 * The media fields `add_clip` gives a new clip of `sourcePath`: inherited from a clip of the
 * same source that has a preview, else read from the file when it exists.
 */
async function clipMedia(
    env: ClipMediaEnv,
    tl: TimelineState,
    sourcePath: string,
): Promise<NewClipMedia> {
    const inherited = tl.clips.find(
        (c) => c.source_path === sourcePath && c.waveform_preview !== null,
    );
    const media: NewClipMedia = {
        source_path: sourcePath,
        duration_sec: inherited?.duration_sec ?? null,
        duration_frames: inherited?.duration_frames ?? null,
        source_sample_rate: inherited?.source_sample_rate ?? null,
        source_file_mtime: null,
        source_file_size: null,
        source_file_fingerprint: null,
        waveform_preview: inherited ? structuredClone(inherited.waveform_preview) : null,
        pitch_range: inherited?.pitch_range ? { ...inherited.pitch_range } : null,
        source_channels: inherited?.source_channels ?? null,
    };
    if (media.waveform_preview !== null || !(await env.fs.exists(sourcePath))) return media;
    const stat = await env.fs.stat(sourcePath);
    if (stat !== null) {
        media.source_file_size = stat.size;
        media.source_file_mtime = stat.mtimeSec;
    }
    media.source_file_fingerprint = await computeFileFingerprint(env.fs, sourcePath);
    const info = await readImportInfo(env, sourcePath);
    if (info !== null) {
        media.duration_sec = info.duration_sec;
        media.duration_frames = info.total_frames;
        media.source_sample_rate = info.sample_rate;
        media.waveform_preview = info.waveform_preview;
        media.source_channels = info.channels > 0 ? info.channels : null;
    }
    return media;
}

/**
 * `add_clip`: a clip (blank, or referencing media); the import channel policy is the
 * caller's (`applyChannelDecisionToClip`).
 */
export async function addClipWithSource(
    env: ClipMediaEnv,
    tl: TimelineState,
    trackId: string | null,
    name: string | null,
    startSec: number | null,
    lengthSec: number | null,
    sourcePath: string | null,
    policy: ClipPolicy,
): Promise<string> {
    const media = sourcePath === null ? null : await clipMedia(env, tl, sourcePath);
    const id = addClip(tl, trackId, name, startSec, lengthSec, policy, media);
    // Rust fills file metadata for every new clip (also an inherited preview without it).
    const clip = tl.clips.find((c) => c.id === id)!;
    await populateClipFileMetadata(env.fs, clip);
    return id;
}

/** `apply_channel_decision_to_clip`: true when the first take's channel mode changed. */
export function applyChannelDecisionToClip(
    tl: TimelineState,
    clipId: string,
    resolution: ChannelResolution,
): boolean {
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined) return false;
    if (clip.takes.length === 0) syncTakeFromFlat(clip);
    const take = clip.takes[0];
    if (take === undefined || !applyResolution(take, resolution).modeChanged) return false;
    applyTakeToClip(structuredClone(take), clip);
    return true;
}

/**
 * `import_audio_item`: a media file as a new clip named after `displayName` (trimmed) or the
 * file name, as long as the media (4 s when unreadable); `resolution` is the precomputed
 * channel decision.
 */
export async function importAudioItem(
    env: ClipMediaEnv,
    tl: TimelineState,
    audioPath: string,
    trackId: string | null,
    startSec: number | null,
    resolution: ChannelResolution,
    displayName: string | null,
    policy: ClipPolicy,
): Promise<string> {
    const trimmed = displayName?.trim() ?? "";
    const name = trimmed.length > 0 ? trimmed : (env.paths.fileName(audioPath) ?? "Audio");
    const info = await readImportInfo(env, audioPath);
    const lengthSec = info === null ? 4 : info.total_frames / info.sample_rate;
    const clipId = await addClipWithSource(
        env,
        tl,
        trackId,
        name,
        startSec,
        lengthSec,
        audioPath,
        policy,
    );
    const clip = tl.clips.find((c) => c.id === clipId)!;
    clip.duration_sec = info?.duration_sec ?? null;
    clip.duration_frames = info?.total_frames ?? null;
    clip.source_sample_rate = info?.sample_rate ?? null;
    clip.waveform_preview = info?.waveform_preview ?? null;
    syncTakeFromFlat(clip);
    const take = clip.takes[0];
    if (take !== undefined && applyResolution(take, resolution).modeChanged)
        applyTakeToClip(structuredClone(take), clip);
    return clipId;
}

/** The `ClipStatePatch` a bulk template applies to its new clip. */
function templatePatch(t: CreateClipTemplatePayload) {
    return {
        ...emptyClipPatch(),
        name: t.name,
        start_sec: t.start_sec,
        length_sec: t.length_sec,
        take_gain: t.gain,
        item_gain: t.clip_gain,
        muted: t.muted,
        source_start_sec: t.source_start_sec,
        source_end_sec: t.source_end_sec,
        playback_rate: t.playback_rate,
        reversed: t.reversed,
        loop_enabled: t.loop_enabled,
        snap_offset_sec: t.snap_offset_sec,
        fade_in_sec: t.fade_in_sec,
        fade_out_sec: t.fade_out_sec,
        fade_in_shape: t.fade_in_shape,
        fade_out_shape: t.fade_out_shape,
        fade_in_dir: t.fade_in_dir,
        fade_out_dir: t.fade_out_dir,
        auto_fade_in_sec: t.auto_fade_in_sec,
        auto_fade_out_sec: t.auto_fade_out_sec,
    };
}

/**
 * `create_clips_bulk`: each template copies its `source_clip_id` clip (takes remapped,
 * ungrouped) or creates a clip from its source path, then gets the template's state, linked
 * params and MIDI notes. Returns the new ids in template order.
 */
export async function createClipsBulk(
    env: ClipMediaEnv,
    tl: TimelineState,
    payload: CreateClipsBulkPayload,
    policy: ClipPolicy,
): Promise<string[]> {
    const created: string[] = [];
    for (const t of payload.templates) {
        const source =
            t.source_clip_id === null ? undefined : tl.clips.find((c) => c.id === t.source_clip_id);
        let id: string;
        if (source !== undefined) {
            const copy = structuredClone(source);
            copy.id = newId("clip");
            syncTakeFromFlat(copy);
            remapTakeIds(copy);
            copy.group_id = null;
            copy.track_id = t.track_id;
            copy.name = t.name;
            copy.start_sec = t.start_sec;
            copy.length_sec = t.length_sec;
            ensureProjectEndSec(tl, copy.start_sec + copy.length_sec);
            tl.clips.push(copy);
            id = copy.id;
        } else {
            id = await addClipWithSource(
                env,
                tl,
                t.track_id,
                t.name,
                t.start_sec,
                t.length_sec,
                t.source_path,
                policy,
            );
        }
        patchClipState(tl, id, templatePatch(t), policy);
        if (t.linked_params !== null) applyLinkedParamsToClip(tl, id, t.linked_params);
        if (t.midi_note_data !== null) {
            const clip = tl.clips.find((c) => c.id === id);
            if (clip !== undefined) {
                setClipPitchReferenceNotes(
                    clip,
                    structuredClone(t.midi_note_data),
                    t.midi_fill_gaps ?? false,
                );
                clip.source_path = null;
                clip.source_path_relative = null;
                clip.color = "cyan";
                clip.pitch_range = { min: 0, max: 127 };
            }
        }
        created.push(id);
    }
    if (payload.select_created_clips) {
        tl.selected_clip_id = created[0] ?? null;
        const first = created.length > 0 ? tl.clips.find((c) => c.id === created[0]) : undefined;
        if (first !== undefined) {
            tl.selected_track_id = first.track_id;
            tl.playhead_sec = first.start_sec;
        }
    }
    return created;
}
