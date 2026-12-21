/**
 * Port of `folder_scan.rs`: "import folder" expands directories into media files grouped by
 * directory (labels `Top`, `Top/Sub`), with caps on files, entries and depth.
 */

import { isMediaExtension } from "./interchange/common.ts";
import { PathOps, type DirEntry, type HostFs } from "./host.ts";

/** `VIRTUAL_COMPUTER_PATH`: the file browser's "This PC" level, never a real directory. */
export const VIRTUAL_COMPUTER_PATH = "computer://";
export const DEFAULT_MAX_COLLECT_FILES = 20_000;
export const MAX_COLLECT_ENTRIES = 200_000;
export const MAX_COLLECT_DEPTH = 32;

export interface CollectFolderMediaOptions {
    recursive?: boolean;
    includeHidden?: boolean;
    maxFiles?: number | null;
}

export interface FolderMediaGroup {
    dir: string;
    label: string;
    paths: string[];
    hasSubdirs: boolean;
}

export interface FolderMediaScan {
    groups: FolderMediaGroup[];
    totalFiles: number;
    truncated: boolean;
    rejected: Array<{ path: string; reason: string }>;
}

/** `is_hidden_entry`: a leading dot, or the host's hidden / system attribute. */
export function isHiddenEntry(entry: DirEntry): boolean {
    return entry.hidden === true || entry.name.startsWith(".");
}

/** `Path::is_dir`, from what `HostFs` knows: there and not a file. */
export async function isDir(fs: HostFs, path: string): Promise<boolean> {
    return (await fs.exists(path)) && !(await fs.isFile(path));
}

/** `reject_reason`. */
async function rejectReason(fs: HostFs, ops: PathOps, path: string): Promise<string | null> {
    if (path === VIRTUAL_COMPUTER_PATH) return "virtual_path";
    if (!(await fs.exists(path))) return "not_found";
    if (await fs.isFile(path)) return "not_a_directory";
    if (ops.parent(path) === null) return "drive_root";
    return null;
}

interface ScanState {
    groups: FolderMediaGroup[];
    totalFiles: number;
    truncated: boolean;
    maxFiles: number;
    includeHidden: boolean;
    recursive: boolean;
    entriesVisited: number;
    visited: Set<string>;
}

const full = (s: ScanState) =>
    s.totalFiles >= s.maxFiles || s.entriesVisited >= MAX_COLLECT_ENTRIES;

/** Rust `str::to_lowercase` for sorting (Unicode lower case). */
const lower = (s: string) => s.toLowerCase();

/** `collect_folder_group`. */
async function collectGroup(
    fs: HostFs,
    ops: PathOps,
    dir: string,
    label: string,
    depth: number,
    state: ScanState,
): Promise<void> {
    if (full(state) || depth >= MAX_COLLECT_DEPTH) {
        state.truncated = true;
        return;
    }
    const key = fs.canonicalize === undefined ? dir : await fs.canonicalize(dir);
    if (key === null || state.visited.has(key)) return;
    state.visited.add(key);
    const entries = (await fs.readDir?.(dir)) ?? null;
    if (entries === null) return;

    let paths: string[] = [];
    const subdirs: Array<[string, string]> = [];
    for (const entry of entries) {
        if (full(state)) {
            state.truncated = true;
            break;
        }
        state.entriesVisited += 1;
        if (!state.includeHidden && isHiddenEntry(entry)) continue;
        const path = ops.join(dir, entry.name);
        if (entry.isDir) subdirs.push([entry.name, path]);
        else if (isMediaExtension(path, ops)) paths.push(path);
    }

    const remaining = Math.max(0, state.maxFiles - state.totalFiles);
    if (paths.length > remaining) {
        paths = paths.slice(0, remaining);
        state.truncated = true;
    }
    state.totalFiles += paths.length;

    // `sort_by_key(to_lowercase)` is stable: equal keys keep the listing order.
    subdirs.sort((a, b) => {
        const x = lower(a[0]);
        const y = lower(b[0]);
        return x < y ? -1 : x > y ? 1 : 0;
    });
    state.groups.push({ dir, label, paths, hasSubdirs: subdirs.length > 0 });
    if (!state.recursive) return;
    for (const [name, path] of subdirs)
        await collectGroup(fs, ops, path, `${label}/${name}`, depth + 1, state);
}

/** `collect_folder_media`. */
export async function collectFolderMedia(
    fs: HostFs,
    dirs: readonly string[],
    options: CollectFolderMediaOptions | null,
): Promise<FolderMediaScan> {
    const ops = new PathOps(fs.flavor);
    const requested = options?.maxFiles ?? DEFAULT_MAX_COLLECT_FILES;
    const state: ScanState = {
        groups: [],
        totalFiles: 0,
        truncated: false,
        maxFiles: Math.min(Math.max(requested, 1), MAX_COLLECT_ENTRIES),
        includeHidden: options?.includeHidden ?? false,
        recursive: options?.recursive ?? false,
        entriesVisited: 0,
        visited: new Set(),
    };
    const rejected: Array<{ path: string; reason: string }> = [];
    for (const raw of dirs) {
        const trimmed = raw.trim();
        if (trimmed === "") continue;
        const reason = await rejectReason(fs, ops, trimmed);
        if (reason !== null) {
            rejected.push({ path: trimmed, reason });
            continue;
        }
        const label = ops.fileName(trimmed) ?? trimmed;
        // Each dragged directory gets its own visited set.
        state.visited.clear();
        await collectGroup(fs, ops, trimmed, label, 0, state);
    }
    return {
        groups: state.groups,
        totalFiles: state.totalFiles,
        truncated: state.truncated,
        rejected,
    };
}
