/**
 * Golden IPC payloads, shared with the Rust kernel (X2 / X3).
 *
 * `backend/hifishifter-kernel/tests/fixtures/ipc/*.json` are what the backend sends; the kernel
 * test `ipc_payload_golden` pins them. Here every object in them is checked against the
 * frontend's TypeScript type:
 *
 * - every field the backend sends is declared in the type (a renamed or new Rust field fails);
 * - every required field of the type is present (a removed Rust field fails).
 *
 * The key tables below are typed `KeySpec<T>`: TypeScript forces one entry per field of `T`,
 * labelled "required" or "optional" exactly as `T` declares it, so a type change that is not
 * mirrored here fails typecheck. No code generation: the JSON files are the contract.
 */
import { describe, expect, it } from "vitest";

import envelopesText from "../../../../backend/hifishifter-kernel/tests/fixtures/ipc/envelopes.json?raw";
import playbackText from "../../../../backend/hifishifter-kernel/tests/fixtures/ipc/playback_state.json?raw";
import timelineText from "../../../../backend/hifishifter-kernel/tests/fixtures/ipc/timeline_state.json?raw";
import errorCodesText from "../../../../backend/hifishifter-kernel/tests/fixtures/error-codes.txt?raw";
import type {
    PlaybackStateResult,
    TempoPointPayload,
    TimelineClip,
    TimelineClipTake,
    TimelineResult,
    TimelineTrack,
} from "../../types/api";
import { failureCode, isOk, type Envelope } from "./envelope";

/** One entry per field of `T`: "required" for required fields, "optional" for optional ones. */
type KeySpec<T> = { [K in keyof T]-?: object extends Pick<T, K> ? "optional" : "required" };

type Json = Record<string, unknown>;

/** Problems of `value` against `spec`, prefixed with `where`. */
function checkKeys(where: string, value: unknown, spec: Record<string, string>): string[] {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
        return [`${where}: not an object`];
    }
    const problems: string[] = [];
    for (const key of Object.keys(value)) {
        if (!(key in spec)) problems.push(`${where}.${key}: sent by the backend, not in the type`);
    }
    for (const [key, presence] of Object.entries(spec)) {
        if (presence === "required" && !(key in value)) {
            problems.push(`${where}.${key}: required by the type, not sent by the backend`);
        }
    }
    return problems;
}

const TIMELINE_RESULT: KeySpec<TimelineResult> = {
    ok: "required",
    tracks: "required",
    clips: "required",
    created_clip_ids: "optional",
    created_track_ids: "optional",
    imported_item: "optional",
    imported_clip_id: "optional",
    import_pending: "optional",
    selected_track_id: "required",
    selected_clip_id: "required",
    bpm: "required",
    playhead_sec: "required",
    project_sec: "optional",
    project: "optional",
    missing_files: "optional",
    skipped_files: "optional",
    disabled_group_ids: "optional",
    tempo_map: "optional",
    project_version_too_new: "optional",
    project_file_version: "optional",
    current_project_file_version: "optional",
    undo_depth: "optional",
    redo_depth: "optional",
    notes_markdown: "optional",
    param_selection_restore: "optional",
};

const TIMELINE_TRACK: KeySpec<TimelineTrack> = {
    id: "required",
    name: "required",
    parent_id: "optional",
    depth: "optional",
    child_track_ids: "optional",
    muted: "required",
    solo: "required",
    volume: "required",
    compose_enabled: "required",
    pitch_analysis_algo: "required",
    color: "required",
};

const TIMELINE_CLIP: KeySpec<TimelineClip> = {
    id: "required",
    group_id: "optional",
    track_id: "required",
    name: "required",
    start_sec: "required",
    length_sec: "required",
    color: "required",
    takes: "optional",
    active_take_id: "optional",
    clip_gain: "optional",
    source_path: "optional",
    source_path_relative: "optional",
    duration_sec: "optional",
    duration_frames: "optional",
    source_sample_rate: "optional",
    waveform_preview: "optional",
    pitch_range: "optional",
    gain: "optional",
    muted: "optional",
    source_start_sec: "optional",
    source_end_sec: "optional",
    playback_rate: "optional",
    clip_playback_rate: "optional",
    reversed: "optional",
    channel_mode: "optional",
    source_channels: "optional",
    loop_enabled: "optional",
    host_media: "optional",
    host_media_reason: "optional",
    snap_offset_sec: "optional",
    fade_in_sec: "optional",
    host_fades: "optional",
    fade_out_sec: "optional",
    fade_in_shape: "optional",
    fade_out_shape: "optional",
    fade_in_dir: "optional",
    fade_out_dir: "optional",
    auto_fade_in_sec: "optional",
    auto_fade_out_sec: "optional",
    formant_morph: "optional",
    midi_note_count: "optional",
    midi_content_kind: "optional",
    midi_pitch_source: "optional",
    midi_pitch_reference: "optional",
    midi_take_note_count: "optional",
    midi_take_length_sec: "optional",
    midi_take_note_data: "optional",
    midi_preview_enabled: "optional",
    midi_monitor_gain_db: "optional",
    midi_take_content_hash: "optional",
    midi_source_path: "optional",
    midi_note_data: "optional",
    midi_fill_gaps: "optional",
    syllable_spans_sec: "optional",
    syllable_notes: "optional",
    syllable_analysis_window_sec: "optional",
    syllable_event_ids: "optional",
    game_block_baseline: "optional",
};

const TIMELINE_CLIP_TAKE: KeySpec<TimelineClipTake> = {
    id: "required",
    name: "required",
    gain: "required",
    source_path: "optional",
    source_path_relative: "optional",
    duration_sec: "optional",
    duration_frames: "optional",
    source_sample_rate: "optional",
    source_start_sec: "required",
    source_end_sec: "required",
    playback_rate: "required",
    reversed: "required",
    loop_enabled: "required",
    channel_mode: "optional",
    source_channels: "optional",
    midi_note_data: "optional",
    midi_fill_gaps: "optional",
    midi_content_kind: "optional",
    midi_pitch_source: "optional",
    midi_pitch_reference: "optional",
    midi_take_note_count: "optional",
    midi_take_length_sec: "optional",
    midi_take_note_data: "optional",
    midi_preview_enabled: "optional",
    midi_monitor_gain_db: "optional",
    midi_take_content_hash: "optional",
    midi_source_path: "optional",
    syllable_spans_sec: "optional",
    syllable_notes: "optional",
    syllable_analysis_window_sec: "optional",
    syllable_event_ids: "optional",
    game_block_baseline: "optional",
    stretch_markers: "optional",
    envelopes: "optional",
};

const TEMPO_POINT: KeySpec<TempoPointPayload> = {
    id: "required",
    positionSec: "required",
    bpm: "required",
    numerator: "required",
    denominator: "required",
    scale: "required",
};

const PLAYBACK_STATE: KeySpec<PlaybackStateResult> = {
    ok: "required",
    is_playing: "required",
    waiting_for_render: "optional",
    target: "required",
    base_sec: "required",
    position_sec: "required",
    duration_sec: "required",
};

const timeline = JSON.parse(timelineText) as Json;
const playback = JSON.parse(playbackText) as Json;
const envelopes = JSON.parse(envelopesText) as { ok: Json; failure: Json };

function list(value: unknown): Json[] {
    return Array.isArray(value) ? (value as Json[]) : [];
}

describe("golden IPC payloads", () => {
    it("the timeline state matches TimelineResult and its nested types", () => {
        const clips = list(timeline.clips);
        const tempo = list(timeline.tempo_map);
        expect(clips.length).toBeGreaterThan(0);
        expect(list(timeline.tracks).length).toBeGreaterThan(0);
        expect(tempo.length).toBeGreaterThan(0);
        const problems = [
            ...checkKeys("timeline", timeline, TIMELINE_RESULT),
            ...list(timeline.tracks).flatMap((track, i) =>
                checkKeys(`tracks[${i}]`, track, TIMELINE_TRACK),
            ),
            ...clips.flatMap((clip, i) => [
                ...checkKeys(`clips[${i}]`, clip, TIMELINE_CLIP),
                ...list(clip.takes).flatMap((take, j) =>
                    checkKeys(`clips[${i}].takes[${j}]`, take, TIMELINE_CLIP_TAKE),
                ),
            ]),
            ...tempo.flatMap((point, i) => checkKeys(`tempo_map[${i}]`, point, TEMPO_POINT)),
        ];
        expect(problems).toEqual([]);
    });

    it("the playback state matches PlaybackStateResult", () => {
        expect(checkKeys("playback", playback, PLAYBACK_STATE)).toEqual([]);
    });

    it("the envelopes match the frontend's Envelope type", () => {
        const ok = envelopes.ok as unknown as Envelope<{ clipId: string }>;
        expect(isOk(ok)).toBe(true);
        expect(failureCode(ok)).toBeNull();

        const failure = envelopes.failure as unknown as Envelope<{ clipId: string }>;
        expect(isOk(failure)).toBe(false);
        const code = failureCode(failure);
        const knownCodes = errorCodesText
            .split("\n")
            .map((line) => line.trim())
            .filter((line) => line && !line.startsWith("#"));
        expect(code).not.toBeNull();
        expect(knownCodes).toContain(code);
    });
});
