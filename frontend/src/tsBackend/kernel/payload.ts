/**
 * Port of `state/payload.rs`, `models.rs` (`TimelineClipTake::from_take`,
 * `MidiPitchReferencePayload::from_target`) and `build_track_payload`: the timeline as the
 * frontend sees it.
 */

import type {
    Clip,
    ClipTake,
    MidiPitchReferencePayload,
    PitchSourceTarget,
    TempoPointPayload,
    TimelineClip,
    TimelineClipTake,
    TimelineState,
    TimelineStatePayload,
    TimelineTrack,
    Track,
} from "../serde/kernelSchema.gen.ts";
import { normalizeChannelModeRaw } from "./channelMode.ts";
import { pitchAnalysisAlgoId } from "./defaults.ts";
import { midiEffectiveLengthSec, midiPitchReference } from "./midiTake.ts";
import { compareCodePoints, formatFixed } from "./numeric.ts";

type ContentKind = "midi_take" | "pitch_reference";

/** `ClipTake::midi_content_kind`, as the payload names it. */
function takeContentKind(take: ClipTake): ContentKind | null {
    if (take.midi_take !== null) return "midi_take";
    return take.midi_note_data !== null ? "pitch_reference" : null;
}

/** `Clip::active_take_ref`: the active take, `None` when the clip has no takes. */
function activeTakeRef(clip: Clip): ClipTake | null {
    if (clip.takes.length === 0) return null;
    let idx = 0;
    if (clip.active_take_id !== null) {
        const found = clip.takes.findIndex((t) => t.id === clip.active_take_id);
        if (found >= 0) idx = found;
    }
    return clip.takes[idx] ?? null;
}

/** `Clip::midi_content_kind`. */
function clipContentKind(clip: Clip): ContentKind | null {
    const take = activeTakeRef(clip);
    const fromTake = take ? takeContentKind(take) : null;
    if (fromTake !== null) return fromTake;
    return clip.midi_note_data !== null ? "pitch_reference" : null;
}

/** `PitchSourceTarget::clip_id`. */
function targetClipId(target: PitchSourceTarget): string | null {
    return typeof target === "object" ? target.clip_id : null;
}

/** `PitchSourceTarget::take_id`: empty means "the source clip's active take". */
function targetTakeId(target: PitchSourceTarget): string | null {
    if (typeof target !== "object") return null;
    return target.take_id !== null && target.take_id.length > 0 ? target.take_id : null;
}

/** `MidiPitchReferencePayload::from_target`. */
function pitchReferencePayload(
    target: PitchSourceTarget,
    sourceName: string | null,
): MidiPitchReferencePayload | null {
    const clipId = targetClipId(target);
    if (clipId === null) return null;
    return { clip_id: clipId, take_id: targetTakeId(target), source_name: sourceName };
}

/** `source_event_id` (pitch_analysis/syllable.rs). */
export function sourceEventId(startSec: number, endSec: number): string {
    return `${formatFixed(startSec, 9)}:${formatFixed(endSec, 9)}`;
}

const nonEmpty = (s: string): string | null => (s.length > 0 ? s : null);

/** `TimelineClipTake::from_take`. */
export function timelineClipTakeFrom(take: ClipTake, includeMidi: boolean): TimelineClipTake {
    const midi = take.midi_take;
    const reference = midi !== null ? midiPitchReference(midi) : null;
    const analysis = take.syllable_analysis;
    return {
        id: take.id,
        name: take.name,
        gain: take.gain,
        source_path: take.source_path,
        source_path_relative: take.source_path_relative,
        duration_sec: take.duration_sec,
        duration_frames: take.duration_frames,
        source_sample_rate: take.source_sample_rate,
        source_start_sec: take.source_start_sec,
        source_end_sec: take.source_end_sec,
        playback_rate: take.playback_rate,
        reversed: take.reversed,
        loop_enabled: take.loop_enabled,
        channel_mode: normalizeChannelModeRaw(take.channel_mode),
        source_channels: take.source_channels,
        midi_note_data: includeMidi ? structuredClone(take.midi_note_data) : null,
        midi_fill_gaps: take.midi_note_data !== null ? take.midi_fill_gaps : null,
        midi_content_kind: takeContentKind(take),
        midi_pitch_source: midi !== null ? { ...midi.pitch_source } : null,
        midi_pitch_reference: reference !== null ? pitchReferencePayload(reference, null) : null,
        midi_take_note_count: midi !== null ? midi.notes.length : null,
        midi_take_length_sec: midi !== null ? midiEffectiveLengthSec(midi) : null,
        midi_take_note_data: includeMidi && midi !== null ? structuredClone(midi.notes) : null,
        midi_preview_enabled: midi !== null ? midi.preview.enabled : null,
        midi_preview_gain_db: midi !== null ? midi.preview.gain_db : null,
        midi_take_content_hash: midi !== null ? nonEmpty(midi.content_hash) : null,
        syllable_spans_sec:
            analysis !== null
                ? analysis.source_spans_sec.map((s) => [s.start_sec, s.end_sec])
                : null,
        syllable_notes:
            analysis !== null ? analysis.source_spans_sec.map((s) => s.midi_note) : null,
        syllable_analysis_window_sec: analysis !== null ? [...analysis.analyzed_window_sec] : null,
        syllable_event_ids:
            analysis !== null
                ? analysis.source_spans_sec.map(
                      (s) => s.event_id ?? sourceEventId(s.start_sec, s.end_sec),
                  )
                : null,
        game_block_baseline: structuredClone(take.game_block_baseline),
    };
}

/** `TimelineState::clip_payload` (full) or the lite projection of `to_payload_lite`. */
function clipPayload(tl: TimelineState, c: Clip, lite: boolean): TimelineClip {
    const midi = c.midi_take;
    const reference = midi !== null ? midiPitchReference(midi) : null;
    let pitchReference: MidiPitchReferencePayload | null = null;
    if (reference !== null) {
        const id = targetClipId(reference);
        const source = id !== null ? tl.clips.find((clip) => clip.id === id) : undefined;
        pitchReference = pitchReferencePayload(reference, source ? source.name : null);
    }
    return {
        id: c.id,
        group_id: c.group_id,
        track_id: c.track_id,
        name: c.name,
        start_sec: c.start_sec,
        length_sec: c.length_sec,
        color: c.color,
        takes: c.takes.map((t) => timelineClipTakeFrom(t, !lite)),
        active_take_id: c.active_take_id,
        source_path: c.source_path,
        source_path_relative: c.source_path_relative,
        duration_sec: c.duration_sec,
        duration_frames: c.duration_frames,
        source_sample_rate: c.source_sample_rate,
        waveform_preview: lite || c.waveform_preview === null ? null : [...c.waveform_preview],
        pitch_range: lite || c.pitch_range === null ? null : { ...c.pitch_range },
        gain: c.gain,
        clip_gain: c.clip_gain,
        muted: c.muted,
        source_start_sec: c.source_start_sec,
        source_end_sec: c.source_end_sec,
        playback_rate: c.playback_rate,
        clip_playback_rate: c.clip_playback_rate,
        reversed: c.reversed,
        channel_mode: c.channel_mode,
        source_channels: c.source_channels,
        loop_enabled: c.loop_enabled,
        snap_offset_sec: c.snap_offset_sec,
        fade_in_sec: c.fade_in_sec,
        fade_out_sec: c.fade_out_sec,
        fade_in_shape: c.fade_in_shape,
        fade_out_shape: c.fade_out_shape,
        fade_in_dir: c.fade_in_dir,
        fade_out_dir: c.fade_out_dir,
        auto_fade_in_sec: c.auto_fade_in_sec,
        auto_fade_out_sec: c.auto_fade_out_sec,
        formant_morph:
            c.formant_morph !== null
                ? {
                      enabled: c.formant_morph.enabled,
                      target_f1_hz: c.formant_morph.target_f1_hz,
                      target_f2_hz: c.formant_morph.target_f2_hz,
                      strength: c.formant_morph.strength,
                  }
                : null,
        midi_note_count: c.midi_note_data !== null ? c.midi_note_data.length : null,
        midi_note_data: lite ? null : structuredClone(c.midi_note_data),
        midi_fill_gaps: c.midi_note_data !== null ? c.midi_fill_gaps : null,
        midi_content_kind: clipContentKind(c),
        midi_pitch_source: midi !== null ? { ...midi.pitch_source } : null,
        midi_pitch_reference: pitchReference,
        midi_take_note_count: midi !== null ? midi.notes.length : null,
        midi_take_length_sec: midi !== null ? midiEffectiveLengthSec(midi) : null,
        midi_take_note_data: lite || midi === null ? null : structuredClone(midi.notes),
        midi_preview_enabled: midi !== null ? midi.preview.enabled : null,
        midi_preview_gain_db: midi !== null ? midi.preview.gain_db : null,
        midi_take_content_hash: midi !== null ? nonEmpty(midi.content_hash) : null,
        midi_source_path: midi !== null ? nonEmpty(midi.source_path) : null,
    };
}

function trackPayload(t: Track, depth: number, childIds: string[]): TimelineTrack {
    return {
        id: t.id,
        name: t.name,
        parent_id: t.parent_id,
        depth,
        child_track_ids: childIds,
        muted: t.muted,
        solo: t.solo,
        volume: t.volume,
        compose_enabled: t.compose_enabled,
        pitch_analysis_algo: pitchAnalysisAlgoId(t.pitch_analysis_algo),
        color: t.color,
    };
}

/** `build_track_payload`: depth-first by `order` from the roots, orphans appended. */
export function buildTrackPayload(tracks: readonly Track[]): TimelineTrack[] {
    const byParent = new Map<string | null, Track[]>();
    for (const t of tracks) {
        const list = byParent.get(t.parent_id) ?? [];
        list.push(t);
        byParent.set(t.parent_id, list);
    }
    // `sort_by_key` is stable, and so is `Array.prototype.sort`.
    for (const list of byParent.values()) list.sort((a, b) => a.order - b.order);
    const out: TimelineTrack[] = [];
    const dfs = (t: Track, depth: number) => {
        const children = byParent.get(t.id) ?? [];
        out.push(
            trackPayload(
                t,
                depth,
                children.map((c) => c.id),
            ),
        );
        for (const c of children) dfs(c, depth + 1);
    };
    for (const root of byParent.get(null) ?? []) dfs(root, 0);
    if (out.length !== tracks.length) {
        const seen = new Set(out.map((t) => t.id));
        for (const t of tracks) if (!seen.has(t.id)) out.push(trackPayload(t, 0, []));
    }
    return out;
}

/** `TimelineState::tempo_map_payload`. */
function tempoMapPayload(tl: TimelineState): TempoPointPayload[] | null {
    if (tl.tempo_map === null) return null;
    return tl.tempo_map.map((p) => ({
        id: p.id,
        position_sec: p.position_sec,
        bpm: p.bpm,
        numerator: p.numerator,
        denominator: p.denominator,
        scale:
            p.scale !== null
                ? {
                      key: p.scale.key,
                      name: p.scale.name,
                      notes: p.scale.notes !== null ? [...p.scale.notes] : null,
                  }
                : null,
    }));
}

function basePayload(tl: TimelineState, clips: TimelineClip[]): TimelineStatePayload {
    return {
        ok: true,
        tracks: buildTrackPayload(tl.tracks),
        clips,
        created_clip_ids: null,
        created_track_ids: null,
        selected_track_id: tl.selected_track_id,
        selected_clip_id: tl.selected_clip_id,
        bpm: tl.bpm,
        playhead_sec: tl.playhead_sec,
        project_sec: tl.project_sec,
        project: null,
        missing_files: null,
        disabled_group_ids: [...tl.disabled_group_ids].sort(compareCodePoints),
        tempo_map: tempoMapPayload(tl),
        undo_depth: null,
        redo_depth: null,
        notes_markdown: null,
        param_selection_restore: null,
        revision: null,
        params_revision: null,
        scope_clip_ids: null,
    };
}

/** `TimelineState::to_payload`. Revisions and history depths are the session's to fill. */
export function toPayload(tl: TimelineState): TimelineStatePayload {
    return basePayload(
        tl,
        tl.clips.map((c) => clipPayload(tl, c, false)),
    );
}

/** `TimelineState::to_payload_scoped`: only the named clips; tracks stay complete. */
export function toPayloadScoped(
    tl: TimelineState,
    clipIds: readonly string[],
): TimelineStatePayload {
    const wanted = new Set(clipIds);
    const payload = basePayload(
        tl,
        tl.clips.filter((c) => wanted.has(c.id)).map((c) => clipPayload(tl, c, false)),
    );
    payload.scope_clip_ids = [...clipIds];
    return payload;
}

/** `TimelineState::to_payload_lite`: no waveforms, pitch ranges or note arrays. */
export function toPayloadLite(tl: TimelineState): TimelineStatePayload {
    return basePayload(
        tl,
        tl.clips.map((c) => clipPayload(tl, c, true)),
    );
}
