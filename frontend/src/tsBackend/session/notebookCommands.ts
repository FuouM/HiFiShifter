/**
 * Port of the notebook commands (`commands/notebook.rs`, `notebook_commands.rs`): the
 * attachment registry, the dropped-image read, clipboard payload staging and the document and
 * attachment exports. `seal_project_notes_history` is stage C (`commands.ts`).
 *
 * The clipboard comes from `SessionHost.clipboard` (the bitmap read is Windows-only in Rust;
 * a host without `readBitmap` answers "nothing there", as Rust does elsewhere), the save
 * dialogs from `SessionHost.dialogs`.
 */

import { base64Decode, base64Encode } from "../kernel/base64.ts";
import { PathOps } from "../kernel/host.ts";
import { rustTrim } from "../kernel/interchange/rustText.ts";
import {
    assetFileType,
    NOTEBOOK_ERROR,
    notebookDocumentFileType,
    readImageFile,
    sanitizeAssetId,
    sanitizeAssetMime,
    sanitizeExportFileName,
    sanitizeExt,
    scanAssetRefs,
    type FileType,
} from "../kernel/notebookAssets.ts";
import { decodeFragment, type ProjectFragment } from "../kernel/projectFragment.ts";
import type { NotebookAsset } from "../serde/kernelSchema.gen.ts";
import type { DialogRequest } from "./dialogCommands.ts";
import { pruneNotebookAssets } from "./projectCommands.ts";
import type { Session } from "./session.ts";
import { CLIPBOARD_UNSUPPORTED, paramPayloadValue } from "./timelineClipboardCommands.ts";

type Reply = Record<string, unknown>;

/** `MAX_ASSET_BYTES`. */
export const MAX_ASSET_BYTES = 32 * 1024 * 1024;
/** `MAX_ASSET_BASE64_LEN`. */
export const MAX_ASSET_BASE64_LEN = Math.floor(MAX_ASSET_BYTES / 3) * 4 + 4;

const utf8Len = (s: string) => new TextEncoder().encode(s).length;

/** `b64_decode`: trimmed, the crate's error text behind `notebook_bad_base64: `. */
function b64Decode(value: string): { ok: true; bytes: Uint8Array } | { ok: false; error: string } {
    const decoded = base64Decode(rustTrim(value));
    return decoded.ok ? decoded : { ok: false, error: `notebook_bad_base64: ${decoded.error}` };
}

/** `mime_for_ext` (only `hsf` is asked for). */
const FRAGMENT_MIME = "application/x-hifishifter-fragment";

function kindFromStr(value: string): NotebookAsset["kind"] {
    return value === "clip_payload" || value === "clipPayload" || value === "clip"
        ? "ClipPayload"
        : "Image";
}

// ─── attachments ────────────────────────────────────────────────────────────────────────

/** `notebook_put_asset`. */
export function putAsset(
    session: Session,
    assetId: string,
    kind: string,
    ext: string,
    mime: string | null,
    dataBase64: string,
    meta: unknown,
): Reply {
    const id = sanitizeAssetId(assetId);
    if (!id.ok) return { ok: false, error: id.error };
    const textLen = utf8Len(dataBase64);
    if (textLen > MAX_ASSET_BASE64_LEN)
        return {
            ok: false,
            error: NOTEBOOK_ERROR.tooLarge,
            byteLen: Math.floor(textLen / 4) * 3,
        };
    const decoded = b64Decode(dataBase64);
    if (!decoded.ok) return { ok: false, error: decoded.error };
    const byteLen = decoded.bytes.length;
    if (byteLen > MAX_ASSET_BYTES) return { ok: false, error: NOTEBOOK_ERROR.tooLarge, byteLen };
    const cleanExt = sanitizeExt(ext);
    const asset: NotebookAsset = {
        kind: kindFromStr(kind),
        ext: cleanExt,
        mime: sanitizeAssetMime(mime ?? "", cleanExt),
        byte_len: byteLen,
        created_at_ms: session.now(),
        orphaned: false,
        meta: meta ?? null,
        data: dataBase64,
    };
    session.project.notebookAssets[id.id] = asset;
    session.project.dirty = true;
    return { ok: true, assetId: id.id, byteLen };
}

function assetOf(session: Session, id: string): NotebookAsset | undefined {
    return Object.hasOwn(session.project.notebookAssets, id)
        ? session.project.notebookAssets[id]
        : undefined;
}

/** `notebook_read_asset`. */
export function readAsset(session: Session, assetId: string): Reply {
    const asset = assetOf(session, assetId);
    if (asset === undefined) return { ok: false, error: NOTEBOOK_ERROR.notFound, missing: true };
    if (asset.data === "") return { ok: false, error: NOTEBOOK_ERROR.empty, missing: true };
    return { ok: true, mime: asset.mime, byteLen: asset.byte_len, base64: asset.data };
}

/** BTreeMap order: by UTF-8 bytes (ids from a hand-edited file may be any text). */
function byteOrder(a: string, b: string): number {
    const x = new TextEncoder().encode(a);
    const y = new TextEncoder().encode(b);
    for (let i = 0; i < Math.min(x.length, y.length); i++) if (x[i] !== y[i]) return x[i] - y[i];
    return x.length - y.length;
}

/** `notebook_list_assets`. */
export function listAssets(session: Session): Reply {
    const assets = session.project.notebookAssets;
    const entries = Object.keys(assets)
        .sort(byteOrder)
        .map((id) => {
            const a = assets[id];
            return {
                id,
                kind: a.kind === "ClipPayload" ? "clip_payload" : "image",
                ext: a.ext,
                mime: a.mime,
                byteLen: a.byte_len,
                createdAtMs: a.created_at_ms,
                meta: a.meta,
                hasData: a.data !== "",
            };
        });
    return { ok: true, assets: entries };
}

/** `notebook_remove_asset`: only marks it; the bytes go at the next save's prune. */
export function removeAsset(session: Session, assetId: string): Reply {
    const asset = assetOf(session, assetId);
    if (asset === undefined) return { ok: true, removed: false };
    asset.orphaned = true;
    session.project.dirty = true;
    return { ok: true, removed: true };
}

/** `notebook_prune_assets`. */
export function pruneAssets(session: Session): Reply {
    return { ok: true, removed: pruneNotebookAssets(session) };
}

/** `notebook_read_file_base64`: a dropped image, behind the kernel's three guards. */
export async function readFileBase64(
    session: Session,
    path: string,
    maxBytes: number | null,
): Promise<Reply> {
    const read = await readImageFile(session.host.fs, path, maxBytes);
    if (read.ok)
        return {
            ok: true,
            mime: read.mime,
            ext: read.ext,
            byteLen: read.bytes.length,
            base64: base64Encode(read.bytes),
        };
    if (read.tooLarge !== undefined)
        return { ok: false, error: NOTEBOOK_ERROR.fileTooLarge, byteLen: read.tooLarge };
    return { ok: false, error: read.error };
}

// ─── clipboard payload ──────────────────────────────────────────────────────────────────

/** `fragment_preview`: one row per clip, and where the last one ends. */
function fragmentPreview(fragment: ProjectFragment): [Reply[], number] {
    let endSec = 0;
    const rows = fragment.timeline.clips.map((clip) => {
        const track = fragment.timeline.tracks.find((t) => t.id === clip.track_id);
        endSec = Math.max(endSec, clip.start_sec + clip.length_sec);
        return {
            trackId: clip.track_id,
            trackName: track?.name ?? "",
            name: clip.name,
            startSec: clip.start_sec,
            lengthSec: clip.length_sec,
        };
    });
    return [rows, endSec];
}

const MAX_SPARKLINE_POINTS = 200;

/** serde_json `as_f64`: a JSON number, else `null`. */
const asF64 = (v: unknown) => (typeof v === "number" ? v : null);

/** `param_preview`: the parameter, its frame count and a curve of at most ~200 points. */
export function paramPreview(value: Record<string, unknown>): Reply {
    const param = typeof value.param === "string" ? value.param : "";
    // `get("frame_period_ms").or_else(get("framePeriodMs"))`: a present key wins even when it
    // is not a number.
    const period = "frame_period_ms" in value ? value.frame_period_ms : value.framePeriodMs;
    const framePeriodMs = asF64(period) ?? 0;
    let segments: unknown[];
    if (Array.isArray(value.segments)) segments = value.segments;
    else segments = "values" in value ? [value] : [];
    let totalFrames = 0;
    const collected: number[] = [];
    for (const segment of segments) {
        const values =
            segment !== null && typeof segment === "object" && !Array.isArray(segment)
                ? (segment as Record<string, unknown>).values
                : undefined;
        if (!Array.isArray(values)) continue;
        totalFrames += values.length;
        for (const v of values) collected.push(asF64(v) ?? 0);
    }
    const step = Math.max(Math.floor(collected.length / MAX_SPARKLINE_POINTS), 1);
    const sparkline = collected.filter((_, i) => i % step === 0);
    return { param, framePeriodMs, frameCount: totalFrames, sparkline };
}

/** `notebook_read_clipboard_payload`: a project fragment or a param line, for staging. */
export async function readClipboardPayload(session: Session): Promise<Reply> {
    const read = (await session.host.clipboard?.readObject?.()) ?? {
        ok: false as const,
        error: CLIPBOARD_UNSUPPORTED,
    };
    if (!read.ok) return { ok: false, error: read.error };
    const bytes = read.value;
    if (bytes === null || bytes.length === 0) return { ok: true, available: false };

    const decoded = decodeFragment(bytes);
    if (decoded.ok) {
        const fragment = decoded.value;
        const [preview, durationSec] = fragmentPreview(fragment);
        return {
            ok: true,
            available: true,
            kind: fragment.kind,
            encoding: "fragment",
            ext: "hsf",
            mime: FRAGMENT_MIME,
            byteLen: bytes.length,
            base64: base64Encode(bytes),
            summary: {
                clipKind: fragment.kind,
                clipCount: fragment.timeline.clips.length,
                trackCount: fragment.timeline.tracks.length,
                sourceProject: fragment.source_project_name,
                durationSec,
                preview,
            },
        };
    }
    const param = paramPayloadValue(bytes);
    if (param !== null) {
        return {
            ok: true,
            available: true,
            kind: "param",
            encoding: "param",
            ext: "hsp",
            mime: "application/json",
            byteLen: bytes.length,
            base64: base64Encode(bytes),
            summary: {
                clipKind: "param",
                clipCount: 0,
                trackCount: 0,
                sourceProject: null,
                durationSec: 0,
                preview: [],
                param: paramPreview(param),
            },
        };
    }
    return { ok: true, available: false };
}

/**
 * `notebook_write_clipboard_payload`: the staged bytes back unchanged. The clipboard cache
 * refresh Rust does after writing is the host's business (`HostClipboard`).
 */
export async function writeClipboardPayload(
    session: Session,
    payloadBase64: string,
    textSummary: string | null,
): Promise<Reply> {
    const decoded = b64Decode(payloadBase64);
    if (!decoded.ok) return { ok: false, error: decoded.error };
    const summary =
        textSummary !== null && rustTrim(textSummary) !== ""
            ? textSummary
            : "HiFiShifter data restored. Paste in HiFiShifter.";
    const written = (await session.host.clipboard?.writeObject?.(decoded.bytes, summary, null)) ?? {
        ok: false as const,
        error: CLIPBOARD_UNSUPPORTED,
    };
    return written.ok ? { ok: true } : { ok: false, error: written.error };
}

/** `notebook_read_clipboard_image`: the clipboard bitmap (Windows `CF_DIB`). */
export async function readClipboardImage(session: Session): Promise<Reply> {
    const read = session.host.clipboard?.readBitmap;
    if (read === undefined) return { ok: true, available: false };
    const result = await read.call(session.host.clipboard);
    if (!result.ok) return { ok: false, error: result.error };
    if (result.value === null) return { ok: true, available: false };
    const b = result.value;
    return {
        ok: true,
        available: true,
        width: b.width,
        height: b.height,
        bitsPerPixel: b.bitsPerPixel,
        base64: base64Encode(b.bytes),
    };
}

// ─── exports ────────────────────────────────────────────────────────────────────────────

function saveRequest(fileType: FileType, fileName: string): DialogRequest {
    return { filters: [{ name: fileType.name, extensions: fileType.extensions }], fileName };
}

async function saveDialog(session: Session, req: DialogRequest): Promise<string | null> {
    return (await session.host.dialogs?.saveFile?.(req)) ?? null;
}

function errorText(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
}

/** `notebook_export_document`: `hifi-asset://` references become embedded data URIs. */
export async function exportDocument(
    session: Session,
    suggestedName: string,
    extension: string,
    content: string,
): Promise<Reply> {
    const ext = sanitizeExt(extension);
    const baseName = sanitizeExportFileName(suggestedName, "untitled");
    const outputPath = await saveDialog(
        session,
        saveRequest(notebookDocumentFileType(ext), `${baseName}.${ext}`),
    );
    if (outputPath === null) return { ok: true, canceled: true };
    const ops = new PathOps(session.host.fs.flavor);
    const picked = (ops.extension(outputPath) ?? "").replace(/[A-Z]/g, (c) => c.toLowerCase());
    if (picked !== ext) return { ok: false, error: NOTEBOOK_ERROR.exportExtensionMismatch };

    // Back to front, so earlier offsets stay valid.
    let out = content;
    const missing: string[] = [];
    for (const ref of scanAssetRefs(content).reverse()) {
        const asset = assetOf(session, ref.id);
        if (asset === undefined || asset.data === "") {
            missing.push(ref.id);
            continue;
        }
        const mime = sanitizeAssetMime(asset.mime, asset.ext);
        out = `${out.slice(0, ref.start)}data:${mime};base64,${asset.data}${out.slice(ref.end)}`;
    }

    const fs = session.host.fs;
    const parent = ops.parent(outputPath);
    if (parent !== null && parent !== "") {
        try {
            await fs.createDirAll?.(parent);
        } catch (err) {
            return { ok: false, error: `notebook_export_mkdir_failed: ${errorText(err)}` };
        }
    }
    try {
        await fs.writeFileAtomic(outputPath, new TextEncoder().encode(out));
    } catch (err) {
        return { ok: false, error: errorText(err) };
    }
    return { ok: true, canceled: false, path: outputPath, missingAssets: missing };
}

/** `notebook_save_asset_as`: an attachment's bytes to a picked file. */
export async function saveAssetAs(
    session: Session,
    assetId: string,
    suggestedName: string | null,
): Promise<Reply> {
    const asset = assetOf(session, assetId);
    if (asset === undefined) return { ok: false, error: NOTEBOOK_ERROR.notFound };
    const decoded = b64Decode(asset.data);
    if (!decoded.ok) return { ok: false, error: decoded.error };
    const fallback = `${assetId}.${sanitizeExt(asset.ext)}`;
    const name = sanitizeExportFileName(
        suggestedName !== null && rustTrim(suggestedName) !== "" ? suggestedName : fallback,
        "asset",
    );
    const outputPath = await saveDialog(session, saveRequest(assetFileType(asset.ext), name));
    if (outputPath === null) return { ok: true, canceled: true };
    try {
        await session.host.fs.writeFileAtomic(outputPath, decoded.bytes);
    } catch (err) {
        return { ok: false, error: errorText(err) };
    }
    return { ok: true, canceled: false, path: outputPath };
}
