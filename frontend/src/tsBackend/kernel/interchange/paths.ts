/**
 * Port of `interchange/paths.rs`: path rules shared by the importers. Project paths often come
 * from another platform, so absolute paths of either notation are recognized.
 */

import type { PathOps } from "../host.ts";

/** Absolute in this platform's notation, or a POSIX root, or a Windows drive letter path. */
export function isCrossPlatformAbsolute(rawPath: string, paths: PathOps): boolean {
    if (paths.isAbsolute(rawPath)) return true;
    if (rawPath.startsWith("/")) return true;
    return /^[A-Za-z]:[\\/]/.test(rawPath);
}

/** `normalize_import_path`: drops `.` and cancellable `..` (lexical, no filesystem access). */
export function normalizeImportPath(path: string, paths: PathOps): string {
    const out: string[] = [];
    for (const c of paths.components(path)) {
        if (c === ".") continue;
        if (c === "..") {
            const last = out.length - 1;
            if (last >= 0 && paths.isNormalComponent(out[last], last)) out.pop();
            else out.push(c);
            continue;
        }
        out.push(c);
    }
    return joinComponents(out, paths);
}

/** `PathBuf::push` of each component in turn. */
function joinComponents(components: readonly string[], paths: PathOps): string {
    let out = "";
    for (const c of components) {
        if (out === "") out = c;
        else if (c === paths.sep)
            out += c; // the root after a Windows prefix
        else out = paths.join(out, c);
    }
    return out;
}

/**
 * `resolve_import_path`: cross-platform absolute paths pass unchanged; relative ones are joined
 * onto `baseDir` and normalized; without a base they pass unchanged.
 */
export function resolveImportPath(rawPath: string, baseDir: string | null, paths: PathOps): string {
    if (isCrossPlatformAbsolute(rawPath, paths)) return rawPath;
    if (baseDir === null) return rawPath;
    return normalizeImportPath(paths.join(baseDir, rawPath), paths);
}
