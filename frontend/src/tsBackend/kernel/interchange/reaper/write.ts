/**
 * RPP text writer (port of `interchange/reaper/parser/write.rs`): REAPERMedia clipboard bytes,
 * one NUL-terminated line per token.
 */

import { formatFixed } from "../../numeric.ts";
import { utf8Bytes } from "../rustText.ts";
import type { ReaperData, ReaperEnvelope, ReaperItem, ReaperSource, ReaperTake } from "./model.ts";

class ByteOut {
    private chunks: Uint8Array[] = [];
    private size = 0;

    token(text: string): void {
        const bytes = utf8Bytes(text);
        this.chunks.push(bytes, NUL);
        this.size += bytes.length + 1;
    }

    bytes(): Uint8Array {
        const out = new Uint8Array(this.size);
        let at = 0;
        for (const chunk of this.chunks) {
            out.set(chunk, at);
            at += chunk.length;
        }
        return out;
    }
}

const NUL = new Uint8Array([0]);

/** `{:.12}` with trailing zeros (and a bare point) removed; non-finite and zero write "0". */
export function formatReaperF64(value: number): string {
    if (!Number.isFinite(value) || value === 0) return "0";
    let text = formatFixed(value, 12);
    if (text.includes(".")) text = text.replace(/0+$/, "");
    if (text.endsWith(".")) text = text.slice(0, -1);
    return text;
}

/** Double quotes become single quotes: REAPERMedia has no reliable escape for them. */
function quoteReaperString(value: string): string {
    return `"${value.replaceAll('"', "'")}"`;
}

function pushArray(out: ByteOut, key: string, values: readonly number[]): void {
    if (values.length === 0) return;
    out.token(`${key} ${values.map(formatReaperF64).join(" ")}`);
}

function pushIntArray(out: ByteOut, key: string, values: readonly number[]): void {
    if (values.length === 0) return;
    out.token(`${key} ${values.map(String).join(" ")}`);
}

const hex2 = (v: number) => v.toString(16).toUpperCase().padStart(2, "0");

function pushSource(out: ByteOut, source: ReaperSource): void {
    const sourceType = source.source_type.toUpperCase();
    if (sourceType === "SECTION") {
        out.token("<SOURCE SECTION");
        if (source.section_length_sec !== null)
            out.token(`LENGTH ${formatReaperF64(source.section_length_sec)}`);
        out.token(`MODE ${source.section_mode}`);
        if (source.section_start_sec !== null)
            out.token(`STARTPOS ${formatReaperF64(source.section_start_sec)}`);
        out.token("OVERLAP 0.01");
        pushSource(out, {
            ...source,
            source_type: "WAVE",
            section_mode: 0,
            section_start_sec: null,
            section_length_sec: null,
            midi_source: null,
        });
        out.token(">");
        return;
    }
    if (sourceType === "MIDI") {
        out.token("<SOURCE MIDI");
        const ppq =
            source.midi_source === null ? 960 : Math.max(source.midi_source.ticks_per_qn, 1);
        out.token(`HASDATA 1 ${ppq} QN`);
        out.token("CCINTERP 32");
        const ign = source.midi_source?.igntempo ?? null;
        if (ign !== null)
            out.token(
                `IGNTEMPO ${ign.ignore_project ? 1 : 0} ${formatReaperF64(ign.tempo)} ${ign.beats} ${ign.beat_note}`,
            );
        else out.token("IGNTEMPO 0 120 4 4");
        for (const e of source.midi_source?.events ?? [])
            out.token(`E ${e.tick_offset} ${hex2(e.status)} ${hex2(e.data1)} ${hex2(e.data2)}`);
        out.token(">");
        return;
    }
    out.token(`<SOURCE ${sourceType === "" ? "WAVE" : sourceType}`);
    out.token(`FILE ${quoteReaperString(source.file_path)}`);
    out.token(">");
}

function envelopePlain(out: ByteOut, env: ReaperEnvelope): void {
    out.token(`<${env.env_type}`);
    if (env.act.length > 0) pushIntArray(out, "ACT", env.act);
    out.token("VIS 1 1 1");
    out.token("LANEHEIGHT 0 0");
    out.token("ARM 0");
    if (env.def_shape !== null) pushArray(out, "DEFSHAPE", env.def_shape);
    else out.token("DEFSHAPE 0 -1 -1");
    for (const point of env.points) pushArray(out, "PT", point);
    out.token(">");
}

function envelopeClipboardSegment(out: ByteOut, env: ReaperEnvelope): void {
    out.token(`<ENVSEG ${env.env_type}`);
    if (env.seg_range !== null) pushArray(out, "SEG_RANGE", env.seg_range);
    for (const point of env.points) pushArray(out, "PT", point);
    out.token(">");
}

/**
 * `push_reaper_envelope_plain`: a single time base envelope block (`<TYPE>` + ACT / VIS /
 * LANEHEIGHT / ARM / DEFSHAPE header + PT), as bytes.
 */
export function reaperEnvelopePlainBytes(env: ReaperEnvelope): Uint8Array {
    const out = new ByteOut();
    envelopePlain(out, env);
    return out.bytes();
}

/** `push_reaper_envelope_clipboard_segment`: `<ENVSEG <TYPE>` + SEG_RANGE + PT, as bytes. */
export function reaperEnvelopeClipboardSegmentBytes(env: ReaperEnvelope): Uint8Array {
    const out = new ByteOut();
    envelopeClipboardSegment(out, env);
    return out.bytes();
}

function pushTake(out: ByteOut, take: ReaperTake, isItemDefault: boolean): void {
    if (!isItemDefault) out.token(take.selected ? "TAKE SEL" : "TAKE");
    out.token(`NAME ${quoteReaperString(take.name)}`);
    pushArray(out, isItemDefault ? "VOLPAN" : "TAKEVOLPAN", take.vol_pan);
    if (!isItemDefault) {
        pushArray(out, "FADEIN", take.fade_in);
        pushArray(out, "FADEOUT", take.fade_out);
    }
    out.token(`SOFFS ${formatReaperF64(take.s_offs)}`);
    pushArray(out, "PLAYRATE", take.play_rate);
    out.token(`CHANMODE ${take.chan_mode}`);
    if (take.source !== null) pushSource(out, take.source);
    // Take envelopes follow SOURCE (REAPER canonical block order).
    for (const envelope of take.envelopes) envelopePlain(out, envelope);
}

function pushItem(out: ByteOut, item: ReaperItem): void {
    out.token("<ITEM");
    out.token(
        item.position_qn === null
            ? `POSITION ${formatReaperF64(item.position)}`
            : `POSITION ${formatReaperF64(item.position)} ${formatReaperF64(item.position_qn)}`,
    );
    out.token(`SNAPOFFS ${formatReaperF64(item.snap_offs)}`);
    out.token(
        item.length_qn === null
            ? `LENGTH ${formatReaperF64(item.length)}`
            : `LENGTH ${formatReaperF64(item.length)} ${formatReaperF64(item.length_qn)}`,
    );
    out.token(`LOOP ${item.is_loop ? 1 : 0}`);
    out.token(`ALLTAKES ${item.all_takes ? 1 : 0}`);
    pushArray(out, "FADEIN", item.fade_in);
    pushArray(out, "FADEOUT", item.fade_out);
    pushIntArray(out, "MUTE", item.mute);
    out.token(`SEL ${item.selected ? 1 : 0}`);
    pushTake(out, item.default_take, true);
    for (const take of item.takes) pushTake(out, take, false);
    out.token(">");
}

/**
 * `serialize_reaper_clipboard`: REAPERMedia clipboard bytes. `asTrackData = false` writes
 * ITEM + TRACKSKIP blocks (track envelopes as ENVSEG segments); `true` writes `<TRACK>` blocks.
 */
export function serializeReaperClipboard(data: ReaperData, asTrackData: boolean): Uint8Array {
    const out = new ByteOut();
    const offsets =
        data.track_offsets.length === data.tracks.length
            ? data.track_offsets
            : data.tracks.map((_, i) => i);
    data.tracks.forEach((track, index) => {
        if (asTrackData) {
            out.token("<TRACK");
            out.token(`NAME ${quoteReaperString(track.name)}`);
            pushArray(out, "VOLPAN", track.vol_pan);
            pushIntArray(out, "MUTESOLO", track.mute_solo);
            out.token(`IPHASE ${track.iphase ? 1 : 0}`);
        }
        for (const item of track.items) pushItem(out, item);
        for (const envelope of track.envelopes) {
            if (asTrackData) envelopePlain(out, envelope);
            else envelopeClipboardSegment(out, envelope);
        }
        if (asTrackData) {
            out.token(">");
        } else {
            const current = offsets[index] ?? 0;
            const next = offsets[index + 1] ?? current + 1;
            const skip = Math.max(next - current, 0, 1);
            out.token(`TRACKSKIP ${skip} 1`);
        }
    });
    return out.bytes();
}
