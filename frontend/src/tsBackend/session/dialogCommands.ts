/**
 * Port of the file dialog commands (`commands/dialogs.rs`, `platform/dialog.rs`) and the
 * dialog side of the project commands (`open_project_dialog`, `pick_project_save_path`,
 * `save_project_as`, `list_projects` and the mobile branch of `save_project`).
 *
 * The pickers belong to the host (`SessionHost.dialogs`): a native box on desktop, the
 * system picker plus the copy into the workspace on mobile. A host without one answers as
 * if the user cancelled.
 */

import { base64Encode } from "../kernel/base64.ts";
import { PathOps, readWholeFile } from "../kernel/host.ts";
import {
    PROJECT_ERROR,
    parseSaveFormat,
    saveFormatFromPath,
    saveProjectToPath,
    type ProjectSaveFormat,
    type SaveProjectReply,
} from "./projectCommands.ts";
import type { Session } from "./session.ts";

type Reply = Record<string, unknown>;

/** `ImportTarget`: where mobile files a picked file (ignored on desktop). */
export type ImportTarget = "media" | "document";

export interface DialogFilter {
    name: string;
    extensions: string[];
}

/** `platform::dialog::FileDialog`: the request, stored flat. */
export interface DialogRequest {
    filters: DialogFilter[];
    title?: string;
    directory?: string;
    fileName?: string;
    importTarget?: ImportTarget;
}

/** The pickers and mobile locations of the host. Each picker gives `null` on cancel. */
export interface HostDialogs {
    pickFile?(req: DialogRequest): Promise<string | null>;
    pickFiles?(req: DialogRequest): Promise<string[] | null>;
    /** Mobile hosts answer with their export directory. */
    pickFolder?(req: DialogRequest): Promise<string | null>;
    /** Mobile hosts answer with `<export dir>/<file name>`. */
    saveFile?(req: DialogRequest): Promise<string | null>;
    /**
     * `platform::native::pick_files`: the system picker's cache copies (empty on cancel);
     * rejects with the error text.
     */
    pickNativeFiles?(extensions: string[], multiple: boolean): Promise<string[]>;
    /**
     * `platform::dialog::save_output_to_location`: the saved document's name, `null` on
     * cancel; rejects with the error text. Absent on desktop, which has its own save box.
     */
    saveToLocation?(source: string, name: string): Promise<string | null>;
    /** `platform::paths::media_root`: the mobile workspace root. */
    mediaRoot?: string;
    /** `platform::paths::projects_dir`: the project library. */
    projectsDir?: string;
}

/** `MEDIA_DIALOG_EXTENSIONS`. */
export const MEDIA_DIALOG_EXTENSIONS = [
    "wav", "flac", "mp3", "ogg", "oga", "opus", "aac", "m4a", "aif", "aiff", "wma", "ac3", "eac3",
    "ape", "wv", "mp2", "mpa", "dts", "amr", "mp4", "m4v", "mov", "mkv", "webm", "avi", "flv",
    "wmv", "ts", "mts", "m2ts", "vob", "mpg", "mpeg", "3gp", "3g2", "ogv", "rm", "rmvb",
]; // prettier-ignore

const MEDIA_FILTER: DialogFilter = { name: "Media Files", extensions: MEDIA_DIALOG_EXTENSIONS };
/** `file_types::MIDI`. */
const MIDI_FILTER: DialogFilter = { name: "MIDI File", extensions: ["mid", "midi"] };
/** The filters of the open and import project boxes. */
export const PROJECT_FILTERS: DialogFilter[] = [
    { name: "HiFiShifter Project", extensions: ["hshp", "hsp"] },
    { name: "HiFiShifter Backup Project", extensions: ["hshp-bak", "hsp-bak"] },
    { name: "JSON Project", extensions: ["json"] },
];

const SAVE_FORMATS: ProjectSaveFormat[] = ["hshp", "json", "zip"];
const SAVE_FILTER: Record<ProjectSaveFormat, DialogFilter> = {
    hshp: { name: "HiFiShifter Project", extensions: ["hshp", "hsp"] },
    json: { name: "JSON Project", extensions: ["json"] },
    zip: { name: "Archive Zip", extensions: ["zip"] },
};

const canceled = (): Reply => ({ ok: true, canceled: true });
const picked = (path: string): Reply => ({ ok: true, canceled: false, path });

function dialogs(session: Session): HostDialogs {
    return session.host.dialogs ?? {};
}

/** `platform::is_mobile`. */
export function isMobile(session: Session): boolean {
    const os = session.host.platform?.os;
    return os === "android" || os === "ios";
}

/** `FileDialog::pick_file`, answered as `{ok, canceled, path}`. */
export async function pickWith(session: Session, req: DialogRequest): Promise<Reply> {
    const path = (await dialogs(session).pickFile?.(req)) ?? null;
    return path === null ? canceled() : picked(path);
}

async function saveWith(session: Session, req: DialogRequest): Promise<Reply> {
    const path = (await dialogs(session).saveFile?.(req)) ?? null;
    return path === null ? canceled() : picked(path);
}

/** `open_audio_dialog`. */
export function openAudioDialog(session: Session): Promise<Reply> {
    return pickWith(session, { filters: [MEDIA_FILTER], importTarget: "media" });
}

/** `open_audio_dialog_for_source`: browse from the missing file's folder, preset its name. */
export async function openAudioDialogForSource(
    session: Session,
    sourcePath: string,
    dialogTitle: string,
): Promise<Reply> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    const source = sourcePath.trim();
    const req: DialogRequest = { filters: [MEDIA_FILTER], importTarget: "media" };
    const parent = ops.parent(source);
    // `Path::is_dir`: there and not a file.
    if (parent !== null && (await fs.exists(parent)) && !(await fs.isFile(parent)))
        req.directory = parent;
    const name = ops.fileName(source);
    if (name !== null) req.fileName = name;
    const title = dialogTitle.trim();
    if (title !== "") req.title = title;
    return pickWith(session, req);
}

/** `open_audio_dialog_multi`. */
export async function openAudioDialogMulti(session: Session): Promise<Reply> {
    const paths = await dialogs(session).pickFiles?.({
        filters: [MEDIA_FILTER],
        importTarget: "media",
    });
    // Mobile drops an empty pick (every copy failed) to a cancel.
    if (paths === undefined || paths === null || (isMobile(session) && paths.length === 0))
        return canceled();
    return { ok: true, canceled: false, paths };
}

/** `pick_output_path`. */
export function pickOutputPath(session: Session): Promise<Reply> {
    return saveWith(session, {
        filters: [{ name: "WAV", extensions: ["wav"] }],
        fileName: "output.wav",
    });
}

/** `pick_directory`: on mobile, the workspace root (where the file browser starts). */
export async function pickDirectory(session: Session): Promise<Reply> {
    const d = dialogs(session);
    if (isMobile(session)) {
        const root = d.mediaRoot;
        if (root === undefined)
            return {
                ok: false,
                canceled: false,
                error: "workspace root unavailable on this surface",
            };
        try {
            await session.host.fs.createDirAll?.(root);
        } catch (err) {
            return { ok: false, canceled: false, error: errorText(err) };
        }
        return picked(root);
    }
    const path = (await d.pickFolder?.({ filters: [] })) ?? null;
    return path === null ? canceled() : picked(path);
}

/** `open_midi_dialog`. */
export function openMidiDialog(session: Session): Promise<Reply> {
    return pickWith(session, { filters: [MIDI_FILTER], importTarget: "document" });
}

/** `pick_midi_output_path`. */
export function pickMidiOutputPath(session: Session): Promise<Reply> {
    return saveWith(session, { filters: [MIDI_FILTER], fileName: "export.mid" });
}

function errorText(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
}

/** `pick_files_bytes`: the picked files as base64 (mobile's `<input type="file">`). */
export async function pickFilesBytes(
    session: Session,
    extensions: string[],
    multiple: boolean,
    maxBytes: number | null,
): Promise<Reply> {
    const limit = maxBytes ?? 8 * 1024 * 1024;
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    let paths: string[];
    try {
        paths = (await dialogs(session).pickNativeFiles?.(extensions, multiple)) ?? [];
    } catch (err) {
        return { ok: false, canceled: false, error: errorText(err) };
    }
    if (paths.length === 0) return { ok: true, canceled: true, files: [] };
    const files: Reply[] = [];
    for (const path of paths) {
        const stat = await fs.stat(path);
        if (stat === null)
            return { ok: false, canceled: false, error: `cannot read ${path}: not found` };
        if (stat.size > limit)
            return {
                ok: false,
                canceled: false,
                error: `the selected file is too large (${stat.size} bytes, limit ${limit})`,
            };
        const bytes = await readWholeFile(fs, path);
        if (bytes === null)
            return { ok: false, canceled: false, error: `cannot read ${path}: not found` };
        files.push({ name: ops.fileName(path) ?? "import", base64: base64Encode(bytes) });
        // The cache copy is in memory now; reclaim it.
        await fs.deleteFile?.(path).catch(() => undefined);
    }
    return { ok: true, canceled: false, files };
}

/** `save_output_to_location`: hand a written file to the place the user picks (mobile). */
export async function saveOutputToLocation(session: Session, path: string): Promise<Reply> {
    const fs = session.host.fs;
    const source = path.trim();
    if (!(await fs.isFile(source))) return { ok: false, error: "the file no longer exists" };
    const save = dialogs(session).saveToLocation;
    let name: string | null = null;
    if (save !== undefined && isMobile(session)) {
        try {
            name = await save(source, new PathOps(fs.flavor).fileName(source) ?? "output");
        } catch (err) {
            return { ok: false, canceled: false, error: errorText(err) };
        }
    }
    if (name !== null) return { ok: true, canceled: false, name };
    return isMobile(session)
        ? { ok: true, canceled: true }
        : { ok: true, canceled: false, skipped: true };
}

// ── projects ───────────────────────────────────────────────────────────────────────────

/** `open_project_dialog`. */
export function openProjectDialog(session: Session): Promise<Reply> {
    return pickWith(session, { filters: PROJECT_FILTERS, importTarget: "document" });
}

/** `default_project_save_name`. */
function defaultProjectSaveName(session: Session): string {
    const name = session.project.name;
    return name.trim() === "" ? "Untitled" : name;
}

/** `resolve_save_dialog_format`: `undefined` for an unknown format. */
function resolveSaveDialogFormat(raw: string | null): ProjectSaveFormat | null | undefined {
    if (raw === null) return null;
    return parseSaveFormat(raw) ?? undefined;
}

/** `project_save_dialog`: every savable format, or only the preset one. */
function projectSaveDialog(
    session: Session,
    format: ProjectSaveFormat | null,
    defaultName: string,
): DialogRequest {
    const ops = new PathOps(session.host.fs.flavor);
    const stem = ops.fileStem(defaultName) ?? "Untitled";
    const filters = (format === null ? SAVE_FORMATS : [format]).map((f) => SAVE_FILTER[f]);
    return { filters, fileName: `${stem}.${format ?? "hshp"}` };
}

/** `pick_project_save_path`. */
export async function pickProjectSavePath(
    session: Session,
    format: string | null,
    defaultName: string | null,
): Promise<Reply> {
    const resolved = resolveSaveDialogFormat(format);
    if (resolved === undefined) return { ok: false, error: PROJECT_ERROR.unsupportedProjectFormat };
    const name =
        defaultName !== null && defaultName.trim() !== ""
            ? defaultName
            : defaultProjectSaveName(session);
    return saveWith(session, projectSaveDialog(session, resolved, name));
}

/** `save_project_as`: the save box, then `save_project_to_path`. */
export async function saveProjectAs(
    session: Session,
    format: string | null,
    notesMarkdown: string | null,
): Promise<SaveProjectReply> {
    if (notesMarkdown !== null) session.project.notesMarkdown = notesMarkdown;
    const defaultName = defaultProjectSaveName(session);
    const resolved = resolveSaveDialogFormat(format);
    if (resolved === undefined) return { ok: false, error: PROJECT_ERROR.unsupportedProjectFormat };
    const path =
        (await dialogs(session).saveFile?.(projectSaveDialog(session, resolved, defaultName))) ??
        null;
    if (path === null) return { ok: true, canceled: true };
    // A preset format stays (a mismatched extension fails in save_project_to_path); without
    // one the extension decides.
    const chosen = resolved ?? saveFormatFromPath(new PathOps(session.host.fs.flavor), path);
    return saveProjectToPath(session, path, null, null, chosen);
}

/** `unique_project_path`: `name.hshp`, then `name (2).hshp` and so on. */
async function uniqueProjectPath(session: Session, dir: string, name: string): Promise<string> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    const sanitized = [...name].map((c) =>
        /\p{Cc}/u.test(c) || '/\\:*?"<>|'.includes(c) ? "_" : c,
    );
    const trimmed = sanitized.join("").trim();
    const stem = trimmed === "" ? "Untitled" : trimmed;
    let candidate = ops.join(dir, `${stem}.hshp`);
    let index = 2;
    while ((await fs.exists(candidate)) && index < 1000) {
        candidate = ops.join(dir, `${stem} (${index}).hshp`);
        index += 1;
    }
    return candidate;
}

/**
 * `save_project` without a project path: mobile saves into the project library, desktop
 * shows the save box. `null` when neither applies here (no library, no save box), so the
 * caller keeps the `needsPath` answer.
 */
export async function saveUnnamedProject(session: Session): Promise<SaveProjectReply | null> {
    const d = dialogs(session);
    if (isMobile(session)) {
        if (d.projectsDir === undefined) return { ok: false, error: "projects dir unavailable" };
        const path = await uniqueProjectPath(
            session,
            d.projectsDir,
            defaultProjectSaveName(session),
        );
        return saveProjectToPath(session, path, null, null, "hshp");
    }
    if (d.saveFile === undefined) return null;
    return saveProjectAs(session, null, null);
}

/** `list_projects`: the library's `.hshp` files from their metadata only, newest first. */
export async function listProjects(session: Session): Promise<Reply> {
    const dir = dialogs(session).projectsDir;
    if (dir === undefined) return { ok: false, error: "projects dir unavailable", projects: [] };
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    const current = session.project.path;
    const entries: Array<[number, Reply]> = [];
    for (const entry of (await fs.readDir?.(dir)) ?? []) {
        if (!entry.isFile) continue;
        const path = ops.join(dir, entry.name);
        if (ops.extension(path)?.toLowerCase() !== "hshp") continue;
        const stat = await fs.stat(path);
        // Whole seconds: the host's stat has no finer modification time.
        const modifiedMs = stat?.mtimeSec != null ? stat.mtimeSec * 1000 : 0;
        entries.push([
            modifiedMs,
            {
                path,
                name: ops.fileStem(path) ?? "",
                modifiedAtMs: modifiedMs,
                sizeBytes: stat?.size ?? 0,
                isCurrent: current === path,
            },
        ]);
    }
    // A stable sort, newest first, as `sort_by_key(Reverse)`.
    entries.sort((a, b) => b[0] - a[0]);
    return { ok: true, dir, projects: entries.map(([, v]) => v) };
}
