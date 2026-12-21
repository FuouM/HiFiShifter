/**
 * Port of the media commands of src-tauri `commands/timeline.rs`: `add_clip_take_from_media`,
 * `import_media_files_as_takes`, `import_audio_bytes`, `replace_clip_source`,
 * `check_source_files_changed` and `search_source_file_replacements`.
 *
 * The audio engine's cache evictions and waveform-cache invalidation of a source replacement
 * belong to the DSP stage; pitch analysis and the background channel scan go to the host
 * hooks (`schedulePitchOrig`, `requestChannelScan`).
 */

import { base64Decode } from "../kernel/base64.ts";
import {
    applyResolution,
    precomputeDecision,
    precomputeDecisionsGrouped,
} from "../kernel/channelPolicy.ts";
import { importAudioItem } from "../kernel/clipCreate.ts";
import { PathOps } from "../kernel/host.ts";
import { newUuid } from "../kernel/ids.ts";
import {
    addMediaTakesClip,
    evaluateSourceFileChanges,
    importFileExtension,
    importTargetDir,
    mediaTake,
    replaceClipSources,
    searchSourceFileReplacements,
    sourceFileCheckList,
} from "../kernel/mediaTakes.ts";
import { ensureProjectEndSec } from "../kernel/takes.ts";
import { addTrack } from "../kernel/tracks.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import { decode, SerdeError } from "../serde/codec.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type {
    ClipTake,
    SearchSourceFileMode,
    TimelineStatePayload,
} from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { bool, num, requireString, requireStrings, str, type CommandArgs } from "./args.ts";
import { clipPolicy } from "./clipStateCommands.ts";
import { errorPayload } from "./editCommands.ts";
import type { Session } from "./session.ts";

const OP = {
    takeAddMedia: "take_add_media",
    importMedia: "import_media",
    replaceClipSource: "replace_clip_source",
} as const;

const paths = (session: Session) => new PathOps(session.host.fs.flavor);

/**
 * `add_clip_take_from_media`: a take of `sourcePath` on the clip (named `name` unless blank,
 * else after the file), with the import channel decision; unreadable media adds nothing.
 */
export async function addClipTakeFromMedia(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    const clipId = requireString(args, "clipId");
    const path = requireString(args, "sourcePath").trim();
    const fs = session.host.fs;
    const info = path.length > 0 && fs.audioHeader ? await fs.audioHeader(path) : null;
    const decision = await precomputeDecision(
        { fs },
        path,
        info?.channels ?? null,
        null,
        session.settings.channelImportPolicy,
    );
    const tl = session.timeline;
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip === undefined) return errorPayload(session, `clip not found: ${clipId}`, true);
    if (info === null)
        return errorPayload(session, `unreadable or unsupported media: ${path}`, true);
    if (bool(args?.checkpoint) ?? true) session.checkpointTimeline(OP.takeAddMedia);
    const name = str(args?.name);
    const take = mediaTake(
        path,
        info,
        name !== null && name.trim().length > 0 ? name : (paths(session).fileName(path) ?? "Take"),
        session.settings.loopNewClipsDefault,
        true,
    );
    applyResolution(take, decision);
    clip.takes.push(take);
    return session.publishEditWithProject();
}

/**
 * `import_media_files_as_takes`: the readable files become the takes of one new clip at
 * `startSec` (else the playhead); missing or unreadable files are listed in `missing_files`.
 */
export async function importMediaFilesAsTakes(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    const fs = session.host.fs;
    const ops = paths(session);
    const takes: ClipTake[] = [];
    const missing: string[] = [];
    for (const raw of requireStrings(args, "paths")) {
        const path = raw.trim();
        if (path.length === 0) continue;
        const info = (await fs.exists(path)) && fs.audioHeader ? await fs.audioHeader(path) : null;
        if (info === null) {
            missing.push(path);
            continue;
        }
        const name = ops.fileName(path) ?? "Take";
        takes.push(mediaTake(path, info, name, session.settings.loopNewClipsDefault, false));
    }
    if (takes.length > 0) {
        const decisions = await precomputeDecisionsGrouped(
            { fs },
            takes.map((t) => ({
                sourcePath: t.source_path,
                sourceChannels: t.source_channels,
                region: null,
            })),
            session.settings.channelImportPolicy,
        );
        takes.forEach((t, i) => applyResolution(t, decisions[i]));
    }
    if (takes.length === 0) {
        const payload = errorPayload(session, "no readable media file for takes", true);
        payload.missing_files!.push(...missing);
        return payload;
    }

    const tl = session.timeline;
    session.checkpointTimeline(OP.importMedia);
    const requested = str(args?.trackId);
    const trackId =
        (requested !== null && tl.tracks.some((t) => t.id === requested) ? requested : null) ??
        tl.selected_track_id ??
        tl.tracks[0]?.id ??
        addTrack(tl, "Track", null, null);
    const root = resolveRootTrackId(tl, trackId);
    const start = Math.max(num(args?.startSec) ?? tl.playhead_sec, 0);
    const clipId = await addMediaTakesClip(
        fs,
        tl,
        takes,
        trackId,
        start,
        session.settings.loopNewClipsDefault,
    );
    const clip = tl.clips.find((c) => c.id === clipId)!;
    ensureProjectEndSec(tl, start + clip.length_sec);
    tl.selected_clip_id = clipId;
    tl.playhead_sec = start;
    const payload = session.publishEditWithProject();
    payload.missing_files = missing.length > 0 ? missing : null;
    if (root !== null) session.host.schedulePitchOrig?.(root);
    return payload;
}

// ── import_audio_bytes ───────────────────────────────────────────────────────────────────

/** Decoded size cap (1 GiB) and the matching base64 length cap. */
const MAX_IMPORT_AUDIO_BYTES = 1024 * 1024 * 1024;
const MAX_IMPORT_AUDIO_BASE64_LEN = (MAX_IMPORT_AUDIO_BYTES / 3) * 4 + 4;

/** `import_audio_bytes_error`: the default timeline, failed, with the reason. */
function importBytesError(message: string): unknown {
    return {
        ok: false,
        tracks: [],
        clips: [],
        selected_track_id: null,
        selected_clip_id: null,
        bpm: 120,
        playhead_sec: 0,
        project_sec: null,
        missing_files: [message],
        tempo_map: null,
    };
}

const importSessions = new WeakMap<Session, string>();

/** `AppState::import_session_id`: `YYYYmmdd-HHMMSS-<8 hex>`, stable for the session. */
function importSessionId(session: Session): string {
    let id = importSessions.get(session);
    if (id === undefined) {
        const d = new Date(session.host.nowMs ? session.host.nowMs() : Date.now());
        const p = (v: number) => String(v).padStart(2, "0");
        const stamp = `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`;
        id = `${stamp}-${newUuid().replace(/-/g, "").slice(0, 8)}`;
        importSessions.set(session, id);
    }
    return id;
}

/** `import_target_dir`, created; `null` when it can't be resolved or made. */
async function targetDir(session: Session): Promise<string | null> {
    const dir = importTargetDir(
        paths(session),
        session.project.path,
        session.host.localDataDir ?? null,
        importSessionId(session),
    );
    if (dir === null) return null;
    try {
        await session.host.fs.createDirAll?.(dir);
    } catch {
        return null;
    }
    return dir;
}

/**
 * `import_audio_bytes`: dropped bytes written as `import_<uuid>.<ext>` into the project media
 * directory (else the unsaved-session one), then imported like `import_audio_item` under the
 * original file name. Failures return the default timeline with `ok: false`.
 */
export async function importAudioBytes(session: Session, args: CommandArgs): Promise<unknown> {
    const fileName = requireString(args, "fileName");
    const data = requireString(args, "base64Data");
    if (data.length > MAX_IMPORT_AUDIO_BASE64_LEN)
        return importBytesError("import_audio_too_large");
    const decoded = base64Decode(data);
    if (!decoded.ok) return importBytesError(`base64 decode failed: ${decoded.error}`);
    if (decoded.bytes.length === 0) return importBytesError("decoded audio payload is empty");

    const ops = paths(session);
    const file = `import_${newUuid().replace(/-/g, "")}.${importFileExtension(ops, fileName)}`;
    const dir = (await targetDir(session)) ?? session.host.tempDir ?? null;
    if (dir === null) return importBytesError("no directory for imported media");
    const path = ops.join(dir, file);
    const fs = session.host.fs;
    try {
        await fs.writeFileAtomic(path, decoded.bytes);
    } catch (e) {
        return importBytesError(
            `failed to write imported file to ${path}: ${e instanceof Error ? e.message : String(e)} (imported media is stored next to the project, in the <project name>_media folder)`,
        );
    }
    const header = fs.audioHeader ? await fs.audioHeader(path) : null;
    if (header === null) {
        await fs.deleteFile?.(path).catch(() => undefined);
        return importBytesError(`media_has_no_audio_or_unsupported_codec: ${path}`);
    }
    const decision = await precomputeDecision(
        { fs },
        path,
        header.channels,
        null,
        session.settings.channelImportPolicy,
    );

    const tl = session.timeline;
    session.checkpointTimeline(OP.importMedia);
    const hasTrack = args !== null && args !== undefined && "trackId" in args;
    const trackId = !hasTrack ? null : (str(args.trackId) ?? addTrack(tl, "Track", null, null));
    const clipId = await importAudioItem(
        { fs, paths: ops },
        tl,
        path,
        trackId,
        num(args?.startSec),
        decision,
        fileName,
        clipPolicy(session),
    );
    const clip = tl.clips.find((c) => c.id === clipId);
    const root = clip === undefined ? null : resolveRootTrackId(tl, clip.track_id);
    const compose = root !== null && tl.tracks.some((t) => t.id === root && t.compose_enabled);
    const payload = session.publishEditWithProject();
    if (compose) session.host.startClipSyllables?.(clipId);
    return toIpcValue("TimelineStatePayload", payload);
}

// ── Source replacement and integrity ─────────────────────────────────────────────────────

/**
 * `replace_clip_source`: the clips' active takes (and with `replaceSameSource` every clip of
 * the same sources) point at the new file; the channel scan is requested afterwards.
 */
export async function replaceClipSource(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    const clipIds = requireStrings(args, "clipIds");
    const newPath = requireString(args, "newSourcePath");
    session.checkpointTimeline(OP.replaceClipSource);
    await replaceClipSources(
        session.host.fs,
        session.timeline,
        clipIds,
        newPath,
        bool(args?.replaceSameSource) ?? false,
    );
    session.host.onTimelinePublished?.(session.timeline);
    const payload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    session.host.requestChannelScan?.();
    return payload;
}

/** `check_source_files_changed`: sources deleted or modified since they were recorded. */
export async function checkSourceFilesChanged(session: Session): Promise<unknown> {
    const items = sourceFileCheckList(session.timeline);
    const result = await evaluateSourceFileChanges(session.host.fs, items);
    return toIpcValue("CheckSourceFilesChangedPayload", result);
}

/** `search_source_file_replacements`: candidate files for the clips' sources under a folder. */
export async function searchSourceFileReplacementsCommand(
    session: Session,
    args: CommandArgs,
): Promise<unknown> {
    const folder = requireString(args, "folderPath");
    const clipIds = requireStrings(args, "clipIds");
    let mode: SearchSourceFileMode;
    try {
        mode = decode(
            "SearchSourceFileMode",
            (args?.searchMode ?? null) as Wire,
        ) as SearchSourceFileMode;
    } catch (e) {
        if (e instanceof SerdeError)
            throw new Error(`invalid args: \`searchMode\`: ${e.message}`, { cause: e });
        throw e;
    }
    const result = await searchSourceFileReplacements(
        session.host.fs,
        paths(session),
        session.timeline,
        folder,
        clipIds,
        mode,
    );
    return toIpcValue("SearchSourceFileMatchesPayload", result);
}
