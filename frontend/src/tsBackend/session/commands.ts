/**
 * The commands the TS backend answers so far, by registry name. Each handler takes the named
 * arguments the registry builds for Tauri (`buildTauriArgs`), so a handler reads exactly what
 * the Rust `#[tauri::command]` of the same name receives, and returns the reply as the
 * WebView would receive it from Tauri (`toIpcValue`: f32 at f32 precision, skipped fields
 * absent).
 */

import { toIpcValue } from "../serde/ipcValue.ts";
import type { TimelineStatePayload } from "../serde/kernelSchema.gen.ts";
import {
    getTimelineState,
    newProject,
    openProject,
    saveProject,
    saveProjectToPath,
    setProjectNotes,
    type OpenProjectPayload,
    type SaveProjectReply,
} from "./projectCommands.ts";
import type { Session } from "./session.ts";

export type CommandArgs = Record<string, unknown> | undefined;
export type CommandHandler = (session: Session, args: CommandArgs) => unknown;

const timeline = (payload: TimelineStatePayload) => toIpcValue("TimelineStatePayload", payload);

/** `OpenProjectPayload`: the timeline flattened, the outcome fields only when set. */
function openReply(payload: OpenProjectPayload): unknown {
    const { error, project_version_too_new, project_file_version, current_project_file_version } =
        payload;
    const out = timeline(payload) as Record<string, unknown>;
    if (error !== null) out.error = error;
    if (project_version_too_new !== null) out.project_version_too_new = project_version_too_new;
    if (project_file_version !== null) out.project_file_version = project_file_version;
    if (current_project_file_version !== null)
        out.current_project_file_version = current_project_file_version;
    return out;
}

/** Save replies carry a timeline payload under `timeline` and project meta under `project`. */
function saveReply(reply: SaveProjectReply): unknown {
    const out: Record<string, unknown> = { ...reply };
    if (reply.timeline) out.timeline = timeline(reply.timeline as TimelineStatePayload);
    if (reply.project) out.project = toIpcValue("ProjectMetaPayload", reply.project);
    return out;
}

/** `common::timeline_error_payload`: a placeholder with no revision, so it never wins. */
function timelineErrorPayload(error: string): unknown {
    return {
        ok: false,
        tracks: [],
        clips: [],
        selected_track_id: null,
        selected_clip_id: null,
        bpm: 120.0,
        playhead_sec: 0.0,
        project_sec: null,
        missing_files: [error],
        tempo_map: null,
    };
}

const str = (v: unknown): string | null => (typeof v === "string" ? v : null);
const bool = (v: unknown): boolean | null => (typeof v === "boolean" ? v : null);

function requireString(args: CommandArgs, key: string): string {
    const v = args?.[key];
    if (typeof v !== "string") throw new Error(`invalid args: \`${key}\` must be a string`);
    return v;
}

function requireNumber(args: CommandArgs, key: string): number {
    const v = args?.[key];
    if (typeof v !== "number" || !Number.isFinite(v))
        throw new Error(`invalid args: \`${key}\` must be a number`);
    return v;
}

function ranges(v: unknown, key: string): Array<[number, number]> {
    if (!Array.isArray(v)) throw new Error(`invalid args: \`${key}\` must be an array`);
    return v.map((r) => {
        if (!Array.isArray(r) || r.length !== 2)
            throw new Error(`invalid args: \`${key}\` items must be pairs`);
        return [Number(r[0]), Number(r[1])] as [number, number];
    });
}

export const COMMAND_HANDLERS: Record<string, CommandHandler> = {
    get_timeline_state: (s) => timeline(getTimelineState(s)),
    get_project_meta: (s) => toIpcValue("ProjectMetaPayload", s.projectMetaPayload()),
    get_history_state: (s) => s.historyStateJson(),
    history_step: (s, args) => {
        const delta = requireNumber(args, "delta");
        if (delta === -1) return timeline(s.undoTimeline());
        if (delta === 1) return timeline(s.redoTimeline());
        return timelineErrorPayload("history step delta must be non-zero");
    },
    history_seek: (s, args) =>
        timeline(s.setHistoryPosition(requireNumber(args, "position"), "jump")),
    begin_undo_group: (s, args) => timeline(s.beginUndoGroup(str(args?.label))),
    end_undo_group: (s) => s.endUndoGroup(),
    record_param_selection_step: (s, args) =>
        s.recordParamSelectionStep(ranges(args?.before, "before"), ranges(args?.after, "after")),
    set_project_save_undo_history: (s, args) => {
        const enabled = bool(args?.enabled);
        if (enabled === null) throw new Error("invalid args: `enabled` must be a boolean");
        return {
            ok: true,
            project: toIpcValue("ProjectMetaPayload", s.setProjectSaveUndoHistory(enabled)),
        };
    },
    set_project_notes: (s, args) =>
        saveReply(setProjectNotes(s, requireString(args, "notesMarkdown"))),
    seal_project_notes_history: (s) => {
        s.sealNotesHistory();
        return { ok: true };
    },
    new_project: (s) => timeline(newProject(s)),
    open_project: async (s, args) =>
        openReply(await openProject(s, requireString(args, "projectPath"), bool(args?.force))),
    save_project: async (s, args) => saveReply(await saveProject(s, str(args?.notesMarkdown))),
    save_project_to_path: async (s, args) =>
        saveReply(
            await saveProjectToPath(
                s,
                requireString(args, "projectPath"),
                str(args?.notesMarkdown),
                bool(args?.force),
                str(args?.format),
            ),
        ),
};
