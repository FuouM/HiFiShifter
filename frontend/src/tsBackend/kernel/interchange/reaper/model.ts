/**
 * RPP intermediate data model (port of `interchange/reaper/parser/model.rs`): projects, tracks,
 * items, takes, sources, envelopes, tempo envelopes and stretch markers, plus the take-envelope
 * `u` domain conversion. Field names follow the Rust struct fields.
 *
 * `ReaperMidiEvent.tick_offset` is a `number`: offsets above 2^53 ticks (never written by REAPER)
 * lose precision, where Rust keeps the full `u64`.
 */

import { fmax, fmin, partialCmp } from "../../numeric.ts";
import { roundHalfAway } from "../rustText.ts";

export interface ReaperData {
    tracks: ReaperTrack[];
    is_track_data: boolean;
    tempo_envelope: ReaperTempoEnvelope | null;
    /** Project BPM and time signature (parsed from the TEMPO line). */
    tempo: ReaperTempo | null;
    /**
     * Track offset of each track relative to the first track (accumulated from TRACKSKIP).
     * Same length as tracks; tracks[0] is always 0.
     */
    track_offsets: number[];
}

export interface ReaperTempo {
    bpm: number;
    /** Time signature numerator. */
    beats_per_bar: number;
    /** Base note (4 = quarter note, 8 = eighth note, ...). */
    beat_note: number;
}

export interface ReaperTrack {
    items: ReaperItem[];
    name: string;
    /** [vol, pan, ...] */
    vol_pan: number[];
    /** [mute, solo, ...] */
    mute_solo: number[];
    iphase: boolean;
    envelopes: ReaperEnvelope[];
    /** ISBUS parameters: [type, delta]; delta is the depth change of the next track. */
    isbus: number[];
}

export interface ReaperItem {
    position: number;
    snap_offs: number;
    length: number;
    is_loop: boolean;
    /** Whether the ITEM block writes a `LOOP n` line (missing: the importer uses the setting). */
    has_loop_token: boolean;
    all_takes: boolean;
    fade_in: number[];
    fade_out: number[];
    mute: number[];
    selected: boolean;
    takes: ReaperTake[];
    /** The implicit first take; ITEM-level envelope blocks belong to it. */
    default_take: ReaperTake;
    stretch_markers: ReaperStretchMarker[];
    group_id: number | null;
    /** Dual time base QN values (`POSITION <sec> <qn>` / `LENGTH <sec> <qn>`). */
    position_qn: number | null;
    length_qn: number | null;
}

export interface ReaperTake {
    selected: boolean;
    name: string;
    /** [vol, pan, gainTrim, ...] */
    vol_pan: number[];
    fade_in: number[];
    fade_out: number[];
    s_offs: number;
    /** [rate, preserve, pitch, method, ...] */
    play_rate: number[];
    chan_mode: number;
    source: ReaperSource | null;
    /** Envelopes of this take (ITEM-level blocks belong to the default take). */
    envelopes: ReaperEnvelope[];
}

export interface ReaperSource {
    source_type: string;
    file_path: string;
    /** `MODE` of a SECTION source: bit 0 = section bounds invalid, bit 1 = reverse. */
    section_mode: number;
    section_start_sec: number | null;
    section_length_sec: number | null;
    /** The path joined to the project folder, when that file exists (`update_full_path`). */
    file_path_full: string | null;
    /** MIDI source data (only when source_type is "MIDI"). */
    midi_source: ReaperMidiSourceData | null;
}

export interface ReaperMidiEvent {
    tick_offset: number;
    status: number;
    data1: number;
    data2: number;
}

export interface ReaperIgnTempo {
    /** true = use its own BPM instead of the project BPM */
    ignore_project: boolean;
    tempo: number;
    beats: number;
    beat_note: number;
}

export interface ReaperMidiSourceData {
    ticks_per_qn: number;
    events: ReaperMidiEvent[];
    igntempo: ReaperIgnTempo | null;
}

export interface ReaperStretchMarker {
    offset: number;
    position: number;
    velocity_change: number;
}

export interface ReaperStretchSegment {
    /** Segment start, take media time (item time x take play rate, item start is 0). */
    offset_start: number;
    offset_end: number;
    /** Source media position at the segment start (original media coordinates). */
    src_start: number;
    src_end: number;
    velocity_start: number;
    velocity_end: number;
}

export interface ReaperEnvelope {
    env_type: string;
    act: number[];
    seg_range: number[] | null;
    points: number[][];
    /** `DEFSHAPE <shape> <pitchEnvRange> <snap>` as parsed. */
    def_shape: number[] | null;
}

export interface ReaperTempoEnvelopePoint {
    /** Position (seconds, time anchored). */
    position_sec: number;
    bpm: number;
    /** 1 = step (square), 0 = linear ramp to the next point. */
    shape: number;
    numerator: number | null;
    denominator: number | null;
}

export interface ReaperTempoEnvelope {
    points: ReaperTempoEnvelopePoint[];
}

// ── defaults ─────────────────────────────────────────────────────────────────────────────

export function newReaperData(): ReaperData {
    return {
        tracks: [],
        is_track_data: false,
        tempo_envelope: null,
        tempo: null,
        track_offsets: [],
    };
}

export function newReaperTrack(): ReaperTrack {
    return {
        items: [],
        name: "",
        vol_pan: [1.0, 0.0, -1.0, -1.0, 1.0],
        mute_solo: [0, 0, 0],
        iphase: false,
        envelopes: [],
        isbus: [0, 0],
    };
}

export function newReaperTake(): ReaperTake {
    return {
        selected: false,
        name: "",
        vol_pan: [1.0, 0.0, 1.0, -1.0],
        fade_in: Array<number>(7).fill(0),
        fade_out: Array<number>(7).fill(0),
        s_offs: 0,
        play_rate: [1.0, 1.0, 0.0, -1.0, 0.0, 0.0025],
        chan_mode: 0,
        source: null,
        envelopes: [],
    };
}

export function newReaperItem(): ReaperItem {
    return {
        position: 0,
        snap_offs: 0,
        length: 0,
        is_loop: false,
        has_loop_token: false,
        all_takes: false,
        fade_in: Array<number>(7).fill(0),
        fade_out: Array<number>(7).fill(0),
        mute: [0, 0],
        selected: false,
        takes: [],
        default_take: newReaperTake(),
        stretch_markers: [],
        group_id: null,
        position_qn: null,
        length_qn: null,
    };
}

export function newReaperSource(): ReaperSource {
    return {
        source_type: "",
        file_path: "",
        section_mode: 0,
        section_start_sec: null,
        section_length_sec: null,
        file_path_full: null,
        midi_source: null,
    };
}

export function newReaperEnvelope(): ReaperEnvelope {
    return { env_type: "", act: [1, -1], seg_range: null, points: [], def_shape: null };
}

// ── items ────────────────────────────────────────────────────────────────────────────────

/**
 * `ReaperItem::active_take`: the default take when there is no explicit take; otherwise the
 * selected one first, else the default take if it has a source, else the first explicit take
 * with a source, else the first explicit take.
 */
export function activeTake(item: ReaperItem): ReaperTake {
    const selected = item.takes.find((t) => t.selected);
    if (selected !== undefined) return selected;
    if (item.default_take.source !== null) return item.default_take;
    return item.takes.find((t) => t.source !== null) ?? item.takes[0] ?? item.default_take;
}

export function activeTakeEnvelopes(item: ReaperItem): ReaperEnvelope[] {
    return activeTake(item).envelopes;
}

export function segmentOffsetLength(s: ReaperStretchSegment): number {
    return s.offset_end - s.offset_start;
}

export function segmentVelocityAverage(s: ReaperStretchSegment): number {
    return (s.velocity_start + s.velocity_end) / 2.0;
}

/**
 * `stretch_segments_full_cover`: expands REAPER stretch markers into segment source mappings
 * covering the whole item window. Empty when there are no markers, the item length is not
 * positive, or a reversed take lacks the media duration.
 */
export function stretchSegmentsFullCover(
    markers: readonly ReaperStretchMarker[],
    sOffs: number,
    playRate: number,
    itemLength: number,
    mediaLengthSec: number | null,
    reversed: boolean,
): ReaperStretchSegment[] {
    if (markers.length === 0) return [];
    const uEnd = itemLength * playRate;
    if (!Number.isFinite(uEnd) || uEnd <= 1e-9) return [];

    let mediaLen: number | null = null;
    if (reversed) {
        if (mediaLengthSec !== null && Number.isFinite(mediaLengthSec) && mediaLengthSec > 0)
            mediaLen = mediaLengthSec;
        else return [];
    }

    const ordered = [...markers].sort((a, b) => partialCmp(a.offset, b.offset));
    const anchors: Array<[number, number, number]> = [];
    for (const marker of ordered) {
        if (!Number.isFinite(marker.offset) || !Number.isFinite(marker.position)) continue;
        const last = anchors[anchors.length - 1];
        if (last !== undefined && Math.abs(last[0] - marker.offset) <= 1e-9) continue;
        anchors.push([marker.offset, marker.position, marker.velocity_change]);
    }
    if (anchors.length === 0) return [];

    // Implicit anchor at the item start, only when the first marker is after it.
    if (anchors[0][0] > 1e-9) anchors.unshift([0.0, sOffs, 0.0]);

    const emit = (
        offsetStart: number,
        offsetEnd: number,
        sLo: number,
        sHi: number,
        velocityStart: number,
        velocityEnd: number,
    ): ReaperStretchSegment => {
        if (!reversed)
            return {
                offset_start: offsetStart,
                offset_end: offsetEnd,
                src_start: sLo,
                src_end: sHi,
                velocity_start: velocityStart,
                velocity_end: velocityEnd,
            };
        const len = mediaLen ?? 0;
        return {
            offset_start: offsetStart,
            offset_end: offsetEnd,
            src_start: len - sHi,
            src_end: len - sLo,
            velocity_start: velocityStart,
            velocity_end: velocityEnd,
        };
    };

    const segments: ReaperStretchSegment[] = [];
    for (let i = 0; i + 1 < anchors.length; i++) {
        const [uA, sA, vcA] = anchors[i];
        const [uB, sB] = anchors[i + 1];
        const du = uB - uA;
        if (du <= 1e-9) continue;
        const lo = fmax(uA, 0.0);
        const hi = fmin(uB, uEnd);
        if (hi - lo <= 1e-9) continue;
        const rate = (sB - sA) / du;
        if (!Number.isFinite(rate)) continue;
        const sLo = sA + rate * (lo - uA);
        const sHi = sA + rate * (hi - uA);
        segments.push(emit(lo, hi, sLo, sHi, rate * (1.0 - vcA), rate * (1.0 + vcA)));
    }

    // After the last anchor and before the window end: base rate (slope 1) extrapolation.
    const last = anchors[anchors.length - 1];
    if (uEnd - last[0] > 1e-9) {
        const lo = fmax(last[0], 0.0);
        const sLo = last[1] + (lo - last[0]);
        const sHi = last[1] + (uEnd - last[0]);
        segments.push(emit(lo, uEnd, sLo, sHi, 1.0, 1.0));
    }
    return segments;
}

// ── tempo envelope time signatures ───────────────────────────────────────────────────────

const DENOM_BASES: ReadonlyArray<[number, number]> = [
    [8388, 128],
    [4194, 64],
    [2097, 32],
    [1048, 16],
    [524, 8],
    [262, 4],
    [131, 2],
    [65, 1],
];
const NUM_BASES: ReadonlyMap<number, number> = new Map([
    [8388, 609],
    [4194, 305],
    [2097, 153],
    [1048, 577],
    [524, 289],
    [262, 145],
    [131, 73],
    [65, 537],
]);

/**
 * The time signature packed in the 4th value (slowcurv) of a TEMPOENVEX `PT` line:
 * `denom_base * 1000 + (num_base + num - 1)`. Only denominators 1..32 are accepted.
 */
export function parseTempoEnvTimeSignature(slowCurv: number): [number, number] | null {
    const value = roundHalfAway(slowCurv);
    if (!(value > 0)) return null;
    for (const [denomBase, denominator] of DENOM_BASES) {
        if (value >= denomBase * 1000 && value < (denomBase + 1) * 1000) {
            const numPart = value - denomBase * 1000;
            const numBase = NUM_BASES.get(denomBase) ?? 0;
            const numerator = fmin(fmax(numPart - numBase + 1, 1), 32);
            if ([1, 2, 4, 8, 16, 32].includes(denominator)) return [numerator, denominator];
        }
    }
    return null;
}

// ── take envelope u domain ───────────────────────────────────────────────────────────────

/** Take playback time u (x rate) to item-relative timeline seconds. */
export function takeEnvUToItemTime(u: number, takeRate: number): number {
    return u / fmax(takeRate, 1e-6);
}

/** Item-relative timeline seconds to take playback time u. */
export function itemTimeToTakeEnvU(itemTime: number, takeRate: number): number {
    return itemTime * fmax(takeRate, 0.0);
}
