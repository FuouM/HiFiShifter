/**
 * Port of the media commands' kernel side: takes built from media files
 * (`add_clip_take_from_media`, `import_media_files_as_takes` in src-tauri
 * `commands/timeline.rs`), source replacement (`state/clips/add.rs`: `replace_clip_sources`),
 * the source-file integrity check (`state/source_files.rs`), the replacement search of
 * `search_source_file_replacements`, and where imported bytes land (`media_paths.rs`, the
 * drag-drop extension rules of `import_audio_bytes`).
 *
 * File reads go through `HostFs` before the state changes, as the Rust commands probe outside
 * the timeline lock.
 */

import { decode } from "../serde/codec.ts";
import type {
    CheckSourceFilesChangedPayload,
    Clip,
    ClipTake,
    SearchSourceFileMatchesPayload,
    SearchSourceFileMode,
    SourceFileMatchCandidatePayload,
    TimelineState,
} from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { normalizeTakes, syncTakeFromFlat } from "./clip.ts";
import { computeFileFingerprint, populateClipFileMetadata } from "./fileMeta.ts";
import type { HostFs, PathOps } from "./host.ts";
import { newId } from "./ids.ts";
import type { AudioHeader } from "./wavHeader.ts";

const fmax = (a: number, b: number) => (Number.isNaN(a) ? b : Number.isNaN(b) ? a : Math.max(a, b));

/** A take of `path` as the media commands build it (`waveform_preview` from the header). */
export function mediaTake(
    path: string,
    info: AudioHeader,
    name: string,
    loopEnabled: boolean,
    withPreview: boolean,
): ClipTake {
    const take = decode("ClipTake", { id: newId("take") } as Wire) as ClipTake;
    Object.assign(take, {
        name,
        gain: 1,
        source_path: path,
        duration_sec: info.duration_sec,
        duration_frames: info.total_frames,
        source_sample_rate: info.sample_rate,
        // `try_read_audio_header_only` carries an empty preview.
        waveform_preview: withPreview ? [] : null,
        pitch_range: { min: -24, max: 24 },
        source_start_sec: 0,
        source_end_sec: info.duration_sec,
        playback_rate: 1,
        reversed: false,
        loop_enabled: loopEnabled,
        channel_mode: 0,
        source_channels: info.channels > 0 ? info.channels : null,
    } satisfies Partial<ClipTake>);
    return take;
}

/**
 * `import_media_files_as_takes`' assembly: one new clip holding `takes` (the first active),
 * on `trackId`, as long as the longest take. Returns the clip id.
 */
export async function addMediaTakesClip(
    fs: HostFs,
    tl: TimelineState,
    takes: ClipTake[],
    trackId: string,
    startSec: number,
    loopEnabled: boolean,
): Promise<string> {
    const length = fmax(
        takes.reduce((acc, t) => (t.duration_sec === null ? acc : fmax(acc, t.duration_sec)), 0),
        0.01,
    );
    const clip = decode("Clip", {
        id: newId("clip"),
        track_id: trackId,
        name: takes[0].name,
        start_sec: startSec,
        length_sec: length,
    } as Wire) as Clip;
    Object.assign(clip, {
        takes,
        active_take_id: takes[0].id,
        color: "#4fc3f7",
        source_end_sec: length,
        loop_enabled: loopEnabled,
        fade_in_shape: 1,
        fade_out_shape: 1,
        fade_in_curve: "",
        fade_out_curve: "",
    } satisfies Partial<Clip>);
    normalizeTakes(clip);
    await populateClipFileMetadata(fs, clip);
    tl.clips.push(clip);
    return clip.id;
}

// ── Source replacement ───────────────────────────────────────────────────────────────────

/** What `replace_clip_sources` reads from the new file before touching the clips. */
interface NewSourceMedia {
    durationSec: number | null;
    durationFrames: number | null;
    sampleRate: number | null;
    channels: number | null;
    preview: number[] | null;
    mtime: number | null;
    size: number | null;
    fingerprint: bigint | null;
}

async function readNewSource(fs: HostFs, path: string): Promise<NewSourceMedia> {
    // `try_read_wav_info` (hound for `.wav`, else the media probe), else the container header.
    const wav = fs.audioInfo ? await fs.audioInfo(path, 4096) : null;
    const header = wav === null && fs.audioHeader ? await fs.audioHeader(path) : null;
    const h = wav ?? header;
    const stat = await fs.stat(path);
    const channels = h?.channels ?? null;
    return {
        durationSec: h?.duration_sec ?? null,
        durationFrames: h?.total_frames ?? null,
        sampleRate: h?.sample_rate ?? null,
        channels: channels !== null && channels > 0 ? channels : null,
        preview: wav?.waveform_preview ?? null,
        mtime: stat?.mtimeSec ?? null,
        size: stat?.size ?? null,
        fingerprint: await computeFileFingerprint(fs, path),
    };
}

/**
 * `replace_clip_sources`: the active take of each target clip (and with `replaceSameSource`
 * every clip sharing one of their sources) points at `newPath`; the new file's channel
 * count replaces the old one and the take decision records are voided. Returns the count.
 */
export async function replaceClipSources(
    fs: HostFs,
    tl: TimelineState,
    clipIds: readonly string[],
    newPath: string,
    replaceSameSource: boolean,
): Promise<number> {
    if (clipIds.length === 0 || newPath.trim().length === 0) return 0;
    const targets = new Set(clipIds);
    const oldSources = new Set(
        tl.clips
            .filter((c) => targets.has(c.id) && c.source_path !== null)
            .map((c) => c.source_path!),
    );
    const media = await readNewSource(fs, newPath);
    let changed = 0;
    for (const clip of tl.clips) {
        const direct = targets.has(clip.id);
        const same =
            replaceSameSource && clip.source_path !== null && oldSources.has(clip.source_path);
        if (!direct && !same) continue;
        clip.source_path = newPath;
        clip.source_path_relative = null;
        clip.duration_sec = media.durationSec;
        clip.duration_frames = media.durationFrames;
        clip.source_sample_rate = media.sampleRate;
        clip.source_file_mtime = media.mtime;
        clip.source_file_size = media.size;
        if (media.fingerprint !== null) clip.source_file_fingerprint = media.fingerprint;
        clip.source_channels = media.channels;
        clip.waveform_preview = media.preview === null ? null : [...media.preview];
        syncTakeFromFlat(clip);
        for (const take of clip.takes) {
            if (take.source_path === newPath) {
                take.source_channels = media.channels;
                take.channel_decision = null;
            }
        }
        changed++;
    }
    return changed;
}

// ── Source-file integrity ────────────────────────────────────────────────────────────────

interface SourceFileCheckItem {
    clipId: string;
    clipName: string;
    sourcePath: string;
    mtime: number | null;
    size: number | null;
    fingerprint: bigint | null;
}

/** `source_file_check_list`: one item per distinct take source, first clip wins. */
export function sourceFileCheckList(tl: TimelineState): SourceFileCheckItem[] {
    const seen = new Set<string>();
    const items: SourceFileCheckItem[] = [];
    for (const clip of tl.clips) {
        for (const take of clip.takes) {
            const path = take.source_path;
            if (path === null || seen.has(path)) continue;
            seen.add(path);
            items.push({
                clipId: clip.id,
                clipName: clip.name,
                sourcePath: path,
                mtime: take.source_file_mtime,
                size: take.source_file_size,
                fingerprint: take.source_file_fingerprint,
            });
        }
    }
    return items;
}

/**
 * `evaluate_source_file_changes`: "deleted" when gone; "modified" when the metadata differs
 * (or a fingerprint is recorded) and the content fingerprint no longer matches.
 */
export async function evaluateSourceFileChanges(
    fs: HostFs,
    items: readonly SourceFileCheckItem[],
): Promise<CheckSourceFilesChangedPayload> {
    const changed: CheckSourceFilesChangedPayload["changed"] = [];
    const report = (item: SourceFileCheckItem, change: string) =>
        changed.push({
            clip_id: item.clipId,
            clip_name: item.clipName,
            source_path: item.sourcePath,
            change,
        });
    for (const item of items) {
        if (!(await fs.exists(item.sourcePath))) {
            report(item, "deleted");
            continue;
        }
        const stat = await fs.stat(item.sourcePath);
        const size = stat?.size ?? null;
        const mtime = stat?.mtimeSec ?? null;
        if (size === item.size && mtime === item.mtime && item.fingerprint === null) continue;
        if (item.mtime === null && item.size === null && item.fingerprint === null) continue;
        const fp = await computeFileFingerprint(fs, item.sourcePath);
        if (fp !== null && fp === item.fingerprint) continue;
        report(item, "modified");
    }
    return { changed };
}

// ── Replacement search ───────────────────────────────────────────────────────────────────

const MAX_CANDIDATES_PER_CLIP = 200;

type Targets = Map<string, Array<[string, bigint | null]>>;

/** Lower-case extension (Rust `to_ascii_lowercase`). */
function extensionKey(paths: PathOps, path: string): string | null {
    const ext = paths.extension(path);
    return ext === null ? null : ext.replace(/[A-Z]/g, (c) => c.toLowerCase());
}

async function collectCandidates(
    fs: HostFs,
    paths: PathOps,
    dir: string,
    byName: Targets,
    byExt: Targets,
    mode: SearchSourceFileMode,
    out: Map<string, SourceFileMatchCandidatePayload[]>,
): Promise<void> {
    const entries = fs.readDir ? await fs.readDir(dir) : null;
    if (entries === null) return;
    for (const entry of entries) {
        const path = paths.join(dir, entry.name);
        if (entry.isDir) {
            await collectCandidates(fs, paths, path, byName, byExt, mode, out);
            continue;
        }
        if (!entry.isFile) continue;
        let expected: Array<[string, bigint | null]> | undefined;
        if (mode === "ByFileName") {
            expected = byName.get(entry.name);
        } else {
            const ext = extensionKey(paths, path);
            expected = ext === null ? undefined : byExt.get(ext);
        }
        if (expected === undefined) continue;
        const actual = await computeFileFingerprint(fs, path);
        for (const [clipId, fp] of expected) {
            let candidates = out.get(clipId);
            if (candidates === undefined) out.set(clipId, (candidates = []));
            const exact = fp !== null && actual !== null && fp === actual;
            if (mode === "ByExtensionHash" && !exact) continue;
            if (candidates.length >= MAX_CANDIDATES_PER_CLIP) continue;
            candidates.push({ path, exact_hash: exact });
        }
    }
}

/**
 * `search_source_file_replacements`: candidates for each clip's source under `folder` (by
 * file name, or by extension with an identical fingerprint), exact matches first, then by
 * path.
 */
export async function searchSourceFileReplacements(
    fs: HostFs,
    paths: PathOps,
    tl: TimelineState,
    folder: string,
    clipIds: readonly string[],
    mode: SearchSourceFileMode,
): Promise<SearchSourceFileMatchesPayload> {
    const byName: Targets = new Map();
    const byExt: Targets = new Map();
    const push = (m: Targets, key: string, v: [string, bigint | null]) => {
        const list = m.get(key);
        if (list === undefined) m.set(key, [v]);
        else list.push(v);
    };
    for (const clipId of clipIds) {
        const clip = tl.clips.find((c) => c.id === clipId);
        const source = clip?.source_path?.trim() ?? "";
        if (clip === undefined || source.length === 0) continue;
        const name = paths.fileName(source);
        if (name !== null) push(byName, name, [clipId, clip.source_file_fingerprint]);
        const ext = extensionKey(paths, source);
        if (ext !== null) push(byExt, ext, [clipId, clip.source_file_fingerprint]);
    }
    const out = new Map<string, SourceFileMatchCandidatePayload[]>();
    for (const list of [...byName.values(), ...byExt.values()])
        for (const [clipId] of list) out.set(clipId, []);
    const root = folder.trim();
    if (fs.readDir && (await fs.exists(root)) && !(await fs.isFile(root)))
        await collectCandidates(fs, paths, root, byName, byExt, mode, out);
    const matches: Record<string, SourceFileMatchCandidatePayload[]> = {};
    for (const [clipId, list] of out) {
        list.sort((a, b) =>
            a.exact_hash !== b.exact_hash
                ? Number(b.exact_hash) - Number(a.exact_hash)
                : a.path < b.path
                  ? -1
                  : a.path > b.path
                    ? 1
                    : 0,
        );
        matches[clipId] = list;
    }
    return { matches };
}

// ── Imported bytes ───────────────────────────────────────────────────────────────────────

/** Extensions a drag-drop import never writes (they run on double-click). */
const FORBIDDEN_IMPORT_EXTS = new Set(
    (
        "exe com scr pif bat cmd ps1 psm1 vbs vbe js jse wsf wsh msi msp lnk url reg hta cpl dll " +
        "ocx sys jar sh command desktop app"
    ).split(" "),
);

/** `import_file_extension`: alphanumeric, at most 8 chars, dangerous ones become `bin`. */
export function importFileExtension(paths: PathOps, fileName: string): string {
    const raw = (paths.extension(fileName) ?? "").replace(/[A-Z]/g, (c) => c.toLowerCase());
    const cleaned = [...raw]
        .filter((c) => /^[0-9a-z]$/.test(c))
        .slice(0, 8)
        .join("");
    return cleaned.length === 0 || FORBIDDEN_IMPORT_EXTS.has(cleaned) ? "bin" : cleaned;
}

/**
 * `media_paths::import_target_dir`: `<project dir>/<stem>_media` for a saved project, else
 * `<local root>/unsaved/<session>`; `null` when neither applies.
 */
export function importTargetDir(
    paths: PathOps,
    projectPath: string | null,
    localRoot: string | null,
    session: string,
): string | null {
    if (projectPath !== null) {
        const stem = paths.fileStem(projectPath);
        if (stem !== null && stem.length > 0) {
            const parent = paths.parent(projectPath);
            const dir = parent === null ? "." : parent;
            return paths.join(dir, `${stem}_media`);
        }
    }
    return localRoot === null ? null : paths.join(paths.join(localRoot, "unsaved"), session);
}
