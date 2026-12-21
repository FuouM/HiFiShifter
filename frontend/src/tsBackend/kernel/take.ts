/** Port of `state/model/take.rs` (`ClipTake`): the parts the project model uses. */

import type { Clip, ClipTake } from "../serde/kernelSchema.gen.ts";
import { normalizeChannelModeRaw } from "./channelMode.ts";
import { clampTakeGain } from "./gain.ts";
import {
    midiHasPitchSource,
    midiLegacyMirrorNotes,
    midiNormalize,
    midiRefreshHash,
    midiTakeFromLegacyNotes,
} from "./midiTake.ts";
import { f32 } from "./numeric.ts";

/** `sync_legacy_midi_mirror`: the legacy `midi_note_data` mirror follows the authoritative take. */
export function syncLegacyMidiMirror(take: ClipTake): void {
    const data = take.midi_take;
    if (data === null) return;
    if (midiHasPitchSource(data)) {
        take.midi_note_data = midiLegacyMirrorNotes(data);
        take.midi_fill_gaps = data.pitch_source.options.fill_gaps;
    } else {
        take.midi_note_data = null;
        take.midi_fill_gaps = false;
    }
}

/** `normalize_midi_take`: authoritative MIDI content from either form, mirror refreshed. */
export function normalizeMidiTake(take: ClipTake): void {
    if (take.midi_take !== null) {
        const data = take.midi_take;
        midiNormalize(data);
        if (data.content_hash.length === 0) midiRefreshHash(data);
    } else if (take.midi_note_data !== null) {
        take.midi_take = midiTakeFromLegacyNotes(
            take.midi_note_data.map((n) => ({ ...n })),
            take.midi_fill_gaps,
            take.name,
        );
    }
    syncLegacyMidiMirror(take);
}

function clipRate(clip: Clip): number {
    return Number.isFinite(clip.clip_playback_rate) && clip.clip_playback_rate > 1e-6
        ? clip.clip_playback_rate
        : 1;
}

/** `apply_to_clip`: writes this take into the clip's active-take projection. */
export function applyTakeToClip(take: ClipTake, clip: Clip): void {
    const rate = clipRate(clip);
    clip.gain = clampTakeGain(take.gain);
    clip.source_path = take.source_path;
    clip.source_path_relative = take.source_path_relative;
    clip.duration_sec = take.duration_sec;
    clip.duration_frames = take.duration_frames;
    clip.source_sample_rate = take.source_sample_rate;
    clip.source_file_fingerprint = take.source_file_fingerprint;
    clip.source_file_mtime = take.source_file_mtime;
    clip.source_file_size = take.source_file_size;
    clip.content_id = take.content_id;
    // A take without identity must not erase a known one (see the Rust comment).
    clip.content_identity =
        take.content_identity !== null ? { ...take.content_identity } : clip.content_identity;
    clip.waveform_preview = take.waveform_preview === null ? null : [...take.waveform_preview];
    clip.pitch_range = take.pitch_range === null ? null : { ...take.pitch_range };
    clip.source_start_sec = take.source_start_sec;
    clip.source_end_sec = take.source_end_sec;
    clip.playback_rate = f32(rate * take.playback_rate);
    clip.reversed = take.reversed;
    clip.loop_enabled = take.loop_enabled;
    clip.channel_mode = normalizeChannelModeRaw(take.channel_mode);
    clip.source_channels = take.source_channels;
    clip.midi_note_data =
        take.midi_note_data === null ? null : take.midi_note_data.map((n) => ({ ...n }));
    clip.midi_fill_gaps = take.midi_fill_gaps;
    clip.midi_take = take.midi_take === null ? null : structuredClone(take.midi_take);
}

/**
 * `ClipTake::from_clip`: a take built from the clip's projection. With takes present, the
 * projection's rate is Item x Take, so the Item rate is divided back out.
 */
export function takeFromClip(clip: Clip, activeTakeName: string | null): ClipTake {
    const playbackRate =
        clip.takes.length === 0 ? clip.playback_rate : f32(clip.playback_rate / clipRate(clip));
    return {
        id: `${clip.id}_take_1`,
        name: clip.takes.length === 0 ? clip.name : (activeTakeName ?? ""),
        gain: clampTakeGain(clip.gain),
        source_path: clip.source_path,
        source_path_relative: clip.source_path_relative,
        duration_sec: clip.duration_sec,
        duration_frames: clip.duration_frames,
        source_sample_rate: clip.source_sample_rate,
        source_file_fingerprint: clip.source_file_fingerprint,
        source_file_mtime: clip.source_file_mtime,
        source_file_size: clip.source_file_size,
        content_id: clip.content_id,
        content_identity: clip.content_identity === null ? null : { ...clip.content_identity },
        waveform_preview: clip.waveform_preview === null ? null : [...clip.waveform_preview],
        pitch_range: clip.pitch_range === null ? null : { ...clip.pitch_range },
        source_start_sec: clip.source_start_sec,
        source_end_sec: clip.source_end_sec,
        playback_rate: playbackRate,
        reversed: clip.reversed,
        loop_enabled: clip.loop_enabled,
        channel_mode: normalizeChannelModeRaw(clip.channel_mode),
        source_channels: clip.source_channels,
        channel_decision: null,
        midi_note_data:
            clip.midi_note_data === null ? null : clip.midi_note_data.map((n) => ({ ...n })),
        midi_fill_gaps: clip.midi_fill_gaps,
        midi_take: clip.midi_take === null ? null : structuredClone(clip.midi_take),
        syllable_analysis: null,
        game_block_baseline: null,
        stretch_markers: [],
        envelopes: null,
    };
}
