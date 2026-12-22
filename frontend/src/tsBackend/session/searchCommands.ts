/**
 * Port of the file browser search (`search_files_recursive` in `commands/file_browser.rs`) and
 * the `transliterate` command (`file_browser_commands.rs`, `search::transliterate_batch`).
 *
 * The walk is one pass with two channels (files, and directories when asked); it collects up to
 * four times the cap before ranking so the result does not depend on listing order, and stops at
 * a visit budget so a near-miss directory search cannot walk a whole huge tree.
 */

import { isDir, isHiddenEntry } from "../kernel/folderScan.ts";
import { PathOps, type HostFs } from "../kernel/host.ts";
import {
    makeQuery,
    MAX_DIR_RESULTS,
    matchOptions,
    matchTranslit,
    maxResultsOf,
    parseSearchOptions,
    SCORE_LITERAL,
    transliterateBatch,
    type MatchInfo,
    type MatchOptions,
    type Query,
    type SearchMode,
    type TranslitResult,
} from "../kernel/search/matcher.ts";
import { translit, type TranslitOptions } from "../kernel/search/translit.ts";
import type { FileEntry } from "./fileBrowserCommands.ts";
import type { Session } from "./session.ts";

/** `FileEntry` with the search's `matchInfo` (left out when there is none). */
export type SearchEntry = FileEntry & { matchInfo?: MatchInfo };

const SEARCH_OVERSCAN = 4;
const MAX_SEARCH_DEPTH = 32;

type NameMatcher =
    | { kind: "all" }
    | { kind: "legacy"; queryLower: string }
    | { kind: "translit"; query: Query; mode: SearchMode; opts: TranslitOptions };

/** `NameMatcher::new`: `off` keeps the plain lowercase substring path of old. */
function nameMatcher(rawQuery: string, options: MatchOptions): NameMatcher {
    const trimmed = rawQuery.trim();
    if (trimmed === "") return { kind: "all" };
    if (options.mode === "off") return { kind: "legacy", queryLower: rawQuery.toLowerCase() };
    return {
        kind: "translit",
        query: makeQuery(trimmed, options),
        mode: options.mode,
        opts: options.translit,
    };
}

/** `NameMatcher::score`: `[tier score, explanation]` on a hit. */
function score(matcher: NameMatcher, stem: string): [number, MatchInfo | null] | null {
    switch (matcher.kind) {
        case "all":
            return [0, null];
        case "legacy":
            return stem.toLowerCase().includes(matcher.queryLower) ? [SCORE_LITERAL, null] : null;
        case "translit": {
            const info = matchTranslit(translit(stem, matcher.opts), matcher.query, matcher.mode);
            return info === null ? null : [info.score, info];
        }
    }
}

interface Scored {
    score: number;
    nameLower: string;
    entry: SearchEntry;
}

/** Rust `str` order: by code point (UTF-8 bytes), not UTF-16 unit. */
function byCodePoint(a: string, b: string): number {
    const x = [...a];
    const y = [...b];
    for (let i = 0; i < Math.min(x.length, y.length); i++) {
        const d = (x[i].codePointAt(0) ?? 0) - (y[i].codePointAt(0) ?? 0);
        if (d !== 0) return d;
    }
    return x.length - y.length;
}

/** `Ord for Scored`, best first: score down, then lowercase name, then path. */
const rank = (a: Scored, b: Scored) =>
    b.score - a.score ||
    byCodePoint(a.nameLower, b.nameLower) ||
    byCodePoint(a.entry.path, b.entry.path);

interface Collector {
    matcher: NameMatcher;
    files: Scored[];
    dirs: Scored[];
    fileStopAt: number;
    dirStopAt: number;
    visitBudget: number;
    visits: number;
    includeDirs: boolean;
    includeHidden: boolean;
    visited: Set<string>;
}

function saturated(c: Collector): boolean {
    if (c.visits >= c.visitBudget) return true;
    return c.files.length >= c.fileStopAt && (!c.includeDirs || c.dirs.length >= c.dirStopAt);
}

function withMatch(entry: FileEntry, info: MatchInfo | null): SearchEntry {
    return info === null ? entry : { ...entry, matchInfo: info };
}

/** `collect_matching_files`. */
async function collect(fs: HostFs, ops: PathOps, dir: string, c: Collector, depth: number) {
    if (saturated(c) || depth >= MAX_SEARCH_DEPTH) return;
    const key = fs.canonicalize === undefined ? dir : await fs.canonicalize(dir);
    if (key === null || c.visited.has(key)) return;
    c.visited.add(key);
    const entries = (await fs.readDir?.(dir)) ?? null;
    if (entries === null) return;
    for (const entry of entries) {
        if (saturated(c)) break;
        c.visits += 1;
        const name = entry.name;
        if (!c.includeHidden && isHiddenEntry(entry)) continue;
        const path = ops.join(dir, name);
        const modifiedTime = entry.modifiedSec ?? (await fs.stat(path))?.mtimeSec ?? null;
        if (entry.isDir) {
            // Directories match the full name (no extension); files match the stem.
            if (c.includeDirs && c.dirs.length < c.dirStopAt) {
                const hit = score(c.matcher, name);
                if (hit !== null) {
                    const base: FileEntry = {
                        name,
                        path,
                        isDir: true,
                        size: null,
                        extension: null,
                        modifiedTime,
                    };
                    c.dirs.push({
                        score: hit[0],
                        nameLower: name.toLowerCase(),
                        entry: withMatch(base, hit[1]),
                    });
                }
            }
            await collect(fs, ops, path, c, depth + 1);
        } else {
            const hit = score(c.matcher, ops.fileStem(path) ?? "");
            if (hit === null) continue;
            const base: FileEntry = {
                name,
                path,
                isDir: false,
                size: entry.size ?? (await fs.stat(path))?.size ?? null,
                extension: ops.extension(path)?.toLowerCase() ?? null,
                modifiedTime,
            };
            c.files.push({
                score: hit[0],
                nameLower: name.toLowerCase(),
                entry: withMatch(base, hit[1]),
            });
        }
    }
}

/** `search_files_recursive`: directories first, then files, each ranked. Rejects as `Err`. */
export async function searchFilesRecursive(
    session: Session,
    dirPath: string,
    query: string,
    rawOptions: unknown,
): Promise<SearchEntry[]> {
    const fs = session.host.fs;
    if (!(await isDir(fs, dirPath))) throw new Error(`Not a directory: ${dirPath}`);
    const options = parseSearchOptions(rawOptions);
    const max = maxResultsOf(options);
    const c: Collector = {
        matcher: nameMatcher(query, matchOptions(options)),
        files: [],
        dirs: [],
        fileStopAt: max * SEARCH_OVERSCAN,
        dirStopAt: MAX_DIR_RESULTS,
        visitBudget: max * SEARCH_OVERSCAN * SEARCH_OVERSCAN,
        visits: 0,
        includeDirs: options.includeDirs ?? false,
        includeHidden: options.includeHidden ?? false,
        visited: new Set(),
    };
    await collect(fs, new PathOps(fs.flavor), dirPath, c, 0);
    c.files.sort(rank);
    c.dirs.sort(rank);
    return [
        ...c.dirs.slice(0, MAX_DIR_RESULTS).map((s) => s.entry),
        ...c.files.slice(0, max).map((s) => s.entry),
    ];
}

/** `transliterate`. */
export function transliterate(texts: readonly string[], rawOptions: unknown): TranslitResult[] {
    return transliterateBatch(texts, parseSearchOptions(rawOptions));
}
