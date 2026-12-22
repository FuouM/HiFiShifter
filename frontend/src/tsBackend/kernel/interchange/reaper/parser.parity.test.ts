/**
 * REAPER parser and writer parity with the kernel (stage E1):
 * `tests/fixtures/ts-port/reaper-parser.json` holds, for each input (synthetic edge cases and a
 * real REAPER 7.81 project), the parsed model, the take / fade / stretch helpers, the
 * REAPERMedia bytes `serialize_reaper_clipboard` writes in both modes and the parse of those
 * bytes (pinned by `tests/ts_port_reaper_parser.rs`). The TS port must give the same values.
 */
import { describe, expect, it } from "vitest";

import realRpp from "../../../../../../backend/hifishifter-plugin/tests/fixtures/gui-keyboard-edited.RPP?raw";
import fixtureText from "../../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/reaper-parser.json?raw";
import { blake3Hex } from "../../blake3.ts";
import { utf8Bytes, utf8Lossy } from "../rustText.ts";
import {
    activeTake,
    activeTakeEnvelopes,
    itemTimeToTakeEnvU,
    segmentOffsetLength,
    segmentVelocityAverage,
    stretchSegmentsFullCover,
    type ReaperData,
    type ReaperEnvelope,
    type ReaperItem,
    type ReaperSource,
    type ReaperTake,
    type ReaperTrack,
} from "./model.ts";
import {
    parseClipboardBytes,
    reaperFadeAutoLengthSec,
    reaperFadeEffectiveLengthSec,
    reaperFadeIsAuto,
    reaperFadeManualLengthSec,
    reaperFadeShapeDir,
} from "./parser.ts";
import { serializeReaperClipboard } from "./write.ts";

interface Case {
    name: string;
    input: { hex?: string; file?: string };
    parsed: Record<string, unknown>;
}

const fixture = JSON.parse(fixtureText) as { cases: Case[] };

function fromHex(hex: string): Uint8Array {
    const out = new Uint8Array(hex.length / 2);
    for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(2 * i, 2 * i + 2), 16);
    return out;
}

const sourceValue = (src: ReaperSource) => ({
    source_type: src.source_type,
    file_path: src.file_path,
    resolved_path: src.file_path_full ?? src.file_path,
    section_mode: src.section_mode,
    section_start_sec: src.section_start_sec,
    section_length_sec: src.section_length_sec,
    midi_source:
        src.midi_source === null
            ? null
            : {
                  ticks_per_qn: src.midi_source.ticks_per_qn,
                  events: src.midi_source.events.map((e) => [
                      e.tick_offset,
                      e.status,
                      e.data1,
                      e.data2,
                  ]),
                  igntempo:
                      src.midi_source.igntempo === null
                          ? null
                          : {
                                ignore_project: src.midi_source.igntempo.ignore_project,
                                tempo: src.midi_source.igntempo.tempo,
                                beats: src.midi_source.igntempo.beats,
                                beat_note: src.midi_source.igntempo.beat_note,
                            },
              },
});

const envelopeValue = (env: ReaperEnvelope) => ({
    env_type: env.env_type,
    act: env.act,
    seg_range: env.seg_range,
    points: env.points,
    def_shape: env.def_shape,
});

function fadeValue(values: number[]) {
    const [shape, dir] = reaperFadeShapeDir(values);
    return {
        values,
        is_auto: reaperFadeIsAuto(values),
        manual: reaperFadeManualLengthSec(values),
        auto: reaperFadeAutoLengthSec(values),
        effective: reaperFadeEffectiveLengthSec(values),
        shape,
        dir,
    };
}

const takeValue = (take: ReaperTake) => ({
    selected: take.selected,
    name: take.name,
    vol_pan: take.vol_pan,
    fade_in: fadeValue(take.fade_in),
    fade_out: fadeValue(take.fade_out),
    s_offs: take.s_offs,
    play_rate: take.play_rate,
    chan_mode: take.chan_mode,
    source: take.source === null ? null : sourceValue(take.source),
    envelopes: take.envelopes.map(envelopeValue),
});

function segments(item: ReaperItem, reversed: boolean) {
    const take = activeTake(item);
    const rate = take.play_rate[0] ?? 1.0;
    return stretchSegmentsFullCover(
        item.stretch_markers,
        take.s_offs,
        rate,
        item.length,
        20.0,
        reversed,
    ).map((s) => [
        s.offset_start,
        s.offset_end,
        s.src_start,
        s.src_end,
        s.velocity_start,
        s.velocity_end,
        segmentOffsetLength(s),
        segmentVelocityAverage(s),
    ]);
}

function itemValue(item: ReaperItem) {
    const active = activeTake(item);
    const rate = active.play_rate[0] ?? 1.0;
    return {
        position: item.position,
        snap_offs: item.snap_offs,
        length: item.length,
        is_loop: item.is_loop,
        has_loop_token: item.has_loop_token,
        all_takes: item.all_takes,
        fade_in: fadeValue(item.fade_in),
        fade_out: fadeValue(item.fade_out),
        mute: item.mute,
        selected: item.selected,
        takes: item.takes.map(takeValue),
        default_take: takeValue(item.default_take),
        stretch_markers: item.stretch_markers.map((m) => [m.offset, m.position, m.velocity_change]),
        group_id: item.group_id,
        position_qn: item.position_qn,
        length_qn: item.length_qn,
        active_take: active === item.default_take ? "default" : item.takes.indexOf(active),
        active_take_envelopes: activeTakeEnvelopes(item).length,
        segments: segments(item, false),
        segments_reversed: segments(item, true),
        env_u: [0.0, 1.0, 2.5].map((t) => itemTimeToTakeEnvU(t, rate)),
    };
}

const trackValue = (track: ReaperTrack) => ({
    name: track.name,
    vol_pan: track.vol_pan,
    mute_solo: track.mute_solo,
    iphase: track.iphase,
    isbus: track.isbus,
    items: track.items.map(itemValue),
    envelopes: track.envelopes.map(envelopeValue),
});

const dataValue = (data: ReaperData) => ({
    tracks: data.tracks.map(trackValue),
    is_track_data: data.is_track_data,
    tempo_envelope:
        data.tempo_envelope?.points.map((p) => [
            p.position_sec,
            p.bpm,
            p.shape,
            p.numerator,
            p.denominator,
        ]) ?? null,
    tempo:
        data.tempo === null
            ? null
            : [data.tempo.bpm, data.tempo.beats_per_bar, data.tempo.beat_note],
    track_offsets: data.track_offsets,
});

const mediaText = (bytes: Uint8Array) => utf8Lossy(bytes).replaceAll("\0", "\n");

function parsedValue(bytes: Uint8Array): Record<string, unknown> {
    const parsed = parseClipboardBytes(bytes);
    if (!parsed.ok) return { error: parsed.error };
    const asItems = serializeReaperClipboard(parsed.value, false);
    const asTracks = serializeReaperClipboard(parsed.value, true);
    const reparsed = parseClipboardBytes(asItems);
    return {
        data: dataValue(parsed.value),
        items_text: mediaText(asItems),
        items_blake3: blake3Hex(asItems),
        tracks_text: mediaText(asTracks),
        tracks_blake3: blake3Hex(asTracks),
        reparsed: reparsed.ok ? dataValue(reparsed.value) : { error: reparsed.error },
    };
}

describe("REAPER parser parity with the kernel", () => {
    it.each(fixture.cases.map((c) => [c.name, c] as const))("%s", (_name, c) => {
        const bytes = c.input.hex !== undefined ? fromHex(c.input.hex) : utf8Bytes(realRpp);
        // JSON round trip: the fixture has no `undefined`, and -0 / 0 stay apart in `toEqual`.
        expect(parsedValue(bytes)).toEqual(c.parsed);
    });
});
