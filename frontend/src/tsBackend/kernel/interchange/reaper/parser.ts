/**
 * REAPER RPP text parser (port of `interchange/reaper/parser.rs`): project files and clipboard
 * data into the intermediate model of `model.ts`. Design notes:
 * docs/backend/hifishifter-kernel/interchange/reaper/parser.md
 */

import { fmax } from "../../numeric.ts";
import type { Result } from "../../takes.ts";
import { type HostFs, type PathOps, readWholeFile } from "../../host.ts";
import {
    parseF64,
    parseHexU8,
    parseI32,
    parseU32,
    parseU64,
    roundHalfAway,
    rustTrim,
    splitWhitespace,
    utf8Lossy,
} from "../rustText.ts";
import {
    newReaperData,
    newReaperEnvelope,
    newReaperItem,
    newReaperSource,
    newReaperTake,
    newReaperTrack,
    parseTempoEnvTimeSignature,
    type ReaperData,
    type ReaperEnvelope,
    type ReaperIgnTempo,
    type ReaperItem,
    type ReaperMidiEvent,
    type ReaperSource,
    type ReaperStretchMarker,
    type ReaperTake,
    type ReaperTempoEnvelope,
    type ReaperTrack,
} from "./model.ts";

// ── block parser ─────────────────────────────────────────────────────────────────────────

const ENVELOPE_TYPES = [
    "ENVSEG",
    "VOLENV",
    "VOLENV2",
    "PANENV",
    "PANENV2",
    "MUTEENV",
    "MUTEENV2",
    "TEMPOENVEX",
    "PITCHENV",
];

interface Block {
    lines: string[];
    children: Block[];
}

function blockType(block: Block): string | null {
    const first = block.lines[0];
    if (first === undefined) return null;
    const trimmed = rustTrim(first);
    if (!trimmed.startsWith("<")) return null;
    const after = trimmed.slice(1);
    const m = /[ \t]/.exec(after);
    return after.slice(0, m === null ? after.length : m.index).toUpperCase();
}

/** ASCII-only case folding (`eq_ignore_ascii_case`). */
function eqIgnoreAsciiCase(a: string, b: string): boolean {
    const lower = (s: string) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());
    return a.length === b.length && lower(a) === lower(b);
}

/** Builds the nested block structure from raw text lines (the C# ReaperBlock constructor). */
function parseBlocks(lines: readonly string[]): Block {
    const stack: Block[] = [{ lines: [], children: [] }];
    const top = () => stack[stack.length - 1];
    for (const raw of lines) {
        const line = rustTrim(raw);
        if (line === "") continue;
        const directive = splitWhitespace(line)[0] ?? "";
        if (eqIgnoreAsciiCase(directive, "TRACKSKIP")) {
            top().children.push({ lines: [line], children: [] });
            continue;
        }
        const first = line[0];
        if (first === "<") {
            stack.push({ lines: [line], children: [] });
        } else if (first === ">") {
            if (stack.length > 1) {
                const finished = stack.pop()!;
                finished.lines.push(line);
                top().children.push(finished);
            }
        } else {
            top().lines.push(line);
        }
    }
    // Collect all remaining unclosed blocks.
    while (stack.length > 1) {
        const finished = stack.pop()!;
        top().children.push(finished);
    }
    return stack[0];
}

// ── text splitting ───────────────────────────────────────────────────────────────────────

/** Decodes a line leniently and skips blank lines. */
function pushLossyLine(raw: Uint8Array, lines: string[]): void {
    if (raw.length === 0) return;
    const trimmed = rustTrim(utf8Lossy(raw));
    if (trimmed !== "") lines.push(trimmed);
}

/** Reaper uses two separators: \r\n (.rpp files) and \0 (clipboard data); a lone \n too. */
function splitLines(data: Uint8Array): string[] {
    const lines: string[] = [];
    let start = 0;
    let i = 0;
    while (i < data.length) {
        if (data[i] === 0x00) {
            if (i > start) pushLossyLine(data.subarray(start, i), lines);
            start = i + 1;
        } else if (data[i] === 0x0d && i + 1 < data.length && data[i + 1] === 0x0a) {
            if (i > start) pushLossyLine(data.subarray(start, i), lines);
            start = i + 2;
            i += 1;
        } else if (data[i] === 0x0a) {
            if (i > start) pushLossyLine(data.subarray(start, i), lines);
            start = i + 1;
        }
        i += 1;
    }
    if (start < data.length) pushLossyLine(data.subarray(start), lines);
    return lines;
}

// ── token parsing helpers ────────────────────────────────────────────────────────────────

function splitTokens(line: string): string[] {
    return line.split(/[ \t]/).filter((s) => s !== "");
}

/** Non-finite values ("inf", "NaN", overflow) and unparsable tokens read as 0. */
function parseDouble(s: string): number {
    const v = parseF64(s);
    return v !== null && Number.isFinite(v) ? v : 0.0;
}

function parseInt32(s: string): number {
    return parseI32(s) ?? 0;
}

function parseBool(s: string): boolean {
    return parseInt32(s) !== 0;
}

function parseDoubleArray(tokens: readonly string[]): number[] {
    return tokens.slice(1).map(parseDouble);
}

function parseIntArray(tokens: readonly string[]): number[] {
    return tokens.slice(1).map(parseInt32);
}

function parseHexByte(s: string): number {
    return parseHexU8(s) ?? 0;
}

function u64Number(s: string): number {
    return Number(parseU64(s) ?? 0n);
}

// ── fades ────────────────────────────────────────────────────────────────────────────────

/** Whether a FADEIN/FADEOUT is an auto (crossfade) fade: third-from-last value rounds to 1. */
export function reaperFadeIsAuto(values: readonly number[]): boolean {
    if (values.length < 4) return false;
    return roundHalfAway(values[values.length - 3] ?? 0) === 1;
}

/** The manual fade length (index 1), kept while an auto crossfade is active. */
export function reaperFadeManualLengthSec(values: readonly number[]): number {
    const v = values.length >= 2 ? values[1] : (values[0] ?? 0.0);
    return fmaxZero(v);
}

/** The auto crossfade length (index 2, with the auto mark); 0 for a manual fade. */
export function reaperFadeAutoLengthSec(values: readonly number[]): number {
    return reaperFadeIsAuto(values) ? fmaxZero(values[2] ?? 0.0) : 0.0;
}

/** The auto length when the auto crossfade is active (> 0), else the manual length. */
export function reaperFadeEffectiveLengthSec(values: readonly number[]): number {
    const auto = reaperFadeAutoLengthSec(values);
    return auto > 1e-9 ? auto : reaperFadeManualLengthSec(values);
}

/** Shape id (index 0, falling back to the mirror at index 3) and curvature (index 5, ±1). */
export function reaperFadeShapeDir(values: readonly number[]): [number, number] {
    let shape = values[0] ?? 0.0;
    if (values.length >= 4 && (shape === 0.0 || !Number.isFinite(shape))) shape = values[3];
    if (!Number.isFinite(shape)) shape = 0.0;
    const dir = values[5] ?? 0.0;
    return [shape, Number.isNaN(dir) ? dir : Math.min(Math.max(dir, -1.0), 1.0)];
}

/** `f64::max(v, 0.0)`: NaN gives 0. */
function fmaxZero(v: number): number {
    return Number.isNaN(v) ? 0.0 : Math.max(v, 0.0);
}

/** A path string that may be quoted (spaces kept up to the closing quote). */
function parsePathString(tokens: readonly string[]): string {
    if (tokens.length < 2) return "";
    let result = "";
    for (let i = 1; i < tokens.length; i++) {
        if (result !== "") result += " ";
        result += tokens[i];
        if (tokens[i].endsWith('"')) break;
    }
    return rustTrim(result).replace(/^"+|"+$/g, "");
}

/** The "+"-separated stretch marker groups of an SM line. */
function parseStretchMarkers(tokens: readonly string[]): ReaperStretchMarker[] {
    const markers: ReaperStretchMarker[] = [];
    let buffer: number[] = [];
    const flush = () => {
        if (buffer.length >= 2)
            markers.push({
                offset: buffer[0],
                position: buffer[1],
                velocity_change: buffer.length > 2 ? buffer[2] : 0.0,
            });
        buffer = [];
    };
    for (let i = 1; i < tokens.length; i++) {
        if (tokens[i] === "+") flush();
        else buffer.push(parseDouble(tokens[i]));
    }
    flush();
    return markers;
}

// ── public parsing API ───────────────────────────────────────────────────────────────────

/** `parse_rpp_file`: reads a project file and joins relative source paths to its folder. */
export async function parseRppFile(
    path: string,
    fs: HostFs,
    paths: PathOps,
): Promise<Result<ReaperData>> {
    const data = await readWholeFile(fs, path);
    if (data === null) return { ok: false, error: "Failed to read file: not readable" };
    const result = parseBytes(data);
    if (!result.ok) return result;
    const folder = paths.parent(path);
    if (folder !== null) await updateSourcePaths(result.value, folder, fs, paths);
    return result;
}

/** `parse_clipboard_bytes`: REAPER clipboard data (\0 separated). */
export function parseClipboardBytes(data: Uint8Array): Result<ReaperData> {
    return parseBytes(data);
}

function parseBytes(data: Uint8Array): Result<ReaperData> {
    const lines = splitLines(data);
    if (lines.length === 0) return { ok: false, error: "Empty data" };
    return { ok: true, value: parseDataBlock(parseBlocks(lines)) };
}

/** `ReaperSource::update_full_path`: keeps the joined path when that file exists. */
export async function updateFullPath(
    src: ReaperSource,
    folder: string,
    fs: HostFs,
    paths: PathOps,
): Promise<void> {
    if (src.file_path === "") return;
    const joined = paths.join(folder, src.file_path);
    if (await fs.exists(joined)) src.file_path_full = joined;
}

/** `ReaperSource::resolved_path`: the joined path while it exists, else the path as written. */
export async function resolvedPath(src: ReaperSource, fs: HostFs): Promise<string> {
    if (src.file_path_full !== null && (await fs.exists(src.file_path_full)))
        return src.file_path_full;
    return src.file_path;
}

async function updateSourcePaths(
    data: ReaperData,
    folder: string,
    fs: HostFs,
    paths: PathOps,
): Promise<void> {
    for (const track of data.tracks)
        for (const item of track.items) {
            if (item.default_take.source !== null)
                await updateFullPath(item.default_take.source, folder, fs, paths);
            for (const take of item.takes)
                if (take.source !== null) await updateFullPath(take.source, folder, fs, paths);
        }
}

// ── blocks to the data model ─────────────────────────────────────────────────────────────

function isEnvelopeType(s: string): boolean {
    return ENVELOPE_TYPES.some((e) => eqIgnoreAsciiCase(e, s));
}

function parseDataBlock(block: Block): ReaperData {
    const data = newReaperData();
    let currentTrack: ReaperTrack | null = null;
    let currentTrackHasContent = false;
    let cumulativeTrackOffset = 0;
    let pendingOffset = 0;

    const flushCurrent = () => {
        if (currentTrack !== null && currentTrackHasContent) {
            data.track_offsets.push(pendingOffset);
            data.tracks.push(currentTrack);
        }
        currentTrack = null;
    };
    const ensureCurrent = (): ReaperTrack => {
        if (currentTrack === null) {
            pendingOffset = cumulativeTrackOffset;
            currentTrack = newReaperTrack();
        }
        return currentTrack;
    };

    for (const line of block.lines) {
        const tokens = splitTokens(line);
        if (tokens.length === 0) continue;
        if (tokens[0].toUpperCase() === "TEMPO" && tokens.length >= 4)
            data.tempo = {
                bpm: parseDouble(tokens[1]),
                beats_per_bar: parseU32(tokens[2]) ?? 4,
                beat_note: parseU32(tokens[3]) ?? 4,
            };
    }

    for (const child of block.children) {
        const bt = blockType(child);
        if (bt === "TRACK") {
            flushCurrent();
            const track = parseTrackBlock(child);
            data.is_track_data = true;
            data.track_offsets.push(cumulativeTrackOffset);
            data.tracks.push(track);
            cumulativeTrackOffset += 1;
            currentTrackHasContent = false;
            continue;
        }
        if (bt === "ITEM") {
            const item = parseItemBlock(child);
            ensureCurrent().items.push(item);
            currentTrackHasContent = true;
            continue;
        }
        if (bt === "TEMPOENVEX") {
            data.tempo_envelope = parseTempoEnvelopeBlock(child);
            continue;
        }
        if (bt !== null && isEnvelopeType(bt)) {
            const env = parseEnvelopeBlock(child);
            ensureCurrent().envelopes.push(env);
            currentTrackHasContent = true;
            continue;
        }
        if (child.lines[0]?.startsWith("TRACKSKIP") ?? false) {
            flushCurrent();
            const skipN = u64OrNull(splitWhitespace(child.lines[0])[1]) ?? 1;
            cumulativeTrackOffset += skipN;
            pendingOffset = cumulativeTrackOffset;
            currentTrack = newReaperTrack();
            currentTrackHasContent = false;
        }
    }
    flushCurrent();

    // No track or item at the top level: search the children recursively.
    if (data.tracks.length === 0) {
        for (const child of block.children) {
            const nested = parseDataBlock(child);
            if (nested.tracks.length > 0) return nested;
        }
    }
    return data;
}

function u64OrNull(s: string | undefined): number | null {
    if (s === undefined) return null;
    const v = parseU64(s);
    return v === null ? null : Number(v);
}

function parseTrackBlock(block: Block): ReaperTrack {
    const track = newReaperTrack();
    for (const line of block.lines) {
        const tokens = splitTokens(line);
        if (tokens.length === 0) continue;
        switch (tokens[0].toUpperCase()) {
            case "NAME":
                track.name = parsePathString(tokens);
                break;
            case "VOLPAN":
                track.vol_pan = parseDoubleArray(tokens);
                break;
            case "MUTESOLO":
                track.mute_solo = parseIntArray(tokens);
                break;
            case "IPHASE":
                if (tokens.length >= 2) track.iphase = parseDouble(tokens[1]) !== 0.0;
                break;
            case "ISBUS":
                track.isbus = parseIntArray(tokens);
                break;
        }
    }
    for (const child of block.children) {
        const bt = blockType(child);
        if (bt === "ITEM") track.items.push(parseItemBlock(child));
        else if (bt !== null && isEnvelopeType(bt)) track.envelopes.push(parseEnvelopeBlock(child));
    }
    return track;
}

function parseItemBlock(block: Block): ReaperItem {
    const item = newReaperItem();
    const rawMarkers: ReaperStretchMarker[] = [];
    let currentTakeIsDefault = true;
    const hasTakeBlocks = block.children.some((c) => blockType(c) === "TAKE");
    const currentTake = (): ReaperTake | undefined =>
        currentTakeIsDefault ? item.default_take : item.takes[item.takes.length - 1];

    for (const line of block.lines) {
        const tokens = splitTokens(line);
        if (tokens.length === 0) continue;
        const n = tokens.length;
        switch (tokens[0].toUpperCase()) {
            case "POSITION":
                if (n < 2) break;
                item.position = parseDouble(tokens[1]);
                // Dual time base (`POSITION <sec> <qn>`): the second value is QN.
                if (n >= 3) item.position_qn = parseDouble(tokens[2]);
                break;
            case "SNAPOFFS":
                if (n >= 2) item.snap_offs = parseDouble(tokens[1]);
                break;
            case "LENGTH":
                if (n < 2) break;
                item.length = parseDouble(tokens[1]);
                if (n >= 3) item.length_qn = parseDouble(tokens[2]);
                break;
            case "LOOP":
                if (n < 2) break;
                item.is_loop = parseBool(tokens[1]);
                item.has_loop_token = true;
                break;
            case "ALLTAKES":
                if (n >= 2) item.all_takes = parseBool(tokens[1]);
                break;
            case "FADEIN":
                item.fade_in = parseDoubleArray(tokens);
                break;
            case "FADEOUT":
                item.fade_out = parseDoubleArray(tokens);
                break;
            case "MUTE":
                item.mute = parseIntArray(tokens);
                break;
            case "SEL":
                if (n >= 2) item.selected = parseBool(tokens[1]);
                break;
            case "SM":
                rawMarkers.push(...parseStretchMarkers(tokens));
                break;
            case "TAKE":
                currentTakeIsDefault = false;
                if (!hasTakeBlocks) {
                    const take = newReaperTake();
                    take.selected = n > 1 && eqIgnoreAsciiCase(tokens[1], "SEL");
                    item.takes.push(take);
                }
                break;
            case "NAME": {
                const name = parsePathString(tokens);
                const take = currentTake();
                if (take !== undefined) take.name = name;
                break;
            }
            case "VOLPAN":
            case "TAKEVOLPAN": {
                const arr = parseDoubleArray(tokens);
                const take = currentTake();
                if (take !== undefined) take.vol_pan = arr;
                break;
            }
            case "SOFFS": {
                if (n < 2) break;
                const v = parseDouble(tokens[1]);
                const take = currentTake();
                if (take !== undefined) take.s_offs = v;
                break;
            }
            case "PLAYRATE": {
                const arr = parseDoubleArray(tokens);
                const take = currentTake();
                if (take !== undefined) take.play_rate = arr;
                break;
            }
            case "CHANMODE": {
                if (n < 2) break;
                const v = parseInt32(tokens[1]);
                const take = currentTake();
                if (take !== undefined) take.chan_mode = v;
                break;
            }
            case "GROUP": {
                if (n < 2) break;
                const gid = parseInt32(tokens[1]);
                if (gid > 0) item.group_id = gid;
                break;
            }
        }
    }
    item.stretch_markers = rawMarkers;

    // SOURCE blocks go in order to the default take and each take. In the line take layout,
    // envelope blocks are direct ITEM children like SOURCE: a SOURCE opens that take's envelope
    // context; envelopes before the first SOURCE go to the default take.
    let sourceIdx = -1;
    let envTargetsDefault = true;
    let envExplicitIdx = 0;
    for (const child of block.children) {
        const bt = blockType(child);
        if (bt === "TAKE") {
            item.takes.push(parseTakeBlock(child));
        } else if (bt === "SOURCE") {
            const source = parseSourceBlock(child);
            sourceIdx += 1;
            if (sourceIdx === 0) {
                item.default_take.source = source;
                envTargetsDefault = true;
            } else {
                envTargetsDefault = false;
                envExplicitIdx = sourceIdx - 1;
                if (envExplicitIdx < item.takes.length) item.takes[envExplicitIdx].source = source;
            }
        } else if (bt !== null && isEnvelopeType(bt)) {
            const envelope = parseEnvelopeBlock(child);
            if (envTargetsDefault || envExplicitIdx >= item.takes.length)
                item.default_take.envelopes.push(envelope);
            else item.takes[envExplicitIdx].envelopes.push(envelope);
        }
    }
    return item;
}

function parseTakeBlock(block: Block): ReaperTake {
    const take = newReaperTake();
    for (const line of block.lines) {
        const tokens = splitTokens(line);
        if (tokens.length === 0) continue;
        const n = tokens.length;
        switch (tokens[0].toUpperCase()) {
            case "<TAKE":
                take.selected = tokens.slice(1).some((t) => eqIgnoreAsciiCase(t, "SEL"));
                break;
            case "SEL":
                if (n >= 2) take.selected = parseBool(tokens[1]);
                break;
            case "NAME":
                take.name = parsePathString(tokens);
                break;
            case "VOLPAN":
            case "TAKEVOLPAN":
                take.vol_pan = parseDoubleArray(tokens);
                break;
            case "FADEIN":
                take.fade_in = parseDoubleArray(tokens);
                break;
            case "FADEOUT":
                take.fade_out = parseDoubleArray(tokens);
                break;
            case "SOFFS":
                if (n >= 2) take.s_offs = parseDouble(tokens[1]);
                break;
            case "PLAYRATE":
                take.play_rate = parseDoubleArray(tokens);
                break;
            case "CHANMODE":
                if (n >= 2) take.chan_mode = parseInt32(tokens[1]);
                break;
        }
    }
    for (const child of block.children) {
        const bt = blockType(child);
        if (bt === "SOURCE") take.source = parseSourceBlock(child);
        else if (bt !== null && isEnvelopeType(bt)) take.envelopes.push(parseEnvelopeBlock(child));
    }
    return take;
}

function parseSourceBlock(block: Block): ReaperSource {
    const source = newReaperSource();
    const midiEvents: ReaperMidiEvent[] = [];
    let ticksPerQn = 960;
    let igntempo: ReaperIgnTempo | null = null;

    for (const line of block.lines) {
        const tokens = splitTokens(line);
        if (tokens.length === 0) continue;
        const n = tokens.length;
        switch (tokens[0].toUpperCase()) {
            case "<SOURCE":
                if (n > 1) source.source_type = tokens[1];
                break;
            case "FILE":
                source.file_path = parsePathString(tokens);
                break;
            case "MODE":
                if (n >= 2) source.section_mode = parseInt32(tokens[1]);
                break;
            case "STARTPOS":
                if (n >= 2) source.section_start_sec = parseDouble(tokens[1]);
                break;
            case "LENGTH":
                if (n >= 2) source.section_length_sec = parseDouble(tokens[1]);
                break;
            case "HASDATA":
                if (n >= 3) ticksPerQn = parseU32(tokens[2]) ?? 960;
                break;
            case "IGNTEMPO":
                if (n >= 5)
                    igntempo = {
                        ignore_project: parseBool(tokens[1]),
                        tempo: parseDouble(tokens[2]),
                        beats: parseU32(tokens[3]) ?? 4,
                        beat_note: parseU32(tokens[4]) ?? 4,
                    };
                break;
            case "E":
                if (n >= 4)
                    midiEvents.push({
                        tick_offset: u64Number(tokens[1]),
                        status: parseHexByte(tokens[2]),
                        data1: parseHexByte(tokens[3]),
                        data2: n >= 5 ? parseHexByte(tokens[4]) : 0,
                    });
                break;
            case "X":
                if (n >= 6) {
                    const hi = parseU64(tokens[1]) ?? 0n;
                    const lo = parseU64(tokens[2]) ?? 0n;
                    midiEvents.push({
                        tick_offset: Number(BigInt.asUintN(64, (hi << 32n) | lo)),
                        status: parseHexByte(tokens[3]),
                        data1: parseHexByte(tokens[4]),
                        data2: parseHexByte(tokens[5]),
                    });
                }
                break;
        }
    }

    if (eqIgnoreAsciiCase(source.source_type, "MIDI") && midiEvents.length > 0)
        source.midi_source = { ticks_per_qn: ticksPerQn, events: midiEvents, igntempo };

    // A SECTION source takes the file (and missing bounds) of its nested SOURCE.
    if (eqIgnoreAsciiCase(source.source_type, "SECTION")) {
        const inner = block.children.find((c) => blockType(c) === "SOURCE");
        if (inner !== undefined) {
            const parsed = parseSourceBlock(inner);
            source.file_path = parsed.file_path;
            source.section_start_sec ??= parsed.section_start_sec;
            source.section_length_sec ??= parsed.section_length_sec;
        }
    }
    return source;
}

function parseEnvelopeBlock(block: Block): ReaperEnvelope {
    const env = newReaperEnvelope();
    env.env_type = blockType(block) ?? "";
    for (const line of block.lines) {
        const tokens = splitTokens(line);
        if (tokens.length === 0) continue;
        switch (tokens[0].toUpperCase()) {
            case "<ENVSEG":
                if (tokens.length > 1) env.env_type = tokens[1];
                break;
            case "ACT":
                env.act = parseIntArray(tokens);
                break;
            case "SEG_RANGE":
                env.seg_range = parseDoubleArray(tokens);
                break;
            case "DEFSHAPE":
                env.def_shape = parseDoubleArray(tokens);
                break;
            case "PT":
                env.points.push(parseDoubleArray(tokens));
                break;
        }
    }
    return env;
}

function parseTempoEnvelopeBlock(block: Block): ReaperTempoEnvelope {
    const env: ReaperTempoEnvelope = { points: [] };
    for (const line of block.lines) {
        const tokens = splitTokens(line);
        if (tokens.length === 0) continue;
        if (tokens[0].toUpperCase() !== "PT" || tokens.length < 4) continue;
        const ts = tokens.length >= 5 ? parseTempoEnvTimeSignature(parseDouble(tokens[4])) : null;
        env.points.push({
            position_sec: fmax(parseDouble(tokens[1]), 0.0),
            bpm: parseDouble(tokens[2]),
            shape: parseInt32(tokens[3]),
            numerator: ts?.[0] ?? null,
            denominator: ts?.[1] ?? null,
        });
    }
    return env;
}
