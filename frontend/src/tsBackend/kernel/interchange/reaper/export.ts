/**
 * Port of `interchange/reaper/export.rs`: selected clips to REAPERMedia clipboard data (one
 * item per clip, every take, fades, the take PITCHENV and ENVSEG track envelope segments).
 */

import type {
    Clip,
    ClipTake,
    MidiNoteEvent,
    TimelineState,
} from "../../../serde/kernelSchema.gen.ts";
import { activeTakeIndex, normalizeTakes } from "../../clip.ts";
import { normalizeChannelModeRaw } from "../../channelMode.ts";
import { clampGain } from "../../gain.ts";
import { midiBakedNotes, midiHasPitchSource } from "../../midiTake.ts";
import { clamp, f32, fmax, fmin, partialCmp } from "../../numeric.ts";
import type { PathOps } from "../../host.ts";
import { SECTION_MODE_REVERSED, SECTION_MODE_WHOLE_SOURCE } from "../../takeGeometry.ts";
import { remEuclid, type Result } from "../../takes.ts";
import { TempoTickConverter } from "../../tempoIntegration.ts";
import { VIDEO_EXTENSIONS } from "../common.ts";
import { rustTrim } from "../rustText.ts";
import type { UnvoicedFill } from "../../pitchBridge.ts";
import {
    buildClipExportCurves,
    buildTakePitchEnvelope,
    buildTrackEnvsegEnvelopes,
    emptyClipExportCurves,
    type ClipExportCurves,
} from "./exportCurves.ts";
import {
    newReaperData,
    newReaperItem,
    newReaperSource,
    newReaperTake,
    newReaperTrack,
    type ReaperItem,
    type ReaperMidiEvent,
    type ReaperSource,
    type ReaperTake,
} from "./model.ts";
import { serializeReaperClipboard } from "./write.ts";

export interface ReaperExportResult {
    bytes: Uint8Array;
    exported_clip_count: number;
    skipped_clip_count: number;
    track_count: number;
}

export const REAPER_EXPORT_NO_SUPPORTED_CLIPS = "reaper_export_no_supported_clips";

/** `fade_values`: the FADEIN / FADEOUT array (shape, manual, auto, mirror, selector, dir, 0). */
export function fadeValues(
    shape: number,
    dir: number,
    manualLengthSec: number,
    autoLengthSec: number,
): number[] {
    const s = Number.isFinite(shape) ? shape : 0.0;
    return [
        s,
        fmax(manualLengthSec, 0.0),
        fmax(autoLengthSec, 0.0),
        clamp(Math.trunc(s), 0.0, 255.0),
        autoLengthSec > 1e-9 ? 1.0 : 0.0,
        clamp(dir, -1.0, 1.0),
        0.0,
    ];
}

/** `source_bounds`: the take's forward source window. */
function sourceBounds(take: ClipTake, clipLengthSec: number): [number, number] {
    const start = take.reversed ? fmax(take.source_start_sec, 0.0) : take.source_start_sec;
    let end = fmax(take.source_end_sec, start);
    if (end <= start) {
        const d = take.duration_sec;
        end =
            d !== null && d > start
                ? d
                : start + clipLengthSec * fmax(take.playback_rate, f32(0.01));
    }
    return [start, fmax(end, start)];
}

/** `reaper_source_type`: WAVE / MP3 / FLAC, everything else (video included) VIDEO. */
function reaperSourceType(path: string, paths: PathOps): string {
    const ext = paths.extension(path);
    if (ext === null) return "VIDEO";
    const lower = ext.replace(/[A-Z]/g, (c) => c.toLowerCase());
    if ((VIDEO_EXTENSIONS as readonly string[]).includes(lower)) return "VIDEO";
    if (lower === "wav") return "WAVE";
    if (lower === "mp3") return "MP3";
    if (lower === "flac") return "FLAC";
    return "VIDEO";
}

/** `audio_source`: a bare source, or a `SECTION` wrapper (mode, start, length). */
function audioSource(
    take: ClipTake,
    section: [number, number, number] | null,
    paths: PathOps,
): ReaperSource {
    const path = take.source_path ?? "";
    const source = newReaperSource();
    source.file_path = path;
    if (section !== null) {
        source.source_type = "SECTION";
        source.section_mode = section[0];
        source.section_start_sec = section[1];
        source.section_length_sec = fmax(section[2], 0.0);
    } else source.source_type = reaperSourceType(path, paths);
    return source;
}

/** `(x).round() as u64`: half away from zero, saturating (NaN and negatives -> 0). */
function roundU64(x: number): number {
    return Number.isNaN(x) || x <= 0 ? 0 : Math.round(x);
}

/** `midi_source`: notes (pitch-bend baked for pitch sources) and expression events. */
function midiSource(take: ClipTake, bpm: number): ReaperSource {
    const data = take.midi_take;
    const ppq = clamp(data === null ? 960 : Math.max(data.ticks_per_beat, 1), 24, 32767);
    const notes: MidiNoteEvent[] =
        data !== null
            ? midiHasPitchSource(data)
                ? midiBakedNotes(data)
                : data.notes
            : (take.midi_note_data ?? []);
    const raw: [number, number, number, number][] = [];
    for (const note of notes) {
        const noteNumber = roundHalfAway(clamp(note.note, 0.0, 127.0));
        const channel = Math.min(note.channel, 15);
        // `(x * ppq * bpm / 60).round()`: the same operation order as Rust.
        const startTick = roundU64((fmax(note.start_sec, 0.0) * ppq * fmax(bpm, 1.0)) / 60.0);
        const endTick = Math.max(
            roundU64((fmax(note.end_sec, note.start_sec) * ppq * fmax(bpm, 1.0)) / 60.0),
            startTick,
        );
        raw.push([startTick, 0x90 | channel, noteNumber, note.velocity]);
        raw.push([endTick, 0x80 | channel, noteNumber, 0]);
    }
    if (data !== null) {
        for (const event of data.expression) {
            const tick = roundU64((fmax(event.time_sec, 0.0) * ppq * fmax(bpm, 1.0)) / 60.0);
            const k = event.kind;
            let bytes: [number, number, number];
            switch (k.variant) {
                case "ControlChange":
                    bytes = [0xb0 | Math.min(k.channel, 15), k.controller & 0x7f, k.value & 0x7f];
                    break;
                case "PitchBend": {
                    const v = clamp(k.value + 8192, 0, 16383);
                    bytes = [0xe0 | Math.min(k.channel, 15), v & 0x7f, (v >> 7) & 0x7f];
                    break;
                }
                case "ProgramChange":
                    bytes = [0xc0 | Math.min(k.channel, 15), k.program & 0x7f, 0];
                    break;
                case "ChannelAftertouch":
                    bytes = [0xd0 | Math.min(k.channel, 15), k.value & 0x7f, 0];
                    break;
                case "PolyAftertouch":
                    bytes = [0xa0 | Math.min(k.channel, 15), k.key & 0x7f, k.value & 0x7f];
                    break;
                default:
                    continue; // SysEx / Meta can't be written as a 3-byte E line
            }
            raw.push([tick, ...bytes]);
        }
    }
    raw.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
    const events: ReaperMidiEvent[] = [];
    let cumulative = 0;
    for (const [tick, status, data1, data2] of raw) {
        events.push({ tick_offset: Math.max(tick - cumulative, 0), status, data1, data2 });
        cumulative = tick;
    }
    const source = newReaperSource();
    source.source_type = "MIDI";
    source.midi_source = {
        ticks_per_qn: ppq,
        events,
        igntempo: { ignore_project: false, tempo: fmax(bpm, 1.0), beats: 4, beat_note: 4 },
    };
    return source;
}

/** `x.round() as u8` for a value already clamped to 0..=127 (NaN -> 0). */
function roundHalfAway(v: number): number {
    return Number.isNaN(v) ? 0 : Math.sign(v) * Math.round(Math.abs(v));
}

/** `fill_reaper_take`: one take's fields and source; false when it has nothing to export. */
function fillReaperTake(
    dest: ReaperTake,
    take: ClipTake,
    clipLengthSec: number,
    bpm: number,
    isItemDefault: boolean,
    outputPlaybackRate: number,
    itemGain: number,
    paths: PathOps,
): boolean {
    const rate = clamp(outputPlaybackRate, f32(0.01), f32(100.0));
    dest.name = take.name;
    dest.vol_pan = isItemDefault ? [itemGain, 0.0, take.gain, -1.0] : [0.0, take.gain, -1.0];
    dest.play_rate = [rate, 1.0, 0.0, -1.0, 0.0, 0.0025];
    dest.chan_mode = normalizeChannelModeRaw(take.channel_mode);

    const hasMidi =
        (take.midi_take !== null && take.midi_take.notes.length > 0) ||
        (take.midi_note_data !== null && take.midi_note_data.length > 0);
    if (hasMidi) {
        dest.s_offs = 0.0;
        dest.source = midiSource(take, bpm);
        return true;
    }

    const sourcePath = rustTrim(take.source_path ?? "");
    if (sourcePath === "") return false;

    let mediaDur: number | null = null;
    if (
        take.duration_sec !== null &&
        Number.isFinite(take.duration_sec) &&
        take.duration_sec > 1e-9
    )
        mediaDur = take.duration_sec;
    else if (
        take.duration_frames !== null &&
        take.source_sample_rate !== null &&
        take.source_sample_rate > 0 &&
        take.duration_frames > 0
    )
        mediaDur = take.duration_frames / take.source_sample_rate;

    if (take.reversed && take.loop_enabled && mediaDur !== null) {
        const d = mediaDur;
        const anchor = remEuclid(fmin(take.source_end_sec, d), d);
        dest.s_offs = remEuclid(d - anchor, d);
        dest.source = audioSource(
            take,
            [SECTION_MODE_WHOLE_SOURCE | SECTION_MODE_REVERSED, 0.0, anchor],
            paths,
        );
        return true;
    }

    const [start, end] = sourceBounds(take, clipLengthSec);
    const span = fmax(end - start, 0.0);
    if (take.reversed) {
        let section: [number, number, number];
        if (mediaDur !== null && end <= mediaDur + 1e-9) {
            section = [SECTION_MODE_WHOLE_SOURCE | SECTION_MODE_REVERSED, 0.0, span];
            dest.s_offs = fmax(mediaDur - end, 0.0);
        } else {
            section = [SECTION_MODE_REVERSED, start, span];
            dest.s_offs = 0.0;
        }
        dest.source = audioSource(take, section, paths);
    } else {
        dest.s_offs = start;
        dest.source = audioSource(take, null, paths);
    }
    return true;
}

/** `build_item`: one clip as a REAPER item (null when no take can be exported). */
function buildItem(
    clip: Clip,
    bpm: number,
    curves: ClipExportCurves,
    qnAt: (sec: number) => number,
    paths: PathOps,
): ReaperItem | null {
    const working = structuredClone(clip);
    normalizeTakes(working);
    if (working.takes.length === 0) return null;
    const activeIdx = Math.min(activeTakeIndex(working), working.takes.length - 1);

    const item = newReaperItem();
    item.position = fmax(working.start_sec, 0.0);
    item.length = fmax(working.length_sec, 0.001);
    item.position_qn = qnAt(item.position);
    item.length_qn = qnAt(item.position + item.length) - item.position_qn;
    item.snap_offs = fmax(working.snap_offset_sec, 0.0);
    item.is_loop = working.takes[activeIdx].loop_enabled;
    item.all_takes = false;
    item.fade_in = fadeValues(
        working.fade_in_shape,
        working.fade_in_dir,
        working.fade_in_sec,
        working.auto_fade_in_sec,
    );
    item.fade_out = fadeValues(
        working.fade_out_shape,
        working.fade_out_dir,
        working.fade_out_sec,
        working.auto_fade_out_sec,
    );
    item.mute = [working.muted ? 1 : 0, 0];
    item.selected = false;

    const active = structuredClone(working.takes[activeIdx]);
    const clipRate =
        Number.isFinite(working.clip_playback_rate) && working.clip_playback_rate > 1e-6
            ? working.clip_playback_rate
            : 1.0;
    const combinedRate = f32(clipRate * active.playback_rate);
    if (
        !fillReaperTake(
            item.default_take,
            active,
            working.length_sec,
            bpm,
            true,
            combinedRate,
            working.clip_gain,
            paths,
        )
    )
        return null;

    if (active.midi_note_data === null && active.midi_take === null) {
        const env = buildTakePitchEnvelope(curves, item.length, combinedRate);
        if (env !== null) item.default_take.envelopes.push(env);
    }

    working.takes.forEach((take, idx) => {
        if (idx === activeIdx) return;
        const dest = newReaperTake();
        if (
            fillReaperTake(
                dest,
                take,
                working.length_sec,
                bpm,
                false,
                f32(clipRate * take.playback_rate),
                working.clip_gain,
                paths,
            )
        ) {
            dest.selected = false;
            item.takes.push(dest);
        }
    });
    return item;
}

/** `effective_track_volume`: the fader gains of the track and its parents, multiplied (f32). */
export function effectiveTrackVolume(tl: TimelineState, trackId: string): number {
    let gain = 1.0;
    let cur: string | null = trackId;
    let safety = 0;
    while (cur !== null) {
        const id: string = cur;
        const node = tl.tracks.find((t) => t.id === id);
        if (node === undefined) break;
        gain = f32(gain * clampGain(node.volume));
        cur = node.parent_id;
        safety++;
        if (safety > 256) break;
    }
    return gain;
}

/**
 * `build_reaper_clipboard`: REAPERMedia item data for `clipIds` (duplicates once each, order
 * of first appearance), grouped by track in display order with TRACKSKIP offsets.
 */
export function buildReaperClipboard(
    tl: TimelineState,
    clipIds: readonly string[],
    curvesByClip: ReadonlyMap<string, ClipExportCurves>,
    paths: PathOps,
): Result<ReaperExportResult> {
    const unique = [...new Set(clipIds)];
    const itemsByTrack = new Map<number, ReaperItem[]>();
    const clipsByTrack = new Map<number, [Clip, ClipExportCurves][]>();
    let skipped = 0;
    const empty = emptyClipExportCurves();
    const converter = TempoTickConverter.forTimeline(tl, tl.bpm);
    const qnAt = (sec: number) => converter.secToQn(sec);

    for (const clipId of unique) {
        const clip = tl.clips.find((c) => c.id === clipId);
        if (clip === undefined) {
            skipped++;
            continue;
        }
        const trackIndex = tl.tracks.findIndex((t) => t.id === clip.track_id);
        if (trackIndex < 0) {
            skipped++;
            continue;
        }
        const curves = curvesByClip.get(clipId) ?? empty;
        const item = buildItem(clip, tl.bpm, curves, qnAt, paths);
        if (item === null) {
            skipped++;
            continue;
        }
        if (!itemsByTrack.has(trackIndex)) itemsByTrack.set(trackIndex, []);
        itemsByTrack.get(trackIndex)!.push(item);
        if (!clipsByTrack.has(trackIndex)) clipsByTrack.set(trackIndex, []);
        clipsByTrack.get(trackIndex)!.push([clip, curves]);
    }

    if (itemsByTrack.size === 0) return { ok: false, error: REAPER_EXPORT_NO_SUPPORTED_CLIPS };

    const trackIndices = [...itemsByTrack.keys()].sort((a, b) => a - b);
    const first = trackIndices[0];
    const data = newReaperData();
    data.is_track_data = false;
    trackIndices.forEach((trackIndex, offset) => {
        const track = newReaperTrack();
        track.items = itemsByTrack.get(trackIndex) ?? [];
        track.items.sort((a, b) => partialCmp(a.position, b.position));
        const pairs = clipsByTrack.get(trackIndex);
        if (pairs !== undefined) {
            const t = tl.tracks[trackIndex];
            const volume = t === undefined ? 1.0 : effectiveTrackVolume(tl, t.id);
            track.envelopes = buildTrackEnvsegEnvelopes(pairs, volume, tl);
        }
        data.tracks.push(track);
        data.track_offsets.push(Math.max(trackIndex - first, 0));
        if (offset === 0) data.track_offsets[0] = 0;
    });

    const exported = data.tracks.reduce((acc, t) => acc + t.items.length, 0);
    return {
        ok: true,
        value: {
            bytes: serializeReaperClipboard(data, false),
            exported_clip_count: exported,
            skipped_clip_count: skipped,
            track_count: data.tracks.length,
        },
    };
}

/**
 * The app's copy path (`timeline_clipboard::build_reaper_clipboard`): curve views for every
 * listed clip that exists, then the clipboard bytes. `fill` is the configured unvoiced fill.
 */
export function exportClipsToReaper(
    tl: TimelineState,
    clipIds: readonly string[],
    fill: UnvoicedFill,
    paths: PathOps,
): Result<ReaperExportResult> {
    const curves = new Map<string, ClipExportCurves>();
    for (const id of clipIds) {
        const clip = tl.clips.find((c) => c.id === id);
        if (clip !== undefined) curves.set(clip.id, buildClipExportCurves(tl, clip, fill));
    }
    return buildReaperClipboard(tl, clipIds, curves, paths);
}
