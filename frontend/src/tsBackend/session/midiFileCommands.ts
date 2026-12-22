/**
 * Port of the MIDI file and clipboard commands: `editor::midi_import` in the kernel
 * (`get_midi_tracks`, `read_midi_clipboard_to_memory`, `import_midi_to_pitch` and the clipboard
 * payload cache) and the app's `commands/midi.rs` (`read_midi_file_notes`,
 * `read_midi_file_summary`, `export_midi_take`, `copy_midi_take`, `copy_midi_notes`,
 * `paste_midi_notes`).
 *
 * The platform clipboard is the host's (`HostClipboard.readStandardMidiFile` /
 * `writeStandardMidiFile`). File errors carry the host's text where Rust shows the `io::Error`.
 */

import { PathOps, readWholeFile } from "../kernel/host.ts";
import { blake3Hex } from "../kernel/blake3.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "../kernel/defaults.ts";
import { ensureParamsForRoot } from "../kernel/linkedParams.ts";
import { buildMidiTakeBytes, parseSmfToTake, selectionToSmf } from "../kernel/midiExport.ts";
import { parseMidiBytes, type MidiParseResult } from "../kernel/midiImport.ts";
import { midiTakeSnapshot } from "../kernel/midiEdit.ts";
import {
    clearPitchEditRangeForNotes,
    fillGapsInPitchEdit,
    midiParseSummary,
    secToFrame,
    writeNotesToPitchEdit,
    type MidiFileSummary,
} from "../kernel/midiPitchWrite.ts";
import { midiRefreshHash } from "../kernel/midiTake.ts";
import { clamp, fmax, fmin, partialCmp } from "../kernel/numeric.ts";
import { ParamSelectionWindow, type SelectionFrameRange } from "../kernel/paramSelection.ts";
import type { Result } from "../kernel/takes.ts";
import { resolveRootTrackId, syncClipTakesFromFlat } from "../kernel/timeline.ts";
import type { MidiNoteEvent, MidiTakeData, TimelineState } from "../serde/kernelSchema.gen.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type { Session } from "./session.ts";

/** `CLIPBOARD_MIDI_CACHE_MAX`. */
export const CLIPBOARD_MIDI_CACHE_MAX = 16;
const MIDI_SUMMARY_CACHE_MAX = 8;

type Reply = Record<string, unknown>;
const fail = (error: string): Reply => ({ ok: false, error });

// ── clipboard payload cache ─────────────────────────────────────────────────────────────

/** `put_clipboard_midi`: replaces an entry with the same GUID, evicts in insertion order. */
export function putClipboardMidi(session: Session, guid: string, bytes: Uint8Array): void {
    const cache = session.clipboardMidi;
    const pos = cache.findIndex(([key]) => key === guid);
    if (pos >= 0) cache.splice(pos, 1);
    cache.push([guid, bytes]);
    while (cache.length > CLIPBOARD_MIDI_CACHE_MAX) cache.shift();
}

/** `peek_clipboard_midi`. */
function peekClipboardMidi(session: Session, guid: string): Uint8Array | null {
    return session.clipboardMidi.find(([key]) => key === guid)?.[1] ?? null;
}

/** `take_clipboard_midi`. */
export function takeClipboardMidi(session: Session, guid: string): void {
    const pos = session.clipboardMidi.findIndex(([key]) => key === guid);
    if (pos >= 0) session.clipboardMidi.splice(pos, 1);
}

/** A parsed MIDI source and the file stem (a clipboard payload has none). */
export interface MidiSource {
    parsed: MidiParseResult;
    stem: string | null;
}

/** `resolve_midi_source`: a clipboard GUID wins over a file path. */
export async function resolveMidiSourceWithStem(
    session: Session,
    midiPath: string | null,
    clipboardGuid: string | null,
    fallbackBpm: number | null,
): Promise<Result<MidiSource>> {
    let parsed: Result<MidiParseResult>;
    let stem: string | null = null;
    if (clipboardGuid !== null) {
        if (clipboardGuid.length === 0) return { ok: false, error: "invalid_guid" };
        const bytes = peekClipboardMidi(session, clipboardGuid);
        if (bytes === null) return { ok: false, error: "midi_clipboard_guid_not_found" };
        parsed = parseMidiBytes(bytes, fallbackBpm);
    } else {
        if (midiPath === null) return { ok: false, error: "no_source_specified" };
        if (midiPath.length === 0 || !(await session.host.fs.exists(midiPath)))
            return { ok: false, error: "file_not_found" };
        stem = new PathOps(session.host.fs.flavor).fileStem(midiPath);
        const bytes = await readWholeFile(session.host.fs, midiPath);
        if (bytes === null) return { ok: false, error: "io_error: read failed" };
        parsed = parseMidiBytes(bytes, fallbackBpm);
    }
    return parsed.ok ? { ok: true, value: { parsed: parsed.value, stem } } : parsed;
}

/** `resolve_midi_source` without the stem. */
async function resolveMidiSource(
    session: Session,
    midiPath: string | null,
    clipboardGuid: string | null,
    fallbackBpm: number | null,
): Promise<Result<MidiParseResult>> {
    const source = await resolveMidiSourceWithStem(session, midiPath, clipboardGuid, fallbackBpm);
    return source.ok ? { ok: true, value: source.value.parsed } : source;
}

/** The dialog fields `get_midi_tracks` and `read_midi_clipboard_to_memory` share. */
function trackListing(parsed: MidiParseResult): Reply {
    return {
        tracks: parsed.tracks.filter((t) => t.note_count > 0),
        initial_bpm: parsed.initial_bpm,
        has_bpm: parsed.has_tempo,
        has_time_signature: parsed.time_signature_events.length > 0,
        has_key_signature: parsed.key_signature_events.length > 0,
        tempo_point_count: parsed.tempo_events.length,
        time_signature_count: parsed.time_signature_events.length,
        key_signature_count: parsed.key_signature_events.length,
    };
}

/** `get_midi_tracks`: the tracks with notes of a file or a cached clipboard payload. */
export async function getMidiTracks(
    session: Session,
    midiPath: string,
    clipboardGuid: string | null,
): Promise<Reply> {
    const parsed = await resolveMidiSource(
        session,
        midiPath.length > 0 ? midiPath : null,
        clipboardGuid,
        null,
    );
    if (!parsed.ok) return fail(parsed.error);
    return { ok: true, ...trackListing(parsed.value) };
}

/**
 * `read_midi_clipboard_to_memory` on what the platform read: the payload is cached under the
 * first 8 bytes of its BLAKE3 hash; any read failure is `midi_clipboard_empty`.
 */
export function readMidiClipboardBytes(session: Session, data: Result<Uint8Array>): Reply {
    if (!data.ok || data.value.length === 0) return fail("midi_clipboard_empty");
    const guid = blake3Hex(data.value).slice(0, 16);
    const parsed = parseMidiBytes(data.value, null);
    // As the kernel does, the parser's own `midi_parse_error:` prefix is prefixed again.
    if (!parsed.ok) return fail(`midi_parse_error: ${parsed.error}`);
    putClipboardMidi(session, guid, data.value);
    return { ok: true, guid, ...trackListing(parsed.value) };
}

/** `read_midi_clipboard_to_memory`. */
export async function readMidiClipboardToMemory(session: Session): Promise<Reply> {
    const read = session.host.clipboard?.readStandardMidiFile;
    const data: Result<Uint8Array> =
        read === undefined
            ? { ok: false, error: "clipboard_unavailable" }
            : await read.call(session.host.clipboard);
    return readMidiClipboardBytes(session, data);
}

// ── import into the pitch curve ─────────────────────────────────────────────────────────

/** `ImportMidiToPitchRequest`. */
export interface ImportMidiToPitchRequest {
    midiPath: string;
    trackIndices: number[];
    selectionRanges: SelectionFrameRange[] | null;
    fillGaps: boolean | null;
    noteBpmMode: string | null;
    specifiedBpm: number | null;
    importMidiBpmAsProject: boolean | null;
    clipboardGuid: string | null;
    closeLeadingGap: boolean | null;
}

/** `set_project_bpm_syncing_tempo_map`. */
export function setProjectBpmSyncingTempoMap(tl: TimelineState, bpm: number): void {
    const clamped = clamp(bpm, 10, 960);
    tl.bpm = clamped;
    const first = tl.tempo_map?.[0];
    if (first !== undefined) first.bpm = clamped;
}

/**
 * `import_midi_to_pitch`: the chosen tracks' notes into the selected root's `pitch_edit`, the
 * first note aligned to the playhead or the first selection start; with a multi-range
 * selection, frames outside every range get their value back.
 */
export async function importMidiToPitch(
    session: Session,
    req: ImportMidiToPitchRequest,
): Promise<Reply> {
    const projectBpm = session.timeline.bpm;
    const parsed = await resolveMidiSource(
        session,
        req.midiPath.length > 0 ? req.midiPath : null,
        req.clipboardGuid,
        projectBpm,
    );
    if (!parsed.ok) return fail(parsed.error);
    const tl = session.timeline;
    const playheadSec = tl.playhead_sec;
    const framePeriodMs = fmax(DEFAULT_FRAME_PERIOD_MS, 0.1);
    const initialBpm = parsed.value.initial_bpm;

    const importAsProject = req.importMidiBpmAsProject ?? false;
    if (importAsProject) setProjectBpmSyncingTempoMap(tl, initialBpm);
    let targetBpm: number | null = null;
    const mode = req.noteBpmMode ?? "midi";
    if (mode === "project") targetBpm = importAsProject ? null : projectBpm;
    else if (mode === "specified") {
        const b = req.specifiedBpm;
        targetBpm = b !== null && b > 0 && Number.isFinite(b) ? b : null;
    }

    const trackNotes = parsed.value.track_notes;
    const notes: MidiNoteEvent[] = (
        req.trackIndices.length === 0
            ? trackNotes.flat()
            : req.trackIndices.flatMap((i) => trackNotes[i] ?? [])
    ).map((n) => ({ ...n }));
    if (notes.length === 0) return fail("no_notes_in_track");
    notes.sort((a, b) => partialCmp(a.start_sec, b.start_sec));
    if (targetBpm !== null) {
        const scale = initialBpm / targetBpm;
        for (const note of notes) {
            note.start_sec *= scale;
            note.end_sec *= scale;
        }
    }

    const selected = tl.selected_track_id;
    if (selected === null) return fail("no_pitch_line_selected");
    const root = resolveRootTrackId(tl, selected);
    if (root === null) return fail("no_pitch_line_selected");
    const rootTrack = tl.tracks.find((t) => t.id === root);
    if (rootTrack === undefined) return fail("no_pitch_line_selected");
    if (!rootTrack.compose_enabled) return fail("pitch_requires_compose");
    if (rootTrack.pitch_analysis_algo === "None") return fail("pitch_requires_algo");

    const entry = ensureParamsForRoot(tl, root);
    session.checkpointTimeline("import_midi");
    const pitch = entry.pitch_edit;

    const closeGap = req.closeLeadingGap ?? true;
    const firstStart = notes.reduce((m, n) => fmin(m, n.start_sec), Infinity);
    const window = new ParamSelectionWindow(req.selectionRanges, null, null);
    let alignOffset: number;
    let clampLen = pitch.length;
    if (window.origin !== null) {
        const offsetSec = (window.origin * framePeriodMs) / 1000.0;
        alignOffset = closeGap ? offsetSec - firstStart : offsetSec;
        clampLen = Math.min(window.ranges.at(-1)?.[1] ?? Infinity, pitch.length);
    } else alignOffset = closeGap ? playheadSec - firstStart : playheadSec;
    const maskBefore =
        req.selectionRanges !== null && window.ranges.length > 0 ? pitch.slice() : null;

    clearPitchEditRangeForNotes(notes, framePeriodMs, pitch, alignOffset, clampLen);
    const touched = writeNotesToPitchEdit(notes, framePeriodMs, pitch, alignOffset, clampLen);

    if (req.fillGaps ?? false) {
        let minFrame = Infinity;
        let maxFrame = 0;
        for (const note of notes) {
            const start = note.start_sec + alignOffset;
            const end = note.end_sec + alignOffset;
            if (start < 0 || !Number.isFinite(start) || !Number.isFinite(end)) continue;
            const sf = secToFrame(start, framePeriodMs);
            const ef = secToFrame(end, framePeriodMs);
            if (sf < pitch.length) {
                minFrame = Math.min(minFrame, sf);
                maxFrame = Math.max(maxFrame, Math.min(ef, pitch.length));
            }
        }
        if (minFrame < maxFrame && maxFrame <= pitch.length)
            fillGapsInPitchEdit(pitch, minFrame, maxFrame);
    }

    if (maskBefore !== null)
        for (let idx = 0; idx < pitch.length; idx++)
            if (!window.allows(idx) && pitch[idx] !== maskBefore[idx]) pitch[idx] = maskBefore[idx];

    if (touched === 0) return fail("no_frames_touched");
    entry.pitch_edit_user_modified = true;
    syncClipTakesFromFlat(tl);
    session.host.onTimelinePublished?.(tl);
    if (req.clipboardGuid !== null && req.clipboardGuid.length > 0)
        takeClipboardMidi(session, req.clipboardGuid);
    return { ok: true, notes_imported: notes.length, frames_touched: touched };
}

// ── files and the system clipboard ──────────────────────────────────────────────────────

/** A parsed take as the IPC reply carries it. */
const takeReply = (data: MidiTakeData): Reply => ({
    ok: true,
    data: toIpcValue("MidiTakeData", data),
});

/** `read_midi_file_notes`: a MIDI file as pasteable take data (the timeline is untouched). */
export async function readMidiFileNotes(
    session: Session,
    path: string,
    fallbackBpm: number | null,
): Promise<Reply> {
    const bytes = await readWholeFile(session.host.fs, path);
    if (bytes === null) return fail("read failed: file not found");
    const parsed = parseSmfToTake(bytes, fallbackBpm ?? session.timeline.bpm);
    return parsed.ok ? takeReply(parsed.value) : fail(parsed.error);
}

/**
 * `read_midi_file_summary`: the span and size of a MIDI file as one clip, cached by path,
 * modification time and size (8 entries, least recently used evicted).
 */
export async function readMidiFileSummary(
    session: Session,
    path: string,
    fallbackBpm: number | null,
): Promise<Reply> {
    const bpm = fallbackBpm ?? session.timeline.bpm;
    const stat = await session.host.fs.stat(path);
    if (stat === null) return fail("io_error: file not found");
    const key = JSON.stringify([path, stat.mtimeSec ?? 0, stat.size]);
    const cache = session.midiSummaryCache;
    const hit = cache.findIndex(([k]) => k === key);
    let summary: MidiFileSummary;
    if (hit >= 0) {
        const [entry] = cache.splice(hit, 1);
        cache.push(entry);
        summary = entry[1] as MidiFileSummary;
    } else {
        const bytes = await readWholeFile(session.host.fs, path);
        if (bytes === null) return fail("io_error: read failed");
        const parsed = parseMidiBytes(bytes, bpm);
        if (!parsed.ok) return fail(parsed.error);
        summary = midiParseSummary(parsed.value);
        cache.push([key, summary]);
        while (cache.length > MIDI_SUMMARY_CACHE_MAX) cache.shift();
    }
    return { ok: true, ...summary };
}

/** `export_midi_take`: the clip's MIDI take, or the chosen notes of it, as a `.mid` file. */
export async function exportMidiTake(
    session: Session,
    clipId: string,
    outputPath: string,
    noteIndices: number[] | null,
): Promise<Reply> {
    const tl = session.timeline;
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined) return fail("clip_not_found");
    const data = clip.midi_take;
    if (data === null) return fail("not_a_midi_take");
    if (!new PathOps(session.host.fs.flavor).isAbsolute(outputPath))
        return fail("an absolute .mid output path is required");
    let take: MidiTakeData = data;
    if (noteIndices !== null) {
        const picked = [...new Set(noteIndices.filter((i) => i < data.notes.length))].sort(
            (a, b) => a - b,
        );
        if (picked.length === 0) return fail("midi_export_empty");
        take = structuredClone(data);
        take.notes = picked.map((i) => structuredClone(data.notes[i]));
        midiRefreshHash(take);
    }
    const bytes = buildMidiTakeBytes(take, tl.bpm);
    try {
        await session.host.fs.writeFileAtomic(outputPath, bytes);
    } catch (e) {
        return fail(e instanceof Error ? e.message : String(e));
    }
    return { ok: true, path: outputPath };
}

/** Writes SMF bytes to the system clipboard (`write_midi_clipboard`). */
async function writeMidiClipboard(session: Session, bytes: Uint8Array, notes: number) {
    const write = session.host.clipboard?.writeStandardMidiFile;
    if (write === undefined) return fail("clipboard_unavailable");
    const out = await write.call(session.host.clipboard, bytes);
    return out.ok ? { ok: true, bytes: bytes.length, notes } : fail(out.error);
}

/** `copy_midi_take`: the whole take as a Standard MIDI File on the clipboard. */
export async function copyMidiTake(
    session: Session,
    clipId: string,
    takeId: string | null,
): Promise<Reply> {
    const snapshot = midiTakeSnapshot(session.timeline, clipId, takeId);
    if (!snapshot.ok) return fail(snapshot.error);
    const data = snapshot.value.data;
    const bytes = buildMidiTakeBytes(data, session.timeline.bpm);
    return writeMidiClipboard(session, bytes, data.notes.length);
}

/** `copy_midi_notes`: the selected notes, moved to time 0, on the clipboard. */
export async function copyMidiNotes(
    session: Session,
    clipId: string,
    takeId: string | null,
    indices: number[],
): Promise<Reply> {
    const snapshot = midiTakeSnapshot(session.timeline, clipId, takeId);
    if (!snapshot.ok) return fail(snapshot.error);
    const bytes = selectionToSmf(snapshot.value.data, indices, session.timeline.bpm);
    if (!bytes.ok) return fail(bytes.error);
    return writeMidiClipboard(session, bytes.value, indices.length);
}

/** `paste_midi_notes`: the clipboard's Standard MIDI File as pasteable take data. */
export async function pasteMidiNotes(session: Session, fallbackBpm: number | null): Promise<Reply> {
    const read = session.host.clipboard?.readStandardMidiFile;
    if (read === undefined) return fail("clipboard_unavailable");
    const bytes = await read.call(session.host.clipboard);
    if (!bytes.ok) return fail(bytes.error);
    const parsed = parseSmfToTake(bytes.value, fallbackBpm ?? session.timeline.bpm);
    return parsed.ok ? takeReply(parsed.value) : fail(parsed.error);
}
