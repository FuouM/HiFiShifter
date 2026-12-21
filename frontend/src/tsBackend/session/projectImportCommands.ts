/**
 * Port of `commands/project_import.rs`: `import_project` merges another HiFiShifter project
 * into the open one (tracks appended, every id remapped, its tempo map and notes optionally
 * taken over), and `import_project_dialog` picks the file.
 */

import { readWholeFile } from "../kernel/host.ts";
import { newId } from "../kernel/ids.ts";
import { normalizeNonloopAllTakeWindows, normalizeNonloopSourceWindow } from "../kernel/clip.ts";
import { populateClipFileMetadata } from "../kernel/fileMeta.ts";
import { loadProjectFile } from "../kernel/project/format.ts";
import { projectNameFromPath, resolveSourcePathsOnOpen } from "../kernel/project/paths.ts";
import { buildProjectFragment, mergeProjectFragment } from "../kernel/projectFragment.ts";
import { clipHasPitchSource } from "../kernel/interchange/merge.ts";
import {
    clearUntrustedChannelSeals,
    normalizeTempoMap,
    resolveRootTrackId,
    syncClipTakesFromFlat,
} from "../kernel/timeline.ts";
import type { ProjectFile } from "../serde/kernelSchema.gen.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import { PROJECT_FILTERS, pickWith } from "./dialogCommands.ts";
import type { Session } from "./session.ts";

type Reply = Record<string, unknown>;

/** `HistoryOp::ImportProject`. */
const IMPORT_PROJECT = "import_project";
/** `ErrorCode::ImportProjectParseFailed`. */
const PARSE_FAILED = "import_project_parse_failed";

/** `import_project_dialog`: the project picker, filed as a document on mobile. */
export function importProjectDialog(session: Session): Promise<Reply> {
    return pickWith(session, { filters: PROJECT_FILTERS, importTarget: "document" });
}

/** The full timeline reply (`get_timeline_state_from_ref`, `to_value` widens f32). */
function timelineReply(session: Session): Reply {
    const payload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    return toIpcValue("TimelineStatePayload", payload, true) as Reply;
}

/** The imported notes under the current ones (or in their place when those are blank). */
function appendNotes(session: Session, notes: string, sourceName: string): void {
    const p = session.project;
    p.notesMarkdown =
        p.notesMarkdown.trim() === ""
            ? notes
            : `${p.notesMarkdown}\n\n## Imported — ${sourceName}\n\n${notes}`;
    p.dirty = true;
    session.updateWindowTitle();
}

/** `import_project`. */
export async function importProject(
    session: Session,
    projectPath: string,
    placeAtPlayhead: boolean | null,
    importTempoMap: boolean | null,
): Promise<Reply> {
    const fs = session.host.fs;
    const bytes = (await readWholeFile(fs, projectPath)) ?? new Uint8Array();
    let pf: ProjectFile;
    try {
        pf = loadProjectFile(bytes);
    } catch {
        return { ok: false, error: PARSE_FAILED };
    }

    const resolved = await resolveSourcePathsOnOpen(fs, pf.timeline, projectPath);
    const timeline = resolved.timeline;
    const missingFiles = resolved.missingFiles;
    // The legacy steps `open_project` runs for v3 and earlier: the `se == 0` sentinel, then
    // the Loop attribute of audio clips from the "loop new audio clips" setting.
    if (pf.version < 4) {
        for (const clip of timeline.clips)
            if (clip.source_end_sec === 0)
                clip.source_end_sec = clip.duration_sec ?? clip.length_sec;
        for (const clip of timeline.clips)
            if (clip.source_path !== null) clip.loop_enabled = session.settings.loopNewClipsDefault;
    }
    for (const clip of timeline.clips) {
        normalizeNonloopSourceWindow(clip);
        normalizeNonloopAllTakeWindows(clip);
    }
    syncClipTakesFromFlat(timeline);
    clearUntrustedChannelSeals(timeline);

    const importedNotes = pf.notes_markdown;
    const importedTempoMap = timeline.tempo_map;
    timeline.tempo_map = null;
    const sourceName = pf.name.trim() === "" ? projectNameFromPath(fs, projectPath) : pf.name;

    const fragment = buildProjectFragment(timeline, sourceName);
    if (fragment.timeline.tracks.length === 0 && fragment.timeline.clips.length === 0) {
        if (importedNotes.trim() !== "") appendNotes(session, importedNotes, sourceName);
        const out = timelineReply(session);
        out.ok = true;
        out.empty = true;
        out.sourceProject = sourceName;
        if (missingFiles.length > 0) out.missing_files = missingFiles;
        return out;
    }

    // Every fragment clip is cloned into a new clip by the merge, so its file metadata can be
    // read first (the Rust app reads it outside the timeline lock for the same reason).
    for (const clip of fragment.timeline.clips) await populateClipFileMetadata(fs, clip);

    session.checkpointTimeline(IMPORT_PROJECT);
    const tl = session.timeline;
    const place = placeAtPlayhead ?? false;
    const merge = mergeProjectFragment(tl, fragment, {
        anchorSec: place ? Math.max(tl.playhead_sec, 0) : null,
        trackPlacement: "append_at_end",
    });

    let tempoMapImported = false;
    let tempoMapSkipped = false;
    if (importedTempoMap !== null) {
        // Skipped when placing at the playhead, when the project has a map, or when the user
        // turned the import off.
        if (place || tl.tempo_map !== null) {
            tempoMapSkipped = true;
        } else if (importTempoMap ?? true) {
            for (const point of importedTempoMap) point.id = newId("tp");
            tl.tempo_map = importedTempoMap;
            normalizeTempoMap(tl);
            tempoMapImported = true;
        } else {
            tempoMapSkipped = true;
        }
    }
    if (tempoMapImported) session.syncProjectRecordFromTempoMap();
    session.host.onTimelinePublished?.(tl);
    // Rust builds a payload here that it never sends; it still takes a revision.
    session.timelinePayload();

    // Roots that got pitch-source clips are (re)analysed (stage F connects the analysis).
    const pitchRoots = new Set<string>();
    for (const clipId of merge.created_clip_ids) {
        const clip = tl.clips.find((c) => c.id === clipId);
        if (clip === undefined || !clipHasPitchSource(clip)) continue;
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root !== null) pitchRoots.add(root);
    }
    for (const root of pitchRoots) session.host.schedulePitchOrig?.(root);
    // Takes of old projects have no channel verdict: the background scan decides them.
    session.host.requestChannelScan?.();

    // The notes are appended outside the timeline's undo step.
    if (importedNotes.trim() !== "") appendNotes(session, importedNotes, sourceName);

    const out = timelineReply(session);
    out.sourceProject = sourceName;
    out.importedTrackCount = merge.imported_track_count;
    out.importedClipCount = merge.imported_clip_count;
    out.tempoMapImported = tempoMapImported;
    out.tempoMapSkipped = tempoMapSkipped;
    if (missingFiles.length > 0) out.missing_files = missingFiles;
    return out;
}
