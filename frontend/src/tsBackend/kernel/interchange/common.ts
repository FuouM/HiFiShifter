/**
 * Port of `interchange/common.rs` (helpers shared by the REAPER and VocalShifter importers) and
 * of the media extension tables in `media.rs`.
 */

import { newId, newUuid } from "../ids.ts";
import type { PathOps } from "../host.ts";
import { fmax, fmin } from "../numeric.ts";

/** The app's default track palette, starting with grey. */
export const TRACK_COLORS = [
    "#74787e",
    "#4a8fd1",
    "#7b6bc4",
    "#43a875",
    "#cf6f2e",
    "#f087b5",
    "#b845a5",
    "#f0d25e",
    "#d94f4a",
];

/** Colour of every clip created by an import. */
export const IMPORTED_CLIP_COLOR = "#4fc3f7";

export function trackColor(index: number): string {
    return TRACK_COLORS[index % TRACK_COLORS.length];
}

export function clipColor(): string {
    return IMPORTED_CLIP_COLOR;
}

/** `new_track_id`: a dashed UUID. */
export function newTrackId(): string {
    return newUuid();
}

/** `new_clip_id`: `clip_` + a dashed UUID (not `new_id`'s undashed form). */
export function newClipId(): string {
    return `clip_${newUuid()}`;
}

export { newId };

export const AUDIO_EXTENSIONS = [
    "wav",
    "mp3",
    "flac",
    "ogg",
    "oga",
    "opus",
    "aac",
    "m4a",
    "aif",
    "aiff",
    "wma",
    "ac3",
    "eac3",
    "ape",
    "wv",
    "mp2",
    "mpa",
    "dts",
    "amr",
];

export const VIDEO_EXTENSIONS = [
    "mp4",
    "m4v",
    "mov",
    "mkv",
    "webm",
    "avi",
    "flv",
    "wmv",
    "ts",
    "mts",
    "m2ts",
    "vob",
    "mpg",
    "mpeg",
    "3gp",
    "3g2",
    "ogv",
    "rm",
    "rmvb",
];

const asciiLower = (s: string) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());

/** `media::is_media_extension`: audio or video, by extension (ASCII case-insensitive). */
export function isMediaExtension(path: string, paths: PathOps): boolean {
    const ext = paths.extension(path);
    if (ext === null) return false;
    const lower = asciiLower(ext);
    return AUDIO_EXTENSIONS.includes(lower) || VIDEO_EXTENSIONS.includes(lower);
}

/** `media::is_video_extension` (ASCII case-insensitive). */
export function isVideoExtension(path: string, paths: PathOps): boolean {
    const ext = paths.extension(path);
    return ext !== null && VIDEO_EXTENSIONS.includes(asciiLower(ext));
}

/** `is_audio_supported`: whether the app can open the file (by extension). */
export function isAudioSupported(path: string, paths: PathOps): boolean {
    return isMediaExtension(path, paths);
}

/** Upper bound of the cross-fade between adjacent segments (seconds). */
export const SEGMENT_OVERLAP_MAX_SEC = 0.1;

/** 50% of the shorter segment, capped at half of `SEGMENT_OVERLAP_MAX_SEC`. */
export function segmentOverlapSec(leftTimelineSec: number, rightTimelineSec: number): number {
    return fmin(
        fmin(fmax(leftTimelineSec, 0.0) * 0.5, fmax(rightTimelineSec, 0.0) * 0.5),
        SEGMENT_OVERLAP_MAX_SEC * 0.5,
    );
}
