/**
 * Port of the timeline clipboard commands (src-tauri `commands/timeline_clipboard.rs`,
 * `clipboard.rs` and their wrappers): `copy_timeline_clips`, `copy_timeline_tracks`,
 * `paste_timeline_clipboard`, `has_timeline_clipboard`, `clipboard_kind`,
 * `write_clipboard_text`, `write_system_clipboard_object` and `read_system_clipboard_object`.
 *
 * The app keeps one logical clipboard slot (`hifishifter_clipboard::system_clipboard`): a copy of
 * clips or tracks writes a MessagePack project fragment there (with REAPERMedia beside it, so
 * the same selection pastes in REAPER), a param-line copy writes its JSON there, and the last
 * write wins. The slot itself is the host's (`HostClipboard.readObject` / `writeObject`); the
 * Rust sequence-number cache that spares the system clipboard is the host's business too. A
 * host without a clipboard reads nothing and refuses writes. Render-cache invalidation and the
 * render request after a paste wait for the DSP stage.
 */

import { populateClipFileMetadata } from "../kernel/fileMeta.ts";
import { PathOps } from "../kernel/host.ts";
import { clipHasPitchSource } from "../kernel/interchange/merge.ts";
import {
    exportClipsToReaper,
    type ReaperExportResult,
} from "../kernel/interchange/reaper/export.ts";
import {
    buildClipFragment,
    buildTrackFragment,
    decodeFragment,
    encodeFragment,
    mergeProjectFragment,
    type FragmentTrackPlacement,
    type ProjectFragment,
} from "../kernel/projectFragment.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type { TimelineState, TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import { pasteReaperClipboard } from "./interchangeCommands.ts";
import type { HostClipboard, Session } from "./session.ts";

/** `ErrorCode::TimelineClipboardEmpty`. */
export const TIMELINE_CLIPBOARD_EMPTY = "timeline_clipboard_empty";
/** What a host without a clipboard answers, as the Rust stubs on such platforms do. */
export const CLIPBOARD_UNSUPPORTED = "clipboard_unsupported_platform";
/** `system_clipboard::MAX_CLIPBOARD_TEXT_BYTES`. */
export const MAX_CLIPBOARD_TEXT_BYTES = 1024 * 1024;

/** `HistoryOp::PasteObjects`. */
const PASTE_OBJECTS = "paste_objects";

/** Param-line payload versions: v1 single-range `values`, v2 multi-range `segments`. */
const PARAM_PAYLOAD_VERSIONS: readonly number[] = [1, 2];
/** The plugin's host item clipboard (`host/reaper/clipboard.rs`), JSON in the same slot. */
const PLUGIN_HOST_FORMAT = "hifishifter-host-items-2";

type Reply = Record<string, unknown>;

function jsonObject(bytes: Uint8Array): Record<string, unknown> | null {
    try {
        const value: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
        return value !== null && typeof value === "object" && !Array.isArray(value)
            ? (value as Record<string, unknown>)
            : null;
    } catch {
        return null;
    }
}

/** `param_payload_value`: the JSON object when it is a param line of a known version. */
export function paramPayloadValue(bytes: Uint8Array): Record<string, unknown> | null {
    const value = jsonObject(bytes);
    if (value === null || value.kind !== "param") return null;
    const version = value.version;
    return typeof version === "number" &&
        Number.isInteger(version) &&
        PARAM_PAYLOAD_VERSIONS.includes(version)
        ? value
        : null;
}

/** `is_param_payload`: JSON with `kind: "param"` and a known version. */
export function isParamPayload(bytes: Uint8Array): boolean {
    return paramPayloadValue(bytes) !== null;
}

/** `is_plugin_host_clip_payload`. */
export function isPluginHostClipPayload(bytes: Uint8Array): boolean {
    return jsonObject(bytes)?.format === PLUGIN_HOST_FORMAT;
}

/** `fragment_summary_with_reaper`: the plain-text flavour written beside the payload. */
export function fragmentSummary(
    fragment: ProjectFragment,
    reaper: ReaperExportResult | null,
): string {
    const clips = fragment.timeline.clips.length;
    const tracks = fragment.timeline.tracks.length;
    let summary =
        fragment.kind === "clips"
            ? `HiFiShifter: ${clips} clip(s) copied (${tracks} track path(s)). Paste in HiFiShifter.`
            : fragment.kind === "tracks"
              ? `HiFiShifter: ${tracks} track(s) copied (${clips} clip(s)). Paste in HiFiShifter.`
              : `HiFiShifter: project fragment copied (${tracks} track(s), ${clips} clip(s)). Paste in HiFiShifter.`;
    if (reaper !== null && reaper.exported_clip_count > 0)
        summary += ` REAPERMedia: ${reaper.exported_clip_count} clip(s) exported. Paste in REAPER.`;
    return summary;
}

const UNSUPPORTED = { ok: false as const, error: CLIPBOARD_UNSUPPORTED };

/** `system_clipboard::write_bytes_with_reaper` through the host (a method call: hosts may be classes). */
async function writeObject(
    clipboard: HostClipboard | undefined,
    bytes: Uint8Array,
    summary: string,
    reaperMedia: Uint8Array | null,
): Promise<{ ok: true } | { ok: false; error: string }> {
    return (await clipboard?.writeObject?.(bytes, summary, reaperMedia)) ?? UNSUPPORTED;
}

type Read = { ok: true; value: Uint8Array | null } | { ok: false; error: string };

function readSlot(clipboard: HostClipboard | undefined): Promise<Read> {
    return clipboard?.readObject?.() ?? Promise.resolve(UNSUPPORTED);
}

/** `read_fragment`: anything that is not a usable fragment means "nothing to paste". */
async function readFragment(
    session: Session,
): Promise<{ ok: true; value: ProjectFragment } | { ok: false; error: string }> {
    const read = await readSlot(session.host.clipboard);
    if (!read.ok) return read;
    const bytes = read.value;
    if (bytes === null) return { ok: false, error: TIMELINE_CLIPBOARD_EMPTY };
    if (isParamPayload(bytes) || isPluginHostClipPayload(bytes))
        return { ok: false, error: TIMELINE_CLIPBOARD_EMPTY };
    const decoded = decodeFragment(bytes);
    return decoded.ok ? decoded : { ok: false, error: TIMELINE_CLIPBOARD_EMPTY };
}

/** `schedule_dyn_orig_for_roots`: the energy channel the REAPER export needs, once per root. */
function scheduleDynOrig(session: Session, roots: (string | null)[]): void {
    const schedule = session.host.scheduleDynOrig;
    if (schedule === undefined) return;
    const unique = [...new Set(roots.filter((r): r is string => r !== null))].sort();
    for (const root of unique) schedule(root);
}

/** The copy half shared by both copy commands. */
async function writeCopy(
    session: Session,
    built: { ok: true; value: ProjectFragment } | { ok: false; error: string },
    kind: string | null,
): Promise<Reply> {
    if (!built.ok) return { ok: false, error: built.error };
    const fragment = built.value;
    const ids = fragment.timeline.clips.map((c) => c.id);
    // The REAPER export reads the live timeline: a clip fragment carries no root params.
    let reaper: ReaperExportResult | null = null;
    if (ids.length > 0) {
        const exported = exportClipsToReaper(
            session.timeline,
            ids,
            session.settings.unvoicedPitchPolicy,
            new PathOps(session.host.fs.flavor),
        );
        if (exported.ok) reaper = exported.value;
    }
    const written = await writeObject(
        session.host.clipboard,
        encodeFragment(fragment),
        fragmentSummary(fragment, reaper),
        reaper?.bytes ?? null,
    );
    if (!written.ok) return { ok: false, error: written.error };
    return {
        ok: true,
        kind: kind ?? fragment.kind,
        clipCount: fragment.timeline.clips.length,
        trackCount: fragment.timeline.tracks.length,
        reaperExportedClipCount: reaper?.exported_clip_count ?? 0,
        reaperSkippedClipCount: reaper?.skipped_clip_count ?? 0,
        reaperTrackCount: reaper?.track_count ?? 0,
    };
}

/** `copy_timeline_clips`: a clip fragment (or a track fragment of whole roots). */
export function copyTimelineClips(session: Session, clipIds: string[]): Promise<Reply> {
    const tl = session.timeline;
    scheduleDynOrig(
        session,
        clipIds.map((id) => {
            const clip = tl.clips.find((c) => c.id === id);
            return clip === undefined ? null : resolveRootTrackId(tl, clip.track_id);
        }),
    );
    return writeCopy(session, buildClipFragment(tl, clipIds, session.project.name), null);
}

/** `copy_timeline_tracks`: the tracks with their subtrees and ancestors. */
export function copyTimelineTracks(session: Session, trackIds: string[]): Promise<Reply> {
    const tl = session.timeline;
    scheduleDynOrig(
        session,
        trackIds.map((id) => resolveRootTrackId(tl, id)),
    );
    return writeCopy(session, buildTrackFragment(tl, trackIds, session.project.name), "tracks");
}

/** `paste_placement`: `new_tracks` / `tracks` append; anything else starts at the selection. */
export function pastePlacement(mode: string | null): FragmentTrackPlacement {
    const m = mode ?? "selected";
    return m === "new_tracks" || m === "tracks" ? "append_at_end" : "selected_tracks_relative";
}

function rootsOf(tl: TimelineState, clipIds: readonly string[], keep: (id: string) => boolean) {
    const roots = new Set<string>();
    for (const id of clipIds) {
        const clip = tl.clips.find((c) => c.id === id);
        if (clip === undefined || !keep(clip.id)) continue;
        const root = resolveRootTrackId(tl, clip.track_id);
        if (root !== null) roots.add(root);
    }
    return [...roots].sort();
}

/** `paste_fragment`: merged at the playhead as one undo step. */
async function pasteFragment(
    session: Session,
    fragment: ProjectFragment,
    mode: string | null,
): Promise<Reply> {
    // Rust reads the file metadata of the pasted clips under the lock; the merge only remaps
    // ids, so reading it on the fragment first gives the same takes without an await mid-edit.
    for (const clip of fragment.timeline.clips)
        await populateClipFileMetadata(session.host.fs, clip);

    session.checkpointTimeline(PASTE_OBJECTS);
    const tl = session.timeline;
    const merge = mergeProjectFragment(tl, fragment, {
        anchorSec: Math.max(tl.playhead_sec, 0),
        trackPlacement: pastePlacement(mode),
    });
    // Linked curves may land in existing roots: every clip of an affected root re-renders
    // (stage F). The roots also get pitch analysis when the fragment carried no pitch_orig.
    const affected = rootsOf(tl, merge.created_clip_ids, () => true);
    const pitchSources = rootsOf(tl, merge.created_clip_ids, (id) =>
        clipHasPitchSource(tl.clips.find((c) => c.id === id)!),
    );
    session.host.onTimelinePublished?.(tl);

    const payload: TimelineStatePayload = session.timelinePayload();
    payload.created_clip_ids = [...merge.created_clip_ids];
    payload.created_track_ids = [...merge.created_track_ids];
    payload.project = session.projectMetaPayload();

    const schedule = session.host.schedulePitchOrig;
    if (schedule !== undefined) {
        if (fragment.kind === "clips") for (const root of affected) schedule(root);
        for (const root of pitchSources) schedule(root);
    }

    const out = toIpcValue("TimelineStatePayload", payload) as Reply;
    out.sourceProject = fragment.source_project_name;
    out.importedTrackCount = merge.imported_track_count;
    out.importedClipCount = merge.imported_clip_count;
    return out;
}

/**
 * `paste_timeline_clipboard`: the HiFiShifter fragment, or else the REAPERMedia items (so
 * items copied in REAPER paste natively); both failures are reported together.
 */
export async function pasteTimelineClipboard(
    session: Session,
    mode: string | null,
): Promise<Reply> {
    const read = await readFragment(session);
    if (read.ok) return pasteFragment(session, read.value, mode);
    const fallback = (await pasteReaperClipboard(session)) as Reply;
    if (fallback.ok === true) return fallback;
    const reaperError =
        typeof fallback.error === "string" ? fallback.error : "reaper_clipboard_empty";
    return { ok: false, error: `${read.error}; Reaper clipboard: ${reaperError}` };
}

/** `has_timeline_clipboard`: what a paste would find (fragment first, then REAPERMedia). */
export async function hasTimelineClipboard(session: Session): Promise<Reply> {
    const read = await readFragment(session);
    if (read.ok) {
        const f = read.value;
        return {
            ok: true,
            available: true,
            kind: f.kind,
            clipCount: f.timeline.clips.length,
            trackCount: f.timeline.tracks.length,
            sourceProject: f.source_project_name,
        };
    }
    const reaper = (await session.host.clipboard?.hasReaperMedia()) ?? false;
    return reaper ? { ok: true, available: true, kind: "reaper" } : { ok: true, available: false };
}

/** `clipboard_kind`: "clips" | "tracks" | "project" | "param" | null (empty or foreign). */
export async function clipboardKind(session: Session): Promise<Reply> {
    const read = await readSlot(session.host.clipboard);
    if (!read.ok || read.value === null || read.value.length === 0) return { ok: true, kind: null };
    const decoded = decodeFragment(read.value);
    if (decoded.ok) return { ok: true, kind: decoded.value.kind };
    if (isParamPayload(read.value)) return { ok: true, kind: "param" };
    return { ok: true, kind: null };
}

/** `validate_clipboard_text`. */
export function validateClipboardText(text: string): string | null {
    if (text.length === 0) return "empty clipboard text";
    if (new TextEncoder().encode(text).length > MAX_CLIPBOARD_TEXT_BYTES)
        return "clipboard text too large";
    return null;
}

/** `write_clipboard_text`: plain text ("copy path", "copy link"). */
export async function writeClipboardText(session: Session, text: string): Promise<Reply> {
    const invalid = validateClipboardText(text);
    if (invalid !== null) return { ok: false, error: invalid };
    const written = (await session.host.clipboard?.writeText?.(text)) ?? UNSUPPORTED;
    return written.ok ? { ok: true } : { ok: false, error: written.error };
}

/**
 * `write_system_clipboard_object`: the frontend's param-line JSON into the slot, replacing
 * the timeline payload and REAPERMedia (last copy wins).
 */
export async function writeSystemClipboardObject(
    session: Session,
    payload: string,
    textSummary: string | null,
): Promise<Reply> {
    const summary =
        textSummary !== null && textSummary.trim().length > 0
            ? textSummary
            : "HiFiShifter data copied. Paste in HiFiShifter.";
    const written = await writeObject(
        session.host.clipboard,
        new TextEncoder().encode(payload),
        summary,
        null,
    );
    return written.ok ? { ok: true } : { ok: false, error: written.error };
}

/** `read_system_clipboard_object`: the slot as text; binary (a fragment) is "unavailable". */
export async function readSystemClipboardObject(session: Session): Promise<Reply> {
    const read = await readSlot(session.host.clipboard);
    if (!read.ok) return { ok: false, error: read.error };
    if (read.value === null) return { ok: true, available: false };
    try {
        const payload = new TextDecoder("utf-8", { fatal: true }).decode(read.value);
        return { ok: true, available: true, payload };
    } catch {
        return { ok: true, available: false };
    }
}
