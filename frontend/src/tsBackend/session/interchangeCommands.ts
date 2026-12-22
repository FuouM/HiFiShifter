/**
 * Port of the REAPER and VocalShifter import / paste commands (src-tauri `commands/reaper.rs`,
 * `reaper_clipboard.rs`, `vocalshifter.rs` and their `*_commands.rs` wrappers):
 * `open_reaper_dialog`, `import_reaper_project`, `paste_reaper_clipboard`,
 * `has_reaper_clipboard`, `open_vocalshifter_dialog` and `import_vocalshifter_project`.
 *
 * What the machine provides comes through `SessionHost`: the file picker, the REAPERMedia
 * clipboard, the channel import policy (it decodes audio) and pitch-analysis scheduling. A host
 * without one of them gets the closest honest answer: no dialog, no clipboard data, takes left
 * as imported, no scheduling. Render-cache invalidation after a tempo-map import waits for the
 * DSP stage.
 */

import { populateClipFileMetadata } from "../kernel/fileMeta.ts";
import { PathOps, readWholeFile } from "../kernel/host.ts";
import {
    mergeImport,
    pitchSourceRoots,
    reaperPasteTarget,
    tracksWithPitchOffset,
} from "../kernel/interchange/merge.ts";
import { importReaperClipboard, importRpp } from "../kernel/interchange/reaper/import.ts";
import { DEFAULT_VSP_ENCODING } from "../kernel/interchange/vocalshifter/format.ts";
import { importVsp } from "../kernel/interchange/vocalshifter/import.ts";
import { clamp } from "../kernel/numeric.ts";
import { normalizeTempoMap } from "../kernel/timeline.ts";
import type { Clip, TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import { tempoScaleDataFromProject } from "./projectSettingsCommands.ts";
import type { Session } from "./session.ts";

/** `ErrorCode::ImportReadFailed` / `ImportParseFailed`. */
export const IMPORT_ERROR = {
    readFailed: "import_read_failed",
    parseFailed: "import_parse_failed",
} as const;

/** `HistoryOp` keys of these commands. */
const OP = {
    importProject: "import_project",
    importVocalShifter: "import_vocalshifter",
    pasteObjects: "paste_objects",
} as const;

const payloadValue = (p: TimelineStatePayload) =>
    toIpcValue("TimelineStatePayload", p) as Record<string, unknown>;

/** `get_timeline_state_from_ref`: the full payload with the project meta. */
function fullPayload(session: Session): Record<string, unknown> {
    const payload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    return payloadValue(payload);
}

/** The failure reply of an import: the current state with `ok: false` and the error code. */
function importFailure(session: Session, error: string): Record<string, unknown> {
    const out = fullPayload(session);
    out.ok = false;
    out.error = error;
    return out;
}

const paths = (session: Session) => new PathOps(session.host.fs.flavor);

/** The roots whose MIDI pitch-reference clips need pitch analysis after an import. */
function schedulePitchSources(session: Session): void {
    const schedule = session.host.schedulePitchOrig;
    if (schedule === undefined) return;
    for (const root of pitchSourceRoots(session.timeline)) schedule(root);
}

/** The file picker of `open_*_dialog`; a host without one answers "canceled". */
async function pickFile(session: Session, name: string, extensions: string[]): Promise<unknown> {
    const picked = (await session.host.pickFile?.({ name, extensions })) ?? null;
    return picked === null
        ? { ok: true, canceled: true }
        : { ok: true, canceled: false, path: picked };
}

export function openReaperDialog(session: Session): Promise<unknown> {
    return pickFile(session, "Reaper Project", ["rpp"]);
}

export function openVocalShifterDialog(session: Session): Promise<unknown> {
    return pickFile(session, "VocalShifter Project", ["vshp", "vsp"]);
}

/** `import_reaper_project`: merged into the open project as one undo step. */
export async function importReaperProject(session: Session, rppPath: string): Promise<unknown> {
    const imported = await importRpp(rppPath, session.settings.reaperMidiImportPitchSource, {
        fs: session.host.fs,
        paths: paths(session),
        loopNewClipsDefault: session.settings.loopNewClipsDefault,
    });
    if (!imported.ok) return importFailure(session, IMPORT_ERROR.parseFailed);
    const result = imported.value;
    for (const clip of result.timeline.clips) await populateClipFileMetadata(session.host.fs, clip);

    // Everything that awaits is done: from here on the session changes in one go.
    session.beginUndoGroup(OP.importProject);
    const tl = session.timeline;
    if (result.timeline.bpm !== 120.0 || tl.tracks.length === 0)
        tl.bpm = clamp(result.timeline.bpm, 10, 960);
    if (result.tempo_map === null) {
        const first = tl.tempo_map?.[0];
        if (first !== undefined) first.bpm = clamp(tl.bpm, 10, 960);
    } else {
        tl.tempo_map = result.tempo_map.map((p) => ({ ...p }));
        normalizeTempoMap(tl);
        const first = tl.tempo_map?.[0];
        if (first !== undefined) {
            first.scale ??= tempoScaleDataFromProject(session);
            tl.bpm = clamp(first.bpm, 10, 960);
        }
    }
    mergeImport(
        tl,
        result.timeline.tracks,
        result.timeline.clips,
        result.timeline.params_by_root_track,
        "replace",
        [],
    );
    session.host.onTimelinePublished?.(tl);
    schedulePitchSources(session);
    session.endUndoGroup();

    const p = session.project;
    const first = result.tempo_map?.[0];
    if (first !== undefined) {
        p.beatsPerBar = clamp(first.numerator ?? 4, 1, 32);
        p.timeSignatureDenominator = first.denominator ?? 4;
    } else {
        p.beatsPerBar = clamp(result.beats_per_bar, 1, 32);
    }
    session.updateWindowTitle();

    const out = fullPayload(session);
    // A multi-take item can name one missing file per take: report each path once.
    if (result.skipped_files.length > 0) out.skipped_files = [...new Set(result.skipped_files)];
    return out;
}

/** `import_vocalshifter_project`: merged into the open project as one undo step. */
export async function importVocalShifterProject(
    session: Session,
    vspPath: string,
): Promise<unknown> {
    const fs = session.host.fs;
    const ops = paths(session);
    const data = await readWholeFile(fs, vspPath);
    if (data === null) return importFailure(session, IMPORT_ERROR.readFailed);
    const imported = await importVsp(data, ops.parent(vspPath) ?? ".", {
        fs,
        paths: ops,
        loopNewClipsDefault: session.settings.loopNewClipsDefault,
        encoding: session.host.systemEncoding ?? DEFAULT_VSP_ENCODING,
    });
    if (!imported.ok) return importFailure(session, IMPORT_ERROR.parseFailed);
    const result = imported.value;
    // VocalShifter carries no channel layout: the import channel policy decides (it may
    // decode audio, so it runs before the session changes).
    await session.host.applyChannelPolicy?.(result.timeline.clips);
    for (const clip of result.timeline.clips) await populateClipFileMetadata(fs, clip);

    session.checkpointTimeline(OP.importVocalShifter);
    const tl = session.timeline;
    if (result.timeline.bpm !== 120.0 || tl.tracks.length === 0) {
        tl.bpm = clamp(result.timeline.bpm, 10, 960);
        const first = tl.tempo_map?.[0];
        if (first !== undefined) first.bpm = clamp(result.timeline.bpm, 10, 960);
    }
    mergeImport(
        tl,
        result.timeline.tracks,
        result.timeline.clips,
        result.timeline.params_by_root_track,
        "replace",
        [],
    );
    session.host.onTimelinePublished?.(tl);
    schedulePitchSources(session);

    session.project.beatsPerBar = clamp(result.beats_per_bar, 1, 32);
    session.updateWindowTitle();

    const out = fullPayload(session);
    if (result.skipped_files.length > 0) out.skipped_files = result.skipped_files;
    return out;
}

/** `has_reaper_clipboard`. */
export async function hasReaperClipboard(session: Session): Promise<unknown> {
    const available = (await session.host.clipboard?.hasReaperMedia()) ?? false;
    return { ok: true, available };
}

/**
 * `paste_reaper_clipboard`: the REAPERMedia items or tracks at the playhead, from the selected
 * track down. The selection arguments are accepted and unused, as in Rust.
 */
export async function pasteReaperClipboard(session: Session): Promise<unknown> {
    const read = (await session.host.clipboard?.readReaperMedia()) ?? {
        ok: false as const,
        error: "clipboard_unsupported_platform",
    };
    if (!read.ok) return { ok: false, error: read.error };

    const imported = await importReaperClipboard(
        read.value,
        reaperPasteTarget(session.timeline),
        session.settings.reaperMidiImportPitchSource,
        {
            fs: session.host.fs,
            paths: paths(session),
            loopNewClipsDefault: session.settings.loopNewClipsDefault,
        },
    );
    if (!imported.ok) return { ok: false, error: `parse_failed: ${imported.error}` };
    const result = imported.value;
    const compose = tracksWithPitchOffset(result.timeline.params_by_root_track);
    const prepared: Clip[] = [];
    for (const clip of result.timeline.clips) {
        const copy = structuredClone(clip);
        await populateClipFileMetadata(session.host.fs, copy);
        prepared.push(copy);
    }

    session.beginUndoGroup(OP.pasteObjects);
    const tl = session.timeline;
    mergeImport(
        tl,
        structuredClone(result.timeline.tracks),
        prepared,
        structuredClone(result.timeline.params_by_root_track),
        "reaper_paste",
        compose,
    );
    session.host.onTimelinePublished?.(tl);
    schedulePitchSources(session);
    session.endUndoGroup();

    const out = fullPayload(session);
    out.created_clip_ids = result.timeline.clips.map((c) => c.id);
    out.created_track_ids = result.timeline.tracks.map((t) => t.id);
    if (result.skipped_files.length > 0) out.skipped_files = result.skipped_files;
    return out;
}
