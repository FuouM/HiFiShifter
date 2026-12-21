/**
 * Port of the project commands of `commands/project.rs`: new, open, save, save-to-path, the
 * project meta and the notes. Not yet here (later stages): the `-UNDO` history companion file,
 * zip archives, auto-backup rotation, adopting unsaved-session media, the recent-projects file
 * and every cache the Rust app clears on a project switch (they belong to the DSP stage).
 */

import { typeDefault } from "../serde/codec.ts";
import type {
    NotebookAsset,
    ProjectFile,
    SynthConfig,
    TimelineStatePayload,
} from "../serde/kernelSchema.gen.ts";
import { defaultTimelineState } from "../kernel/defaults.ts";
import { populateClipFileMetadata } from "../kernel/fileMeta.ts";
import { PathOps, readWholeFile } from "../kernel/host.ts";
import {
    CURRENT_PROJECT_FILE_VERSION,
    loadProjectFile,
    readProjectFileVersion,
    serializeProjectFileForPath,
} from "../kernel/project/format.ts";
import { finalizeTimelineForSession } from "../kernel/project/migrate.ts";
import { projectNameFromPath } from "../kernel/project/paths.ts";
import { prepareTimelineForProjectSave } from "../kernel/project/save.ts";
import {
    effectiveScaleNotes,
    isValidDenominator,
    normalizeBeatsPerBar,
    normalizedCustomScale,
    normalizeGridSize,
} from "../kernel/projectState.ts";
import { baseScaleNotes, normalizeScaleKey } from "../kernel/scale.ts";
import { normalizeTempoMap, normalizeTrackVec, syncClipTakesFromFlat } from "../kernel/timeline.ts";
import type { Session } from "./session.ts";

/** `OpenProjectPayload`: the timeline payload, flattened, plus the open outcome. */
export type OpenProjectPayload = TimelineStatePayload & {
    error: string | null;
    project_version_too_new: boolean | null;
    project_file_version: number | null;
    current_project_file_version: number | null;
};

/** Error codes the save path answers with (`ErrorCode::code`). */
export const PROJECT_ERROR = {
    formatExtensionMismatch: "format_extension_mismatch",
    unsupportedProjectExtension: "unsupported_project_extension",
    unsupportedProjectFormat: "unsupported_project_format",
} as const;

/** `ProjectSaveFormat`. */
export type ProjectSaveFormat = "hshp" | "json" | "zip";

/** `ProjectSaveFormat::parse`. */
export function parseSaveFormat(raw: string): ProjectSaveFormat | null {
    switch (raw.trim().toLowerCase()) {
        case "hshp":
        case "hsp":
            return "hshp";
        case "json":
            return "json";
        case "zip":
            return "zip";
        default:
            return null;
    }
}

/** `ProjectSaveFormat::from_path`. */
export function saveFormatFromPath(ops: PathOps, path: string): ProjectSaveFormat {
    const ext = ops.extension(path)?.toLowerCase();
    return ext === "json" ? "json" : ext === "zip" ? "zip" : "hshp";
}

function matchesExtension(format: ProjectSaveFormat, ext: string): boolean {
    const e = ext.toLowerCase();
    return format === "hshp" ? e === "hshp" || e === "hsp" : e === format;
}

/** `resolve_project_save_path`: complete a missing extension; refuse a mismatched one. */
export function resolveProjectSavePath(
    ops: PathOps,
    path: string,
    format: ProjectSaveFormat,
): { ok: true; path: string } | { ok: false; error: string } {
    const ext = ops.extension(path);
    if (ext === null) return { ok: true, path: ops.withExtension(path, format) };
    if (matchesExtension(format, ext)) return { ok: true, path };
    if (["hshp", "hsp", "json", "zip"].includes(ext.toLowerCase()))
        return { ok: false, error: PROJECT_ERROR.formatExtensionMismatch };
    return { ok: false, error: PROJECT_ERROR.unsupportedProjectExtension };
}

const withProject = (session: Session): TimelineStatePayload => {
    const payload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    return payload;
};

/** `core::get_timeline_state`: the full payload with the project meta. */
export function getTimelineState(session: Session): TimelineStatePayload {
    return withProject(session);
}

/**
 * `core::get_timeline_state_lite`: the polling payload (no waveform previews, pitch ranges or
 * take-level MIDI notes) with the project meta.
 */
export function getTimelineStateLite(session: Session): TimelineStatePayload {
    const payload = session.timelinePayloadLite();
    payload.project = session.projectMetaPayload();
    return payload;
}

/** `new_project`. */
export function newProject(session: Session): TimelineStatePayload {
    session.timeline = defaultTimelineState();
    session.host.onTimelinePublished?.(session.timeline);
    session.clearHistory();
    const p = session.project;
    p.name = "Untitled";
    p.path = null;
    p.dirty = false;
    p.notesMarkdown = "";
    p.baseScale = "C";
    p.customScale = null;
    p.useCustomScale = false;
    p.beatsPerBar = 4;
    p.gridSize = "1/4";
    p.stretchAlgorithmOverride = null;
    p.hifiganMelStretchOverride = null;
    p.saveUndoHistory = session.settings.saveUndoHistoryByDefault;
    p.notebookAssets = {};
    session.timeline.project_scale_notes = baseScaleNotes("C");
    session.host.onTimelinePublished?.(session.timeline);
    session.updateWindowTitle();
    return withProject(session);
}

function openFailure(session: Session, error: string): OpenProjectPayload {
    const payload = withProject(session);
    payload.ok = false;
    return {
        ...payload,
        error,
        project_version_too_new: null,
        project_file_version: null,
        current_project_file_version: null,
    };
}

/** `open_project`. */
export async function openProject(
    session: Session,
    projectPath: string,
    force: boolean | null,
): Promise<OpenProjectPayload> {
    const fs = session.host.fs;
    const bytes = await readWholeFile(fs, projectPath);
    if (bytes === null) return openFailure(session, "failed to read project file: not found");
    const fileVersion = readProjectFileVersion(bytes) ?? 0;
    if (fileVersion > CURRENT_PROJECT_FILE_VERSION && !force) {
        return {
            ...withProject(session),
            error: null,
            project_version_too_new: true,
            project_file_version: fileVersion,
            current_project_file_version: CURRENT_PROJECT_FILE_VERSION,
        };
    }
    let pf: ProjectFile;
    try {
        pf = loadProjectFile(bytes);
    } catch (err) {
        return openFailure(session, `failed to parse project file: ${(err as Error).message}`);
    }
    const { timeline, missingFiles } = await finalizeTimelineForSession(
        fs,
        pf.timeline,
        projectPath,
        pf.version,
        { loopNewClipsDefault: session.settings.loopNewClipsDefault },
    );
    // Everything that awaits is done: from here on the session changes in one go.
    for (const clip of timeline.clips) await populateClipFileMetadata(fs, clip);

    const tl = timeline;
    normalizeTrackVec(tl);
    normalizeTempoMap(tl);
    const first = tl.tempo_map?.[0];
    if (first) tl.bpm = Math.min(Math.max(first.bpm, 10), 960);
    syncClipTakesFromFlat(tl);
    const baseScale = normalizeScaleKey(pf.base_scale);
    const customScale = pf.custom_scale !== null ? normalizedCustomScale(pf.custom_scale) : null;
    const useCustomScale = pf.use_custom_scale && customScale !== null;
    tl.project_scale_notes = effectiveScaleNotes(baseScale, useCustomScale, customScale);
    session.timeline = tl;
    session.host.onTimelinePublished?.(tl);
    const initialSignature = first ? [first.numerator, first.denominator] : null;
    session.clearHistory();

    const p = session.project;
    p.name = projectNameFromPath(fs, projectPath);
    p.path = projectPath;
    p.dirty = false;
    p.notesMarkdown = pf.notes_markdown;
    p.saveUndoHistory = pf.save_undo_history;
    p.baseScale = baseScale;
    p.customScale = customScale;
    p.useCustomScale = useCustomScale;
    p.beatsPerBar = normalizeBeatsPerBar(pf.beats_per_bar);
    p.timeSignatureDenominator = isValidDenominator(pf.time_signature_denominator)
        ? pf.time_signature_denominator
        : 4;
    if (initialSignature !== null) {
        p.beatsPerBar = Math.min(Math.max(initialSignature[0] ?? 4, 1), 32);
        p.timeSignatureDenominator = initialSignature[1] ?? 4;
    }
    p.gridSize = normalizeGridSize(pf.grid_size);
    p.stretchAlgorithmOverride = pf.synth_config.stretch_algorithm_override;
    p.hifiganMelStretchOverride = pf.synth_config.hifigan_mel_stretch_override;
    p.recent = [projectPath, ...p.recent.filter((x) => x !== projectPath)].slice(0, 10);
    session.updateWindowTitle();
    p.notebookAssets = structuredClone(pf.notebook_assets);
    session.syncProjectRecordFromTempoMap();

    const payload = withProject(session);
    if (missingFiles.length > 0) payload.missing_files = missingFiles;
    return {
        ...payload,
        error: null,
        project_version_too_new: null,
        project_file_version: null,
        current_project_file_version: null,
    };
}

/** `referenced_asset_ids` (notebook_assets.rs): `hifi-asset://<id>` links and `id:` lines. */
export function referencedAssetIds(markdown: string): Set<string> {
    const ids = new Set<string>();
    for (const m of markdown.matchAll(/hifi-asset:\/\/([A-Za-z0-9_-]+)/g)) ids.add(m[1]);
    for (const line of markdown.split("\n")) {
        const trimmed = line.replace(/\r$/, "").trim();
        if (!trimmed.startsWith("id:")) continue;
        const value = trimmed.slice(3).trim();
        if (value.length > 0 && value.length <= 128 && /^[A-Za-z0-9_-]+$/.test(value))
            ids.add(value);
    }
    return ids;
}

/** `prune_notebook_assets`: keep what the notes or any history step still references. */
function pruneNotebookAssets(session: Session): void {
    const keep = referencedAssetIds(session.project.notesMarkdown);
    for (const record of session.history.records) {
        if (record.notesMarkdown !== null)
            for (const id of referencedAssetIds(record.notesMarkdown)) keep.add(id);
    }
    const assets: Record<string, NotebookAsset> = session.project.notebookAssets;
    for (const [id, asset] of Object.entries(assets))
        if (asset.orphaned || !keep.has(id)) delete assets[id];
}

/** `latest_clip_end_sec`. */
function latestClipEndSec(session: Session): number {
    return session.timeline.clips.reduce(
        (end, c) => Math.max(end, Math.max(c.start_sec + c.length_sec, 0)),
        0,
    );
}

/** `build_project_file_snapshot`: the project as it will be written to `projectPath`. */
export async function buildProjectFileSnapshot(
    session: Session,
    projectPath: string,
    projectName: string,
): Promise<ProjectFile> {
    const tl = structuredClone(session.timeline);
    tl.project_sec = Math.ceil(Math.max(latestClipEndSec(session), 4));
    const p = session.project;
    const customScale = p.customScale !== null ? normalizedCustomScale(p.customScale) : null;
    const notes = p.notesMarkdown;
    const assets = structuredClone(p.notebookAssets);
    const fields = {
        baseScale: normalizeScaleKey(p.baseScale),
        useCustomScale: p.useCustomScale,
        beatsPerBar: normalizeBeatsPerBar(p.beatsPerBar),
        denominator: isValidDenominator(p.timeSignatureDenominator)
            ? p.timeSignatureDenominator
            : 4,
        gridSize: normalizeGridSize(p.gridSize),
        algorithm: p.stretchAlgorithmOverride ?? session.settings.defaultStretchAlgorithm,
        mel: p.hifiganMelStretchOverride ?? session.settings.defaultHifiganMelStretch,
        saveUndoHistory: p.saveUndoHistory,
    };
    const saved = await prepareTimelineForProjectSave(session.host.fs, tl, projectPath);
    return {
        version: CURRENT_PROJECT_FILE_VERSION,
        name: projectName,
        notes_markdown: notes,
        notebook_assets: assets,
        timeline: saved,
        base_scale: fields.baseScale,
        beats_per_bar: fields.beatsPerBar,
        time_signature_denominator: fields.denominator,
        grid_size: fields.gridSize,
        use_custom_scale: fields.useCustomScale && customScale !== null,
        custom_scale: customScale,
        media_registry: [],
        synth_config: {
            ...(typeDefault("SynthConfig") as SynthConfig),
            stretch_algorithm_override: fields.algorithm,
            hifigan_mel_stretch_override: fields.mel,
        },
        save_undo_history: fields.saveUndoHistory,
    };
}

/** `save_project_to_path_inner`: write the file, then mark clean if nothing changed meanwhile. */
async function saveProjectToPathInner(
    session: Session,
    projectPath: string,
): Promise<TimelineStatePayload> {
    const fs = session.host.fs;
    const name = projectNameFromPath(fs, projectPath);
    pruneNotebookAssets(session);
    const savedVersion = session.timelineVersion;
    const savedContent = projectContentFingerprint(session);
    const pf = await buildProjectFileSnapshot(session, projectPath, name);
    const bytes = serializeProjectFileForPath(fs, pf, projectPath);
    await fs.writeFileAtomic(projectPath, bytes);
    const p = session.project;
    p.name = name;
    p.path = projectPath;
    if (
        session.timelineVersion === savedVersion &&
        projectContentFingerprint(session) === savedContent
    )
        p.dirty = false;
    p.recent = [projectPath, ...p.recent.filter((x) => x !== projectPath)].slice(0, 10);
    session.updateWindowTitle();
    return withProject(session);
}

/**
 * `link_bridge::project_content_fingerprint`: the project-record fields a save writes, so an
 * edit made while the file was being written keeps the project dirty.
 */
function projectContentFingerprint(session: Session): string {
    const p = session.project;
    return JSON.stringify([
        p.notesMarkdown,
        p.notebookAssets,
        p.baseScale,
        p.useCustomScale,
        p.customScale,
        p.beatsPerBar,
        p.timeSignatureDenominator,
        p.gridSize,
        p.stretchAlgorithmOverride,
        p.hifiganMelStretchOverride,
        p.saveUndoHistory,
    ]);
}

/** The JSON reply of the save commands. */
export type SaveProjectReply = Record<string, unknown> & { ok: boolean };

/** `save_project_to_path`. */
export async function saveProjectToPath(
    session: Session,
    projectPath: string,
    notesMarkdown: string | null,
    force: boolean | null,
    format: string | null,
): Promise<SaveProjectReply> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    if (notesMarkdown !== null) session.project.notesMarkdown = notesMarkdown;
    let requested: ProjectSaveFormat;
    if (format !== null) {
        const parsed = parseSaveFormat(format);
        if (parsed === null) return { ok: false, error: PROJECT_ERROR.unsupportedProjectFormat };
        requested = parsed;
    } else {
        requested = saveFormatFromPath(ops, projectPath);
    }
    const resolved = resolveProjectSavePath(ops, projectPath, requested);
    if (!resolved.ok) return { ok: false, error: resolved.error };
    const path = resolved.path;
    if (requested === "zip") {
        return { ok: false, error: "zip archives are not supported by the TS backend yet" };
    }
    if (!force) {
        const existing = await detectSaveTargetVersion(session, path);
        if (existing !== null && existing !== CURRENT_PROJECT_FILE_VERSION) {
            return {
                ok: false,
                canceled: false,
                versionConflict: true,
                path,
                format: requested,
                existingVersion: existing,
                currentVersion: CURRENT_PROJECT_FILE_VERSION,
                existingIsNewer: existing > CURRENT_PROJECT_FILE_VERSION,
            };
        }
    }
    try {
        const timeline = await saveProjectToPathInner(session, path);
        return { ok: true, canceled: false, path, timeline };
    } catch (err) {
        return { ok: false, error: (err as Error).message };
    }
}

/** `detect_save_target_version_conflict`: the version of an existing project file there. */
async function detectSaveTargetVersion(session: Session, path: string): Promise<number | null> {
    const fs = session.host.fs;
    const ext = new PathOps(fs.flavor).extension(path)?.toLowerCase();
    if (ext !== "hshp" && ext !== "hsp" && ext !== "json") return null;
    if (!(await fs.exists(path))) return null;
    const bytes = await readWholeFile(fs, path);
    if (bytes === null || bytes.length === 0) return null;
    return readProjectFileVersion(bytes);
}

/**
 * `save_project`: save to the project's path. Without one the Rust app opens a save dialog;
 * here the reply says so (`needsPath`) and the caller picks a path first.
 */
export async function saveProject(
    session: Session,
    notesMarkdown: string | null,
): Promise<SaveProjectReply> {
    if (notesMarkdown !== null) session.project.notesMarkdown = notesMarkdown;
    const path = session.project.path;
    if (path === null) return { ok: false, canceled: true, needsPath: true };
    const ops = new PathOps(session.host.fs.flavor);
    return saveProjectToPath(session, path, null, null, saveFormatFromPath(ops, path));
}

/** `set_project_notes`. */
export function setProjectNotes(session: Session, notesMarkdown: string): SaveProjectReply {
    session.setNotesMarkdown(notesMarkdown);
    return { ok: true, project: session.projectMetaPayload() };
}
