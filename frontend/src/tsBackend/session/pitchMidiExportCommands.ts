/**
 * Port of `export_pitch_to_midi`, its preview, progress and cancellation (src-tauri
 * `commands/midi_export_commands.rs` over the kernel's `midi_export.rs`): the request read as serde reads `MidiExportRequest` (snake_case
 * or camelCase names), the SMF built by `kernel/pitchMidiExport.ts` and written to the
 * requested path. An audio clip's analysed curve is `SessionHost.clipExportPitch` (stage F).
 */

import {
    buildPitchMidi,
    type MidiExportRequest,
    type MidiExportTrackEntry,
} from "../kernel/pitchMidiExport.ts";
import { previewPitchMidiExport as preview } from "../kernel/pitchMidiExport/segmentation.ts";
import type { CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

type Obj = Record<string, unknown>;

function invalid(detail: string, command = "export_pitch_to_midi"): Error {
    return new Error(`invalid args \`request\` for command \`${command}\`: ${detail}`);
}

/** A field under its snake_case name or its camelCase alias. */
function field(obj: Obj, snake: string, camel: string): unknown {
    return obj[snake] !== undefined ? obj[snake] : obj[camel];
}

function str(obj: Obj, snake: string, camel = snake): string {
    const v = field(obj, snake, camel);
    if (typeof v !== "string") throw invalid(`missing or invalid field \`${snake}\``);
    return v;
}

function num(obj: Obj, snake: string, camel = snake): number {
    const v = field(obj, snake, camel);
    if (typeof v !== "number") throw invalid(`missing or invalid field \`${snake}\``);
    return v;
}

function u32(obj: Obj, snake: string, camel: string): number {
    const v = num(obj, snake, camel);
    if (!Number.isInteger(v) || v < 0 || v > 0xffff_ffff)
        throw invalid(`invalid value for \`${snake}\`: expected u32`);
    return v;
}

/** A `#[serde(default)] bool`. */
function flag(obj: Obj, snake: string, camel: string): boolean {
    const v = field(obj, snake, camel) ?? false;
    if (typeof v !== "boolean" || field(obj, snake, camel) === null)
        throw invalid(`invalid field \`${snake}\``);
    return v;
}

function object(v: unknown, what: string): Obj {
    if (v === null || typeof v !== "object" || Array.isArray(v))
        throw invalid(`expected a map for ${what}`);
    return v as Obj;
}

function parseEntry(v: unknown): MidiExportTrackEntry {
    const o = object(v, "a track entry");
    const clipId = field(o, "clip_id", "clipId");
    if (clipId !== undefined && clipId !== null && typeof clipId !== "string")
        throw invalid("invalid field `clip_id`");
    return {
        trackId: str(o, "track_id", "trackId"),
        rootTrackId: str(o, "root_track_id", "rootTrackId"),
        name: str(o, "name"),
        startSec: num(o, "start_sec", "startSec"),
        endSec: num(o, "end_sec", "endSec"),
        clipId: typeof clipId === "string" ? clipId : null,
    };
}

/** `MidiExportRequest` as serde deserializes it; throws what the invoke would reject with. */
export function parseMidiExportRequest(v: unknown): MidiExportRequest & { outputPath: string } {
    const o = object(v, "the request");
    const tracks = o.tracks;
    if (!Array.isArray(tracks)) throw invalid("missing or invalid field `tracks`");
    const notes = field(o, "project_scale_notes", "projectScaleNotes");
    if (
        !Array.isArray(notes) ||
        !notes.every((n) => typeof n === "number" && Number.isInteger(n) && n >= 0 && n <= 255)
    )
        throw invalid("missing or invalid field `project_scale_notes`");
    const mode = field(o, "segmentation_mode", "segmentationMode");
    if (mode !== undefined && mode !== "auto" && mode !== "legacy")
        throw invalid("invalid field `segmentation_mode`: expected `auto` or `legacy`");
    return {
        outputPath: str(o, "output_path", "outputPath"),
        tracks: tracks.map(parseEntry),
        bpm: num(o, "bpm"),
        beatsPerBar: u32(o, "beats_per_bar", "beatsPerBar"),
        baseScale: str(o, "base_scale", "baseScale"),
        segmentationMode: mode ?? "auto",
        exportSlidesAsPitchBend: flag(o, "export_slides_as_pitch_bend", "exportSlidesAsPitchBend"),
        moveExportRegionToStart: flag(o, "move_export_region_to_start", "moveExportRegionToStart"),
    };
}

/** `PitchMidiExportProgress`. */
export interface PitchMidiExportProgress {
    active: boolean;
    stage: string;
    completedWindows: number;
    totalWindows: number;
    message: string | null;
}

/** The running export of each session (`PitchMidiExportRun`: one at a time). */
const running = new WeakMap<Session, { cancelled: boolean; progress: PitchMidiExportProgress }>();

const progressAt = (stage: string, completed = 0, total = 0): PitchMidiExportProgress => ({
    active: true,
    stage,
    completedWindows: completed,
    totalWindows: total,
    message: null,
});

/**
 * `export_pitch_to_midi`: `{ ok: true }` with the path, the note counts and the warnings, or
 * `{ ok: false, error }` (`pitch_midi_export_busy`, `cancelled`, `no_pitch_data`, ...).
 */
export async function exportPitchToMidi(
    session: Session,
    args: CommandArgs,
): Promise<Record<string, unknown>> {
    const request = parseMidiExportRequest(args?.request);
    if (running.has(session)) return { ok: false, error: "pitch_midi_export_busy" };
    const started = Date.now();
    const run = { cancelled: false, progress: progressAt("planning") };
    running.set(session, run);
    try {
        // The export reads a snapshot: analysis may take long, and edits must not move under it.
        const timeline = structuredClone(session.timeline);
        let built;
        try {
            built = await buildPitchMidi(timeline, request, session.host.clipExportPitch, {
                cancelled: () => run.cancelled,
                progress: (...at) => {
                    run.progress = progressAt(...at);
                },
            });
        } catch (err) {
            const message = err instanceof Error ? err.message : String(err);
            return { ok: false, error: `export_pitch_to_midi join failed: ${message}` };
        }
        if (!built.ok) return { ok: false, error: built.error };
        try {
            await session.host.fs.writeFileAtomic(request.outputPath, built.bytes);
        } catch (err) {
            const message = err instanceof Error ? err.message : String(err);
            return { ok: false, error: `io_error: ${message}` };
        }
        return {
            ok: true,
            outputPath: request.outputPath,
            ...built.summary,
            elapsedMs: Date.now() - started,
        };
    } finally {
        running.delete(session);
    }
}

/** `preview_pitch_midi_export`: audio coverage and GAME window count; nothing is analysed. */
export function previewPitchMidiExport(session: Session, args: CommandArgs): unknown {
    const request = args?.request;
    const tracks =
        request !== null && typeof request === "object" ? (request as Obj).tracks : undefined;
    if (!Array.isArray(tracks))
        throw invalid("missing or invalid field `tracks`", "preview_pitch_midi_export");
    return preview(session.timeline, tracks.map(parseEntry));
}

/** `get_pitch_midi_export_progress`: the inactive default when nothing runs. */
export function getPitchMidiExportProgress(session: Session): PitchMidiExportProgress {
    return running.get(session)?.progress ?? { ...progressAt(""), active: false };
}

/** `cancel_pitch_midi_export`: ignored when nothing runs. */
export function cancelPitchMidiExport(session: Session): { ok: true } {
    const run = running.get(session);
    if (run !== undefined) run.cancelled = true;
    return { ok: true };
}
