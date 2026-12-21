/**
 * Port of the file browser commands (`commands/file_browser.rs`, `file_browser_commands.rs`,
 * the reveal and open helpers of `common.rs` / `platform/share.rs`): listing, stat, create,
 * rename, delete, the folder import scan, audio file info and preview, and opening or
 * revealing paths. The search and `transliterate` are stage G4b.
 *
 * What only the machine can do (create, rename, trash, drives, decoding, the file manager)
 * comes from `SessionHost.files`; a command whose host part is missing fails the way the Rust
 * command fails on a host without that facility.
 */

import { base64Encode } from "../kernel/base64.ts";
import {
    collectFolderMedia,
    isDir,
    isHiddenEntry,
    VIRTUAL_COMPUTER_PATH,
    type CollectFolderMediaOptions,
    type FolderMediaScan,
} from "../kernel/folderScan.ts";
import { PathOps } from "../kernel/host.ts";
import { isMobile } from "./dialogCommands.ts";
import type { Session } from "./session.ts";

type Reply = Record<string, unknown>;

/** `media::MediaAudioStream`. */
export interface MediaAudioStream {
    index: number;
    title: string | null;
    language: string | null;
    codec: string;
    sampleRate: number;
    channels: number;
    durationSec: number;
}

/** The machine side of the file browser. */
export interface HostFileOps {
    /** `GetLogicalDriveStringsW`: drive roots (`C:\`); absent off Windows (no drives level). */
    logicalDrives?(): Promise<string[]>;
    /** `std::fs::create_dir`; rejects with the error text. */
    createDir?(path: string): Promise<void>;
    /** `std::fs::rename`; rejects with the error text. */
    rename?(from: string, to: string): Promise<void>;
    /** `platform::trash::delete` (mobile hosts delete for good); rejects with the error text. */
    trash?(path: string): Promise<void>;
    /** `remove_dir_all` / `remove_file`; rejects with the error text. */
    remove?(path: string, isDir: boolean): Promise<void>;
    /** `symlink_metadata`: `null` when the path is missing (links are not followed). */
    symlinkStat?(path: string): Promise<{ isDir: boolean } | null>;
    /** `app_owned_dirs` beyond the config directory: logs, render cache, temp `hifishifter`. */
    appOwnedDirs?: string[];
    /** `opener().reveal_items_in_dir`; rejects with the error text. */
    revealItems?(files: string[]): Promise<void>;
    /** `media::decode_media_audio_prefix_f32`: interleaved PCM; rejects with the error text. */
    decodeAudioPrefix?(
        path: string,
        maxFrames: number,
    ): Promise<{ sampleRate: number; channels: number; samples: Float32Array }>;
    /** `media::list_audio_streams`; rejects with the error text. */
    listAudioStreams?(path: string): Promise<MediaAudioStream[]>;
}

/** `ErrorCode` strings of the write operations. */
const CODE = {
    emptyName: "empty_name",
    invalidName: "invalid_name",
    virtualPath: "virtual_path",
    protectedPath: "protected_path",
    nameExists: "name_exists",
    notFound: "not_found",
} as const;

/** `FileEntry`. */
export interface FileEntry {
    name: string;
    path: string;
    isDir: boolean;
    size: number | null;
    extension: string | null;
    modifiedTime: number | null;
}

function files(session: Session): HostFileOps {
    return session.host.files ?? {};
}

function errorText(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
}

/** Rust `str::to_lowercase` (Unicode). */
const lower = (s: string) => s.toLowerCase();
const byString = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);

/** `list_directory`: directories first, then by lowercase name. Rejects as `Err`. */
export async function listDirectory(
    session: Session,
    dirPath: string,
    includeHidden: boolean,
): Promise<FileEntry[]> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    if (dirPath === VIRTUAL_COMPUTER_PATH) {
        const roots = (await files(session).logicalDrives?.()) ?? [];
        return roots.map((root) => ({
            name: root.replace(/\\+$/, ""),
            path: root,
            isDir: true,
            size: null,
            extension: null,
            modifiedTime: null,
        }));
    }
    if (!(await isDir(fs, dirPath))) throw new Error(`Not a directory: ${dirPath}`);
    const listed = await fs.readDir?.(dirPath);
    if (listed === undefined || listed === null) throw new Error(`cannot read ${dirPath}`);
    const entries: FileEntry[] = [];
    for (const entry of listed) {
        if (!includeHidden && isHiddenEntry(entry)) continue;
        const path = ops.join(dirPath, entry.name);
        entries.push({
            name: entry.name,
            path,
            isDir: entry.isDir,
            size: entry.isDir ? null : (entry.size ?? (await fs.stat(path))?.size ?? 0),
            extension: entry.isDir ? null : (ops.extension(path)?.toLowerCase() ?? null),
            modifiedTime: entry.modifiedSec ?? (await fs.stat(path))?.mtimeSec ?? null,
        });
    }
    entries.sort((a, b) =>
        a.isDir !== b.isDir ? (a.isDir ? -1 : 1) : byString(lower(a.name), lower(b.name)),
    );
    return entries;
}

const RESERVED = new Set([
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
]); // prettier-ignore

/** `validate_entry_name`: the trimmed name, or the error code. */
export function validateEntryName(
    name: string,
): { ok: true; name: string } | { ok: false; error: string } {
    const trimmed = name.trim();
    if (trimmed === "") return { ok: false, error: CODE.emptyName };
    if (trimmed === "." || trimmed === "..") return { ok: false, error: CODE.invalidName };
    if (/[/\\:*?"<>|\0]/.test(trimmed)) return { ok: false, error: CODE.invalidName };
    const stem = trimmed.split(".")[0];
    if (RESERVED.has(stem.replace(/[a-z]/g, (c) => c.toUpperCase())))
        return { ok: false, error: CODE.invalidName };
    if (trimmed.endsWith(".") || trimmed.endsWith(" "))
        return { ok: false, error: CODE.invalidName };
    return { ok: true, name: trimmed };
}

/** `is_inside_app_dirs`: the config directory and the host's app-owned directories. */
async function isInsideAppDirs(session: Session, path: string): Promise<boolean> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    const canon = async (p: string) => (await fs.canonicalize?.(p)) ?? p;
    const target = await canon(path);
    const dirs = [
        ...(session.host.configDir !== undefined ? [session.host.configDir] : []),
        ...(files(session).appOwnedDirs ?? []),
    ];
    for (const candidate of dirs) {
        if (ops.stripPrefix(target, await canon(candidate)) !== null) return true;
    }
    return false;
}

/** `create_directory`: the new directory's path. Rejects with the error code. */
export async function createDirectory(
    session: Session,
    parentDir: string,
    name: string,
): Promise<string> {
    const fs = session.host.fs;
    if (parentDir === VIRTUAL_COMPUTER_PATH) throw new Error(CODE.virtualPath);
    const valid = validateEntryName(name);
    if (!valid.ok) throw new Error(valid.error);
    if (!(await isDir(fs, parentDir))) throw new Error(`Not a directory: ${parentDir}`);
    if (await isInsideAppDirs(session, parentDir)) throw new Error(CODE.protectedPath);
    const target = new PathOps(fs.flavor).join(parentDir, valid.name);
    if (await fs.exists(target)) throw new Error(CODE.nameExists);
    const create = files(session).createDir;
    if (create === undefined) throw new Error("creating directories is not supported here");
    try {
        await create(target);
    } catch (err) {
        throw new Error(errorText(err), { cause: err });
    }
    return target;
}

/** `rename_path`: the new path. Rejects with the error code. */
export async function renamePath(session: Session, path: string, newName: string): Promise<string> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    if (!(await fs.exists(path))) throw new Error(CODE.notFound);
    if (await isInsideAppDirs(session, path)) throw new Error(CODE.protectedPath);
    const valid = validateEntryName(newName);
    if (!valid.ok) throw new Error(valid.error);
    const parent = ops.parent(path);
    if (parent === null) throw new Error("cannot rename a root path");
    const target = ops.join(parent, valid.name);
    // `Path ==` compares components.
    if (ops.components(target).join("\0") === ops.components(path).join("\0")) return path;
    if (await fs.exists(target)) throw new Error(CODE.nameExists);
    const rename = files(session).rename;
    if (rename === undefined) throw new Error("renaming is not supported here");
    try {
        await rename(path, target);
    } catch (err) {
        throw new Error(errorText(err), { cause: err });
    }
    return target;
}

/** `delete_paths`: to the recycle bin, or for good with `permanent`. */
export async function deletePaths(
    session: Session,
    paths: readonly string[],
    permanent: boolean,
): Promise<Reply> {
    const fs = session.host.fs;
    const host = files(session);
    let deleted = 0;
    const errors: string[] = [];
    for (const raw of paths) {
        const trimmed = raw.trim();
        if (trimmed === "" || trimmed === VIRTUAL_COMPUTER_PATH) continue;
        if (!(await fs.exists(trimmed))) {
            errors.push(`not found: ${trimmed}`);
            continue;
        }
        if (await isInsideAppDirs(session, trimmed)) {
            errors.push(`protected path: ${trimmed}`);
            continue;
        }
        try {
            if (permanent) {
                if (host.remove === undefined) throw new Error("deleting is not supported here");
                await host.remove(trimmed, await isDir(fs, trimmed));
            } else {
                if (host.trash === undefined)
                    throw new Error("the recycle bin is not supported here");
                await host.trash(trimmed);
            }
            deleted += 1;
        } catch (err) {
            errors.push(`${trimmed}: ${errorText(err)}`);
        }
    }
    return errors.length === 0
        ? { ok: true, deleted }
        : { ok: false, deleted, error: errors.join("; ") };
}

/** `stat_paths`: existence and kind, links not followed. */
export async function statPaths(
    session: Session,
    paths: readonly string[],
): Promise<Array<{ path: string; exists: boolean; isDir: boolean }>> {
    const fs = session.host.fs;
    const stat = files(session).symlinkStat;
    const out = [];
    for (const raw of paths) {
        const path = raw.trim();
        if (stat !== undefined) {
            const s = await stat(path);
            out.push({ path, exists: s !== null, isDir: s?.isDir ?? false });
        } else {
            const exists = await fs.exists(path);
            out.push({ path, exists, isDir: exists && !(await fs.isFile(path)) });
        }
    }
    return out;
}

/** `collect_folder_media` (the kernel scan over the session's file system). */
export function collectFolderMediaCommand(
    session: Session,
    dirs: readonly string[],
    options: CollectFolderMediaOptions | null,
): Promise<FolderMediaScan> {
    return collectFolderMedia(session.host.fs, dirs, options);
}

/** `get_audio_file_info`. Rejects as `Err`. */
export async function getAudioFileInfo(session: Session, filePath: string): Promise<Reply> {
    const fs = session.host.fs;
    if (!(await fs.isFile(filePath))) throw new Error(`Not a file: ${filePath}`);
    const info = (await fs.audioInfo?.(filePath, 0)) ?? null;
    if (info === null) throw new Error(`Failed to read audio info: ${filePath}`);
    // `read_channel_count`: the header's count, else stereo.
    const channels = (await fs.audioHeader?.(filePath))?.channels ?? 2;
    return {
        sampleRate: info.sample_rate,
        channels,
        durationSec: info.duration_sec,
        totalFrames: info.total_frames,
    };
}

/** `read_audio_preview`: the first `maxFrames` frames as f32 LE base64. Rejects as `Err`. */
export async function readAudioPreview(
    session: Session,
    filePath: string,
    maxFrames: number | null,
): Promise<Reply> {
    if (!(await session.host.fs.isFile(filePath))) throw new Error(`Not a file: ${filePath}`);
    const decode = files(session).decodeAudioPrefix;
    if (decode === undefined) throw new Error(`cannot decode ${filePath}`);
    const max = maxFrames ?? 480_000;
    let decoded;
    try {
        decoded = await decode(filePath, max);
    } catch (err) {
        throw new Error(errorText(err), { cause: err });
    }
    const channels = Math.max(decoded.channels, 1);
    const frames = Math.min(Math.floor(decoded.samples.length / channels), max);
    const samples = decoded.samples.subarray(0, frames * channels);
    const bytes = new Uint8Array(samples.length * 4);
    const view = new DataView(bytes.buffer);
    samples.forEach((v, i) => view.setFloat32(i * 4, v, true));
    return {
        sampleRate: decoded.sampleRate,
        channels: decoded.channels,
        pcmBase64: base64Encode(bytes),
    };
}

/** `get_media_audio_streams`. Rejects as `Err`. */
export async function getMediaAudioStreams(
    session: Session,
    filePath: string,
): Promise<MediaAudioStream[]> {
    if (!(await session.host.fs.isFile(filePath))) throw new Error(`Not a file: ${filePath}`);
    const list = files(session).listAudioStreams;
    if (list === undefined) throw new Error(`cannot probe ${filePath}`);
    try {
        return await list(filePath);
    } catch (err) {
        throw new Error(errorText(err), { cause: err });
    }
}

/** `open_path_with_default_app` (app-owned directories refused). */
export async function openPathWithDefaultApp(session: Session, path: string): Promise<Reply> {
    if (await isInsideAppDirs(session, path)) return { ok: false, error: CODE.protectedPath };
    const trimmed = path.trim();
    if (trimmed === "") return { ok: false, error: "empty path" };
    const opened = (await session.host.platform?.openPath?.(trimmed)) ?? {
        ok: false as const,
        error: "no file opener on this host",
    };
    return opened.ok ? { ok: true } : { ok: false, error: `open path failed: ${opened.error}` };
}

/**
 * `platform::share::reveal_or_announce`: highlight files in the file manager (or open the
 * first folder); on mobile only report where they are.
 */
export async function revealPaths(
    session: Session,
    paths: readonly string[],
    emptyError: string,
): Promise<Reply> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    const fileList: string[] = [];
    const dirList: string[] = [];
    for (const raw of paths) {
        const trimmed = raw.trim();
        if (trimmed === "") continue;
        if (await fs.isFile(trimmed)) fileList.push(trimmed);
        else if (await fs.exists(trimmed)) dirList.push(trimmed);
    }
    if (isMobile(session)) {
        const anchor = fileList[0] ?? dirList[0];
        if (anchor === undefined) return { ok: false, error: emptyError };
        const directory = fileList.length > 0 ? (ops.parent(anchor) ?? anchor) : anchor;
        return { ok: true, count: fileList.length, path: anchor, directory, announced: true };
    }
    const open = session.host.platform?.openPath;
    if (fileList.length > 0) {
        try {
            const reveal = files(session).revealItems;
            if (reveal === undefined) throw new Error("no file manager on this host");
            await reveal(fileList);
            return { ok: true, count: fileList.length };
        } catch (err) {
            const parent = ops.parent(fileList[0]);
            if (parent !== null) await open?.(parent);
            return { ok: false, error: `reveal files failed: ${errorText(err)}` };
        }
    }
    if (dirList.length > 0) {
        const opened = (await open?.(dirList[0])) ?? {
            ok: false as const,
            error: "no file opener on this host",
        };
        return opened.ok
            ? { ok: true, path: dirList[0] }
            : { ok: false, error: `open folder failed: ${opened.error}` };
    }
    return { ok: false, error: emptyError };
}
