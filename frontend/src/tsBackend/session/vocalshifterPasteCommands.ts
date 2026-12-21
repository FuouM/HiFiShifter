/**
 * Port of `paste_vocalshifter_clipboard` (src-tauri `commands/vocalshifter_clipboard.rs` and
 * its wrapper): the newest file in VocalShifter's clipboard folder is either a `.clb` parameter
 * line, pasted into the selected track's root aligned to the parameter selection, or a
 * `.clb.vshp` / `.clb.vsp` project whose selected items are imported at the playhead.
 *
 * The folder (`std::env::temp_dir()/vocalshifter_tmp`) is the host's
 * `SessionHost.vocalShifterClipboardDir`; without it there is nothing to find. The channel
 * import policy and pitch scheduling go through the same hooks as the project import.
 */

import { populateClipFileMetadata } from "../kernel/fileMeta.ts";
import { PathOps, readWholeFile } from "../kernel/host.ts";
import { mergeImport, pitchSourceRoots } from "../kernel/interchange/merge.ts";
import {
    CLB_ERROR,
    findLatestClipboard,
    parseClbFile,
    pasteClbPoints,
} from "../kernel/interchange/vocalshifter/clb.ts";
import { importVspClipboard } from "../kernel/interchange/vocalshifter/clipboard.ts";
import { DEFAULT_VSP_ENCODING } from "../kernel/interchange/vocalshifter/format.ts";
import { ParamSelectionWindow, type SelectionFrameRange } from "../kernel/paramSelection.ts";
import type { Clip, TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import { index, str, type CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

/** `HistoryOp` keys of this command. */
const OP = { paramPaste: "param_paste", importVocalShifter: "import_vocalshifter" } as const;

type Reply = Record<string, unknown>;

/** `selectionRanges`: `{startFrame, frameCount}` items, or null when absent or mistyped. */
function selectionRanges(v: unknown): SelectionFrameRange[] | null {
    if (!Array.isArray(v)) return null;
    const out: SelectionFrameRange[] = [];
    for (const r of v) {
        const startFrame = index((r as Record<string, unknown> | null)?.startFrame);
        const frameCount = index((r as Record<string, unknown> | null)?.frameCount);
        if (startFrame === null || frameCount === null)
            throw new Error("invalid args: `selectionRanges` must hold startFrame / frameCount");
        out.push({ startFrame, frameCount });
    }
    return out;
}

/** The arguments' selection window (`ParamSelectionWindow::new`). */
export function selectionWindowFromArgs(args: CommandArgs): ParamSelectionWindow {
    return new ParamSelectionWindow(
        selectionRanges(args?.selectionRanges),
        index(args?.selectionStartFrame),
        index(args?.selectionMaxFrames),
    );
}

/** `paste_clb_pitch_data` on a parsed file: the points, then one `param_paste` step. */
export async function pasteClbFile(
    session: Session,
    path: string,
    window: ParamSelectionWindow,
    activeParam: string | null,
): Promise<Reply> {
    const points = await parseClbFile(session.host.fs, path);
    if (!points.ok) return { ok: false, error: points.error };
    const out = pasteClbPoints(session.timeline, points.value, window, activeParam, () =>
        session.checkpointTimeline(OP.paramPaste),
    );
    if (out.ok) session.host.onTimelinePublished?.(session.timeline);
    return out;
}

/** `paste_vsp_project`: the selected items at the playhead, as one undo step. */
export async function pasteVspProject(session: Session, path: string): Promise<Reply> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    const data = await readWholeFile(fs, path);
    if (data === null) return { ok: false, error: CLB_ERROR.ioError };

    const tl = session.timeline;
    // Display order is the Vec order (normalized DFS).
    const ordered = tl.tracks.map((t) => t.id);
    const selectedIdx = Math.max(
        tl.selected_track_id === null ? 0 : ordered.indexOf(tl.selected_track_id),
        0,
    );
    // Orders may be sparse: new tracks start past both the counter and the largest order.
    const nextTrackOrder = Math.max(
        tl.next_track_order,
        tl.tracks.reduce((m, t) => Math.max(m, t.order), 0) + 1,
    );
    const imported = await importVspClipboard(
        data,
        ops.parent(path) ?? ".",
        tl.playhead_sec,
        selectedIdx,
        ordered,
        nextTrackOrder,
        {
            fs,
            paths: ops,
            loopNewClipsDefault: session.settings.loopNewClipsDefault,
            encoding: session.host.systemEncoding ?? DEFAULT_VSP_ENCODING,
        },
    );
    if (!imported.ok) return { ok: false, error: `clipboard_parse_failed: ${imported.error}` };
    const result = imported.value;
    // No channel layout in a VocalShifter clipboard either: the import policy decides.
    await session.host.applyChannelPolicy?.(result.timeline.clips);
    const compose = Object.keys(result.timeline.params_by_root_track).sort();
    const prepared: Clip[] = [];
    for (const clip of result.timeline.clips) {
        const copy = structuredClone(clip);
        await populateClipFileMetadata(fs, copy);
        prepared.push(copy);
    }

    session.checkpointTimeline(OP.importVocalShifter);
    const live = session.timeline;
    mergeImport(
        live,
        structuredClone(result.timeline.tracks),
        prepared,
        structuredClone(result.timeline.params_by_root_track),
        "vocalshifter_paste",
        compose,
    );
    session.host.onTimelinePublished?.(live);
    const schedule = session.host.schedulePitchOrig;
    if (schedule !== undefined) for (const root of pitchSourceRoots(live)) schedule(root);

    const payload: TimelineStatePayload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    const out = toIpcValue("TimelineStatePayload", payload) as Reply;
    out.created_clip_ids = result.timeline.clips.map((c) => c.id);
    out.created_track_ids = result.timeline.tracks.map((t) => t.id);
    if (result.skipped_files.length > 0) out.skipped_files = result.skipped_files;
    return out;
}

/** `paste_vocalshifter_clipboard`. */
export async function pasteVocalShifterClipboard(
    session: Session,
    args: CommandArgs,
): Promise<Reply> {
    const dir = session.host.vocalShifterClipboardDir;
    if (dir === undefined) return { ok: false, error: CLB_ERROR.notFound };
    const found = await findLatestClipboard(
        session.host.fs,
        new PathOps(session.host.fs.flavor),
        dir,
    );
    if (!found.ok) return { ok: false, error: found.error };
    const window = selectionWindowFromArgs(args);
    return found.value.kind === "pitch_data"
        ? pasteClbFile(session, found.value.path, window, str(args?.activeParam))
        : pasteVspProject(session, found.value.path);
}
