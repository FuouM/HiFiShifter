/** Port of `project/paths.rs`: relative media paths on save, resolution on open. */

import type { TimelineState } from "../../serde/kernelSchema.gen.ts";
import type { HostFs } from "../host.ts";
import { PathOps } from "../host.ts";
import { compareCodePoints } from "../numeric.ts";
import { applyTakeToClip } from "../take.ts";
import { syncClipTakesFromFlat } from "../timeline.ts";

/** `normalize_relative_path`: `/` separators, no empty or `.` parts, each part NFC. */
export function normalizeRelativePath(value: string): string {
    return value
        .replace(/\\/g, "/")
        .split("/")
        .filter((part) => part.length > 0 && part !== ".")
        .map((part) => part.normalize("NFC"))
        .join("/");
}

/** `normalize_relative_path_nfd`. */
export function normalizeRelativePathNfd(value: string): string {
    return value
        .replace(/\\/g, "/")
        .split("/")
        .filter((part) => part.length > 0 && part !== ".")
        .map((part) => part.normalize("NFD"))
        .join("/");
}

/** `project_name_from_path`. */
export function projectNameFromPath(fs: HostFs, path: string): string {
    return new PathOps(fs.flavor).fileStem(path) ?? "Untitled";
}

function projectDir(ops: PathOps, projectPath: string): string {
    const parent = ops.parent(projectPath);
    return parent === null ? "." : parent;
}

/** `compute_relative_source_path`: the media path relative to the project's folder. */
function computeRelativeSourcePath(
    fs: HostFs,
    sourcePath: string,
    projectPath: string,
): string | null {
    const ops = new PathOps(fs.flavor);
    const dir = projectDir(ops, projectPath);
    const baseAbs = ops.isAbsolute(dir) ? dir : ops.join(fs.cwd(), dir);
    const sourceAbs = ops.isAbsolute(sourcePath) ? sourcePath : ops.join(baseAbs, sourcePath);
    const base = ops.components(baseAbs);
    const source = ops.components(sourceAbs);
    let common = 0;
    while (common < base.length && common < source.length && base[common] === source[common])
        common++;
    if (common === 0) return null;
    const rel: string[] = [];
    base.forEach((c, i) => {
        if (i >= common && ops.isNormalComponent(c, i)) rel.push("..");
    });
    source.forEach((c, i) => {
        if (i < common) return;
        if (c === "..") rel.push("..");
        else if (ops.isNormalComponent(c, i)) rel.push(c);
    });
    if (rel.length === 0) return null;
    return normalizeRelativePath(rel.join("/"));
}

/** `prepare_source_paths_for_save`: each take records its path relative to the project. */
export function prepareSourcePathsForSave(
    fs: HostFs,
    tl: TimelineState,
    projectPath: string,
): TimelineState {
    const ops = new PathOps(fs.flavor);
    syncClipTakesFromFlat(tl);
    for (const clip of tl.clips) {
        for (const take of clip.takes) {
            if (take.source_path === null) {
                take.source_path_relative = null;
                continue;
            }
            const trimmed = take.source_path.trim();
            if (trimmed.length === 0) take.source_path_relative = null;
            else if (ops.isAbsolute(trimmed)) {
                take.source_path_relative = computeRelativeSourcePath(fs, trimmed, projectPath);
            } else take.source_path_relative = normalizeRelativePath(trimmed);
        }
        const active =
            (clip.active_take_id !== null
                ? clip.takes.find((t) => t.id === clip.active_take_id)
                : undefined) ?? clip.takes[0];
        if (active) applyTakeToClip(structuredClone(active), clip);
    }
    return tl;
}

/**
 * `resolve_source_paths_on_open`: finds each take's media (packaged copy next to the project
 * first, then the absolute path, then relative forms, each also in NFC and NFD) and lists
 * what is missing (sorted, as the Rust `BTreeSet`).
 */
export async function resolveSourcePathsOnOpen(
    fs: HostFs,
    tl: TimelineState,
    projectPath: string,
): Promise<{ timeline: TimelineState; missingFiles: string[] }> {
    const ops = new PathOps(fs.flavor);
    const dir = projectDir(ops, projectPath);
    const missing = new Set<string>();
    const trimmedOrNull = (v: string | null) => {
        const t = v?.trim() ?? "";
        return t.length > 0 ? t : null;
    };

    for (const clip of tl.clips) {
        for (const take of clip.takes) {
            const sourcePathRaw = trimmedOrNull(take.source_path);
            const relativeRaw = trimmedOrNull(take.source_path_relative);
            let resolved: string | null = null;
            let missingDisplay: string | null = null;

            // Prefer media packaged with this copy over a still-existing original.
            if (relativeRaw !== null) {
                // Only `Normal` and `CurDir` components: no root, prefix or `..`.
                const plain = ops
                    .components(relativeRaw)
                    .every((c, i) => c === "." || ops.isNormalComponent(c, i));
                if (plain) {
                    for (const candidate of [
                        ops.join(dir, relativeRaw),
                        ops.join(dir, normalizeRelativePath(relativeRaw)),
                        ops.join(dir, normalizeRelativePathNfd(relativeRaw)),
                    ]) {
                        if (await fs.isFile(candidate)) {
                            const stripped = ops.stripPrefix(candidate, dir);
                            take.source_path_relative =
                                stripped === null ? null : stripped.replace(/\\/g, "/");
                            resolved = candidate;
                            break;
                        }
                    }
                }
            }
            if (sourcePathRaw !== null && resolved === null) {
                const p =
                    (fs.remapLegacyAppPath ? await fs.remapLegacyAppPath(sourcePathRaw) : null) ??
                    sourcePathRaw;
                if (ops.isAbsolute(p)) {
                    const nfc = p.normalize("NFC");
                    const nfd = p.normalize("NFD");
                    if (await fs.exists(p)) resolved = p;
                    else if (await fs.exists(nfc)) resolved = nfc;
                    else if (await fs.exists(nfd)) resolved = nfd;
                    else missingDisplay = p;
                }
            }
            if (resolved === null && relativeRaw !== null) {
                const joined = ops.join(dir, relativeRaw);
                const nfcRel = normalizeRelativePath(relativeRaw);
                const nfdRel = normalizeRelativePathNfd(relativeRaw);
                if (await fs.exists(joined)) resolved = joined;
                else if (await fs.exists(ops.join(dir, nfcRel))) {
                    resolved = ops.join(dir, nfcRel);
                    take.source_path_relative = nfcRel;
                } else if (await fs.exists(ops.join(dir, nfdRel))) {
                    resolved = ops.join(dir, nfdRel);
                    take.source_path_relative = nfcRel;
                } else if (missingDisplay === null) missingDisplay = joined;
            }
            if (resolved === null && sourcePathRaw !== null && !ops.isAbsolute(sourcePathRaw)) {
                const nfcRel = normalizeRelativePath(sourcePathRaw);
                const nfdRel = normalizeRelativePathNfd(sourcePathRaw);
                const joined = ops.join(dir, sourcePathRaw);
                if (await fs.exists(joined)) {
                    resolved = joined;
                    take.source_path_relative = nfcRel;
                } else if (await fs.exists(ops.join(dir, nfcRel))) {
                    resolved = ops.join(dir, nfcRel);
                    take.source_path_relative = nfcRel;
                } else if (await fs.exists(ops.join(dir, nfdRel))) {
                    resolved = ops.join(dir, nfdRel);
                    take.source_path_relative = nfcRel;
                } else if (missingDisplay === null) missingDisplay = joined;
            }

            if (resolved !== null) {
                take.source_path = resolved;
                if (take.source_path_relative === null) take.source_path_relative = relativeRaw;
            } else if (missingDisplay !== null) {
                take.source_path = missingDisplay;
                if (take.source_path_relative === null) take.source_path_relative = relativeRaw;
                missing.add(missingDisplay);
            }
        }
        const active =
            (clip.active_take_id !== null
                ? clip.takes.find((t) => t.id === clip.active_take_id)
                : undefined) ?? clip.takes[0];
        if (active) applyTakeToClip(structuredClone(active), clip);
    }
    const missingFiles = [...missing].sort(compareCodePoints);
    return { timeline: tl, missingFiles };
}
