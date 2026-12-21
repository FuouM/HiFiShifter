/**
 * Port of `notebook_assets.rs` (the notebook attachment rules: id, extension and MIME
 * sanitizers, `hifi-asset://` reference scanning, pruning, the guarded image read) and of the
 * two notebook file types of `file_types.rs`.
 */

import type { NotebookAsset } from "../serde/kernelSchema.gen.ts";
import { PathOps, readWholeFile, type HostFs } from "./host.ts";
import { rustTrim } from "./interchange/rustText.ts";

/** `ErrorCode` strings. */
export const NOTEBOOK_ERROR = {
    idEmpty: "notebook_asset_id_empty",
    idTooLong: "notebook_asset_id_too_long",
    notFound: "notebook_asset_not_found",
    empty: "notebook_asset_empty",
    tooLarge: "notebook_asset_too_large",
    fileTooLarge: "notebook_file_too_large",
    exportExtensionMismatch: "notebook_export_extension_mismatch",
} as const;

const isIdChar = (c: string) => /^[A-Za-z0-9_-]$/.test(c);
const utf8Len = (s: string) => new TextEncoder().encode(s).length;

/** `sanitize_asset_id`: `Err` carries the error string. */
export function sanitizeAssetId(
    raw: string,
): { ok: true; id: string } | { ok: false; error: string } {
    const trimmed = rustTrim(raw);
    if (trimmed === "") return { ok: false, error: NOTEBOOK_ERROR.idEmpty };
    if (utf8Len(trimmed) > 128) return { ok: false, error: NOTEBOOK_ERROR.idTooLong };
    if (![...trimmed].every(isIdChar))
        return { ok: false, error: `notebook_asset_id_invalid: ${trimmed}` };
    return { ok: true, id: trimmed };
}

/** `sanitize_ext`: ASCII alphanumerics after the leading dots, at most 16, lower case. */
export function sanitizeExt(raw: string): string {
    const cleaned = [...rustTrim(raw).replace(/^\.+/, "")]
        .filter((c) => /^[A-Za-z0-9]$/.test(c))
        .slice(0, 16)
        .join("")
        .toLowerCase();
    return cleaned === "" ? "bin" : cleaned;
}

export const READABLE_IMAGE_EXTS = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif"];
export const READ_FILE_MAX_BYTES = 64 * 1024 * 1024;

/** `image_mime_for_ext`. */
export function imageMimeForExt(ext: string): string {
    switch (ext) {
        case "png":
            return "image/png";
        case "jpg":
        case "jpeg":
            return "image/jpeg";
        case "gif":
            return "image/gif";
        case "webp":
            return "image/webp";
        case "bmp":
            return "image/bmp";
        case "avif":
            return "image/avif";
        default:
            return "application/octet-stream";
    }
}

function assetMimeFallback(ext: string): string {
    if (ext === "hsf") return "application/x-hifishifter-fragment";
    if (ext === "hsp") return "application/json";
    return imageMimeForExt(ext);
}

/** ASCII-only lower case (`to_ascii_lowercase`). */
const asciiLower = (s: string) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());

/** `sanitize_asset_mime`: an image type or one of the two payload types, else the fallback. */
export function sanitizeAssetMime(raw: string, ext: string): string {
    const fallback = assetMimeFallback(ext);
    const value = asciiLower(rustTrim(raw));
    if (value === "" || utf8Len(value) > 64) return fallback;
    if (![...value].every((c) => /^[A-Za-z0-9/+.-]$/.test(c))) return fallback;
    const allowed =
        value.startsWith("image/") ||
        value === "application/x-hifishifter-fragment" ||
        value === "application/json";
    return allowed ? value : fallback;
}

export type ReadImageFileResult =
    | { ok: true; ext: string; mime: string; bytes: Uint8Array }
    | { ok: false; error: string; tooLarge?: number };

/** `read_image_file`: is a file, an allowed image extension, under the size cap. */
export async function readImageFile(
    fs: HostFs,
    path: string,
    maxBytes: number | null,
): Promise<ReadImageFileResult> {
    if (!(await fs.isFile(path))) return { ok: false, error: `notebook_not_a_file: ${path}` };
    const limit = Math.min(maxBytes ?? READ_FILE_MAX_BYTES, READ_FILE_MAX_BYTES);
    const ext = asciiLower(new PathOps(fs.flavor).extension(path) ?? "");
    if (!READABLE_IMAGE_EXTS.includes(ext))
        return { ok: false, error: `notebook_unsupported_image_ext: ${ext}` };
    const stat = await fs.stat(path);
    if (stat === null) return { ok: false, error: `cannot read ${path}` };
    if (stat.size > limit)
        return { ok: false, error: `notebook_file_too_large: ${stat.size}`, tooLarge: stat.size };
    const bytes = await readWholeFile(fs, path);
    if (bytes === null) return { ok: false, error: `cannot read ${path}` };
    return { ok: true, ext, mime: imageMimeForExt(ext), bytes };
}

/** Rust `char::is_control`: general category Cc. */
const isControl = (c: string) => /^\p{Cc}$/u.test(c);

/** `sanitize_export_file_name`: path separators, reserved and control characters dropped. */
export function sanitizeExportFileName(raw: string, fallback: string): string {
    const cleaned = [...raw].filter((c) => !'\\/:*?"<>|'.includes(c) && !isControl(c)).join("");
    const trimmed = rustTrim(cleaned);
    return trimmed === "" ? fallback : trimmed;
}

/** `AssetRef`; `start` / `end` are string (UTF-16) indices. */
export interface AssetRef {
    start: number;
    end: number;
    id: string;
    ext: string | null;
    width: number | null;
}

const PREFIX = "hifi-asset://";
const U32_MAX = 4294967295;

/** `scan_asset_refs`: `hifi-asset://<id>[.<ext>][#w=<digits>]`, in order. */
export function scanAssetRefs(content: string): AssetRef[] {
    const refs: AssetRef[] = [];
    let cursor = 0;
    for (;;) {
        const start = content.indexOf(PREFIX, cursor);
        if (start < 0) break;
        let pos = start + PREFIX.length;
        const idStart = pos;
        while (pos < content.length && isIdChar(content[pos])) pos += 1;
        if (pos === idStart) {
            cursor = pos;
            continue;
        }
        const id = content.slice(idStart, pos);
        let ext: string | null = null;
        if (content[pos] === ".") {
            let extEnd = pos + 1;
            while (extEnd < content.length && /^[A-Za-z0-9]$/.test(content[extEnd])) extEnd += 1;
            if (extEnd > pos + 1) {
                ext = asciiLower(content.slice(pos + 1, extEnd));
                pos = extEnd;
            }
        }
        let width: number | null = null;
        if (content.startsWith("#w=", pos)) {
            let digitsEnd = pos + 3;
            while (digitsEnd < content.length && /^[0-9]$/.test(content[digitsEnd])) digitsEnd += 1;
            if (digitsEnd > pos + 3) {
                // `parse::<u32>().ok()`: an overflowing run is consumed but gives no width.
                const n = Number(content.slice(pos + 3, digitsEnd));
                width = n <= U32_MAX ? n : null;
                pos = digitsEnd;
            }
        }
        refs.push({ start, end: pos, id, ext, width });
        cursor = pos;
    }
    return refs;
}

/** `referenced_asset_ids`: `hifi-asset://` links and `id:` lines. */
export function referencedAssetIds(markdown: string): Set<string> {
    const ids = new Set(scanAssetRefs(markdown).map((r) => r.id));
    // `str::lines`: split on `\n`, one trailing `\r` dropped (then trimmed anyway).
    for (const line of markdown.split("\n")) {
        const trimmed = rustTrim(line);
        if (!trimmed.startsWith("id:")) continue;
        const value = rustTrim(trimmed.slice(3));
        if (value !== "" && sanitizeAssetId(value).ok) ids.add(value);
    }
    return ids;
}

/** `prune_unreferenced`: drops orphaned and unreferenced entries; returns how many. */
export function pruneUnreferenced(map: Record<string, NotebookAsset>, keep: Set<string>): number {
    const stale = Object.keys(map).filter((id) => map[id].orphaned || !keep.has(id));
    for (const id of stale) delete map[id];
    return stale.length;
}

/** `file_types::FileType`. */
export interface FileType {
    name: string;
    extensions: string[];
}

const normalizedExt = (ext: string) => asciiLower(rustTrim(ext).replace(/^\.+/, ""));

/** `FileType::asset`. */
export function assetFileType(extension: string): FileType {
    const normalized = normalizedExt(extension);
    const name =
        normalized === "" ? "File" : `${normalized.replace(/[a-z]/g, (c) => c.toUpperCase())} File`;
    // `FileType::new` drops empty extensions.
    return { name, extensions: normalized === "" ? [] : [normalized] };
}

/** `file_types::notebook_document`. */
export function notebookDocumentFileType(extension: string): FileType {
    const normalized = normalizedExt(extension);
    if (normalized === "md") return { name: "Markdown Document", extensions: ["md"] };
    if (normalized === "html") return { name: "HTML Document", extensions: ["html"] };
    return assetFileType(normalized);
}
