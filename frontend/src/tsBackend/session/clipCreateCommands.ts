/**
 * Port of the clip creation commands (src-tauri `commands/timeline.rs`: `add_clip`,
 * `create_clips_bulk`, `import_audio_item`). The channel-policy decision is made before the
 * state change, as Rust does outside the timeline lock. Extracting one stream of a video,
 * GAME syllable analysis and the background channel scan are host hooks.
 */

import { precomputeDecision, precomputeDecisionsGrouped } from "../kernel/channelPolicy.ts";
import type { ChannelResolution } from "../kernel/channelPolicy.ts";
import {
    addClipWithSource,
    applyChannelDecisionToClip,
    createClipsBulk,
    importAudioItem,
    type ClipMediaEnv,
} from "../kernel/clipCreate.ts";
import { PathOps } from "../kernel/host.ts";
import { isVideoExtension } from "../kernel/interchange/common.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import { addTrack } from "../kernel/tracks.ts";
import { decode } from "../serde/codec.ts";
import type { CreateClipsBulkPayload, TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { index, num, requireString, str, type CommandArgs } from "./args.ts";
import { clipPolicy } from "./clipStateCommands.ts";
import type { Session } from "./session.ts";

/** `HistoryOp::key` of the commands here. */
const OP = { addClip: "add_clip", importMedia: "import_media" } as const;

const NOOP: ChannelResolution = { mode: null, record: null };

function mediaEnv(session: Session): ClipMediaEnv {
    return { fs: session.host.fs, paths: new PathOps(session.host.fs.flavor) };
}

/** `precompute_decision_for_source`: an empty or missing path decides nothing. */
function decisionForSource(session: Session, path: string | null): Promise<ChannelResolution> {
    const trimmed = path?.trim() ?? "";
    if (trimmed.length === 0) return Promise.resolve(NOOP);
    return precomputeDecision(
        { fs: session.host.fs },
        trimmed,
        null,
        null,
        session.settings.channelImportPolicy,
    );
}

/** `add_clip`: a blank clip, or one referencing media (channel policy applied). */
export async function addClipCommand(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    const sourcePath = str(args?.sourcePath);
    const decision = await decisionForSource(session, sourcePath);
    const env = mediaEnv(session);
    const tl = session.timeline;
    session.checkpointTimeline(OP.addClip);
    const id = await addClipWithSource(
        env,
        tl,
        str(args?.trackId),
        str(args?.name),
        num(args?.startSec),
        num(args?.lengthSec),
        sourcePath,
        clipPolicy(session),
    );
    applyChannelDecisionToClip(tl, id, decision);
    return session.publishEditWithProject();
}

/**
 * `create_clips_bulk`: templates without `sourceClipId` get the channel decision of their
 * source (decided per file); copies keep their source clip's takes.
 */
export async function createClipsBulkCommand(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    const payload = decode(
        "CreateClipsBulkPayload",
        (args?.payload ?? null) as Wire,
        "payload",
    ) as CreateClipsBulkPayload;
    const requests = payload.templates.map((t) => {
        const path = t.source_clip_id === null ? (t.source_path?.trim() ?? "") : "";
        return { sourcePath: path.length > 0 ? path : null, sourceChannels: null, region: null };
    });
    const grouped = await precomputeDecisionsGrouped(
        { fs: session.host.fs },
        requests,
        session.settings.channelImportPolicy,
    );
    const tl = session.timeline;
    session.checkpointTimeline(OP.addClip);
    const created = await createClipsBulk(mediaEnv(session), tl, payload, clipPolicy(session));
    created.forEach((id, i) => {
        if (payload.templates[i].source_clip_id === null)
            applyChannelDecisionToClip(tl, id, grouped[i]);
    });
    const reply = session.publishEditWithProject();
    reply.created_clip_ids = created;
    return reply;
}

/** The current state, flagged as a failed import with `error`. */
function importError(session: Session, error: string): TimelineStatePayload {
    const payload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    payload.ok = false;
    payload.created_clip_ids = [];
    payload.missing_files = [error];
    return payload;
}

/**
 * `import_audio_item`: a media file as a new clip. `trackId` absent uses the default track,
 * `null` creates a "Track"; a picked video stream is extracted first. Media that exists but
 * has no readable audio is refused.
 */
export async function importAudioItemCommand(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    try {
        return await importAudioItemInner(session, args);
    } finally {
        session.host.requestChannelScan?.();
    }
}

async function importAudioItemInner(
    session: Session,
    args: CommandArgs,
): Promise<TimelineStatePayload> {
    const audioPath = requireString(args, "audioPath");
    const streamIndex = index(args?.mediaAudioStreamIndex);
    const env = mediaEnv(session);
    let sourcePath = audioPath;
    if (streamIndex !== null && isVideoExtension(audioPath, env.paths)) {
        const extracted = session.host.extractAudioStream
            ? await session.host.extractAudioStream(audioPath, streamIndex)
            : { ok: false as const, error: "audio stream extraction is not available" };
        if (!extracted.ok) return importError(session, extracted.error);
        sourcePath = extracted.path;
    }

    const fs = session.host.fs;
    const exists = await fs.exists(sourcePath);
    const header = exists && fs.audioHeader ? await fs.audioHeader(sourcePath) : null;
    if (exists && header === null)
        return importError(session, `media_has_no_audio_or_unsupported_codec: ${sourcePath}`);
    const decision = await precomputeDecision(
        { fs },
        sourcePath,
        header?.channels ?? null,
        null,
        session.settings.channelImportPolicy,
    );

    const tl = session.timeline;
    session.checkpointTimeline(OP.importMedia);
    const hasTrack = args !== null && args !== undefined && "trackId" in args;
    const trackId = !hasTrack ? null : (str(args.trackId) ?? addTrack(tl, "Track", null, null));
    const clipId = await importAudioItem(
        env,
        tl,
        sourcePath,
        trackId,
        num(args?.startSec),
        decision,
        null,
        clipPolicy(session),
    );
    const clip = tl.clips.find((c) => c.id === clipId);
    const root = clip === undefined ? null : resolveRootTrackId(tl, clip.track_id);
    const compose = root !== null && tl.tracks.some((t) => t.id === root && t.compose_enabled);
    const payload = session.publishEditWithProject();
    if (compose) session.host.startClipSyllables?.(clipId);
    return payload;
}
