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
import {
    bool,
    index,
    num,
    optionalBools,
    optionalIndices,
    requireIndices,
    requireFloats,
    requireBool,
    requireIndex,
    requireNumber,
    requireRecords,
    requireString,
    requireStrings,
    str,
    type CommandArgs,
} from "./args.ts";
import * as clip from "./clipCommands.ts";
import * as params from "./paramCommands.ts";
import * as clipState from "./clipStateCommands.ts";
import * as midi from "./midiCommands.ts";
import * as settings from "./projectSettingsCommands.ts";
import * as edit from "./editCommands.ts";
import * as interchange from "./interchangeCommands.ts";
import * as clipboard from "./timelineClipboardCommands.ts";
import * as vsPaste from "./vocalshifterPasteCommands.ts";
import * as midiFiles from "./midiFileCommands.ts";
import * as midiTakes from "./midiTakeImportCommands.ts";
import * as midiClips from "./midiClipImportCommands.ts";
import * as clipCreate from "./clipCreateCommands.ts";
import * as appSettings from "./settingsCommands.ts";
import * as media from "./mediaTakeCommands.ts";
import * as pitchRef from "./pitchReferenceCommands.ts";
import { glueClipsCommand } from "./glueCommands.ts";
import * as diagnostics from "./diagnosticsCommands.ts";
import * as playback from "./playbackCommands.ts";
import * as audioExport from "./exportCommands.ts";
import { getClipPitchData, getPitchAnalysisProgress } from "./pitchAnalysisCommands.ts";
import {
    cancelPitchMidiExport,
    exportPitchToMidi,
    getPitchMidiExportProgress,
    previewPitchMidiExport,
} from "./pitchMidiExportCommands.ts";
import { scanAndConvertFakeStereo } from "./channelScanCommands.ts";
import * as paramBlocks from "./paramBlockCommands.ts";
import * as platform from "./platformCommands.ts";
import * as dialogs from "./dialogCommands.ts";
import * as fileBrowser from "./fileBrowserCommands.ts";
import { searchFilesRecursive, transliterate } from "./searchCommands.ts";
import * as notebook from "./notebookCommands.ts";
import { runTimedAutoBackup } from "./autoBackupCommands.ts";
import { importProject, importProjectDialog } from "./projectImportCommands.ts";
import type { Session } from "./session.ts";

export type { CommandArgs } from "./args.ts";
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
    save_project: async (s, args) => {
        const notes = str(args?.notesMarkdown);
        if (s.project.path === null) {
            // Mobile saves into the library; desktop asks for a path (stage G3).
            if (notes !== null) s.project.notesMarkdown = notes;
            const unnamed = await dialogs.saveUnnamedProject(s);
            if (unnamed !== null) return saveReply(unnamed);
        }
        return saveReply(await saveProject(s, notes));
    },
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

    // Stage D: tracks, takes, MIDI-take settings (editCommands.ts).
    add_track: (s, args) => timeline(edit.addTrackCommand(s, args)),
    add_track_tree: (s, args) => {
        const { timeline: payload, createdTrackIds } = edit.addTrackTreeCommand(s, args);
        // `json!` widens f32 before Tauri writes the text.
        return {
            timeline: toIpcValue("TimelineStatePayload", payload, true),
            createdTrackIds,
        };
    },
    remove_track: (s, args) => timeline(edit.removeTrackCommand(s, args)),
    duplicate_track: (s, args) => timeline(edit.duplicateTrackCommand(s, args)),
    move_track: (s, args) => timeline(edit.moveTrackCommand(s, args)),
    set_track_state: (s, args) => timeline(edit.setTrackStateCommand(s, args)),
    select_track: (s, args) => timeline(edit.selectTrackCommand(s, args)),
    set_project_length: (s, args) => timeline(edit.setProjectLengthCommand(s, args)),
    get_track_summary: (s, args) => edit.getTrackSummaryCommand(s, args),
    select_clip: (s, args) => timeline(edit.selectClipCommand(s, args)),
    set_clip_active_take: (s, args) => timeline(edit.setClipActiveTakeCommand(s, args)),
    cycle_clip_takes: (s, args) => timeline(edit.cycleClipTakesCommand(s, args)),
    pack_clips_into_takes: (s, args) => timeline(edit.packClipsIntoTakesCommand(s, args)),
    explode_clip_takes: (s, args) => timeline(edit.explodeClipTakesCommand(s, args)),
    duplicate_clip_take: (s, args) => timeline(edit.duplicateClipTakeCommand(s, args)),
    remove_clip_take: (s, args) => timeline(edit.removeClipTakeCommand(s, args)),
    rename_clip_take: (s, args) => timeline(edit.renameClipTakeCommand(s, args)),
    set_clip_take_reversed: (s, args) => timeline(edit.setClipTakeReversedCommand(s, args)),
    set_clip_take_channel_mode: (s, args) => timeline(edit.setClipTakeChannelModeCommand(s, args)),
    set_midi_pitch_source: (s, args) => timeline(edit.setMidiPitchSourceCommand(s, args)),
    set_midi_preview: (s, args) => timeline(edit.setMidiPreviewCommand(s, args)),

    // Stage D2: clip moves, removal, gaps, linked params, groups (clipCommands.ts).
    remove_clip: (s, args) => timeline(clip.removeClipsCommand(s, [requireString(args, "clipId")])),
    remove_clips: (s, args) =>
        timeline(clip.removeClipsCommand(s, requireStrings(args, "clipIds"))),
    move_clip: (s, args) => timeline(clip.moveClipCommand(s, args)),
    move_clips: (s, args) => timeline(clip.moveClipsListCommand(s, args)),
    get_clip_linked_params: (s, args) => clip.getClipLinkedParamsCommand(s, args),
    apply_clip_linked_params: (s, args) => timeline(clip.applyClipLinkedParamsCommand(s, args)),
    close_track_gaps: (s, args) => timeline(clip.closeTrackGapsCommand(s, args)),
    group_clips: (s, args) => timeline(clip.groupClipsCommand(s, args)),
    ungroup_clips: (s, args) => timeline(clip.ungroupClipsCommand(s, args)),
    toggle_group_disabled: (s, args) => timeline(clip.toggleGroupDisabledCommand(s, args)),
    set_clip_state: (s, args) => timeline(clipState.setClipStateCommand(s, args)),
    set_clips_state_bulk: (s, args) => timeline(clipState.setClipsStateBulkCommand(s, args)),
    split_clip: (s, args) => timeline(clipState.splitClipCommand(s, args)),
    split_clips_at: (s, args) => timeline(clipState.splitClipsAtCommand(s, args)),
    duplicate_clips_bulk: (s, args) => timeline(clipState.duplicateClipsBulkCommand(s, args)),
    add_clip: async (s, args) => timeline(await clipCreate.addClipCommand(s, args)),
    create_clips_bulk: async (s, args) =>
        timeline(await clipCreate.createClipsBulkCommand(s, args)),
    import_audio_item: async (s, args) =>
        timeline(await clipCreate.importAudioItemCommand(s, args)),

    add_clip_take_from_media: async (s, args) =>
        timeline(await media.addClipTakeFromMedia(s, args)),
    import_media_files_as_takes: async (s, args) =>
        timeline(await media.importMediaFilesAsTakes(s, args)),
    import_audio_bytes: (s, args) => media.importAudioBytes(s, args),
    replace_clip_source: async (s, args) => timeline(await media.replaceClipSource(s, args)),
    check_source_files_changed: (s) => media.checkSourceFilesChanged(s),
    search_source_file_replacements: (s, args) =>
        media.searchSourceFileReplacementsCommand(s, args),
    convert_clips_to_pitch_reference: async (s, args) =>
        timeline(await pitchRef.convertClipsToPitchReferenceCommand(s, args)),
    update_pitch_reference: (s, args) => timeline(pitchRef.updatePitchReferenceCommand(s, args)),
    glue_clips: async (s, args) => timeline(await glueClipsCommand(s, args)),
    scan_and_convert_fake_stereo: (s, args) => scanAndConvertFakeStereo(s, args),
    get_param_block_view: (s, args) => paramBlocks.getParamBlockView(s, args),
    set_param_block_edits: (s, args) => paramBlocks.setParamBlockEdits(s, args),
    restore_game_param_blocks: (s, args) => paramBlocks.restoreGameParamBlocks(s, args),
    ping: () => platform.ping(),
    get_about_info: (s) => platform.getAboutInfo(s),
    get_runtime_info: (s) => platform.getRuntimeInfo(s),
    consume_startup_project_path: (s) => platform.consumeStartupProjectPath(s),
    mark_frontend_ready: (s) => platform.markFrontendReady(s),
    close_window: (s) => platform.closeWindow(s),
    set_ui_locale: (s, args) => platform.setUiLocale(s, args),
    set_transport: (s, args) => platform.setTransport(s, args),
    get_surface_profile: (s) => platform.getSurfaceProfile(s),
    get_surface_insets: (s) => platform.getSurfaceInsets(s),
    set_system_bars: (s, args) => platform.setSystemBars(s, args),
    get_log_settings: (s) => platform.getLogSettings(s),
    set_log_settings: (s, args) => platform.setLogSettings(s, args),
    log_frontend_error: (s, args) => platform.logFrontendError(s, args),
    open_log_folder: (s) => platform.openLogFolder(s),

    // Dialogs and the project library (stage G3).
    open_audio_dialog: (s) => dialogs.openAudioDialog(s),
    open_audio_dialog_multi: (s) => dialogs.openAudioDialogMulti(s),
    open_audio_dialog_for_source: (s, args) =>
        dialogs.openAudioDialogForSource(
            s,
            requireString(args, "sourcePath"),
            requireString(args, "dialogTitle"),
        ),
    pick_output_path: (s) => dialogs.pickOutputPath(s),
    pick_directory: (s) => dialogs.pickDirectory(s),
    open_midi_dialog: (s) => dialogs.openMidiDialog(s),
    pick_midi_output_path: (s) => dialogs.pickMidiOutputPath(s),
    pick_files_bytes: (s, args) =>
        dialogs.pickFilesBytes(
            s,
            requireStrings(args, "extensions"),
            requireBool(args, "multiple"),
            num(args?.maxBytes),
        ),
    save_output_to_location: (s, args) =>
        dialogs.saveOutputToLocation(s, requireString(args, "path")),
    open_project_dialog: (s) => dialogs.openProjectDialog(s),
    import_project_dialog: (s) => importProjectDialog(s),
    pick_project_save_path: (s, args) =>
        dialogs.pickProjectSavePath(s, str(args?.format), str(args?.defaultName)),
    save_project_as: async (s, args) =>
        saveReply(await dialogs.saveProjectAs(s, str(args?.format), str(args?.notesMarkdown))),
    list_projects: (s) => dialogs.listProjects(s),

    // File browser (stage G4a).
    list_directory: (s, args) => {
        const options = args?.options as { includeHidden?: unknown } | null | undefined;
        return fileBrowser.listDirectory(
            s,
            requireString(args, "dirPath"),
            options?.includeHidden === true,
        );
    },
    stat_paths: (s, args) => fileBrowser.statPaths(s, requireStrings(args, "paths")),
    // Notebook (stage G5a).
    notebook_put_asset: (s, args) =>
        notebook.putAsset(
            s,
            requireString(args, "assetId"),
            requireString(args, "kind"),
            requireString(args, "ext"),
            str(args?.mime),
            requireString(args, "dataBase64"),
            args?.meta ?? null,
        ),
    notebook_read_asset: (s, args) => notebook.readAsset(s, requireString(args, "assetId")),
    notebook_list_assets: (s) => notebook.listAssets(s),
    notebook_remove_asset: (s, args) => notebook.removeAsset(s, requireString(args, "assetId")),
    notebook_prune_assets: (s) => notebook.pruneAssets(s),
    notebook_read_file_base64: (s, args) =>
        notebook.readFileBase64(s, requireString(args, "path"), index(args?.maxBytes)),
    notebook_read_clipboard_payload: (s) => notebook.readClipboardPayload(s),
    notebook_write_clipboard_payload: (s, args) =>
        notebook.writeClipboardPayload(
            s,
            requireString(args, "payloadBase64"),
            str(args?.textSummary),
        ),
    notebook_read_clipboard_image: (s) => notebook.readClipboardImage(s),
    notebook_export_document: (s, args) =>
        notebook.exportDocument(
            s,
            requireString(args, "suggestedName"),
            requireString(args, "extension"),
            requireString(args, "content"),
        ),
    notebook_save_asset_as: (s, args) =>
        notebook.saveAssetAs(s, requireString(args, "assetId"), str(args?.suggestedName)),
    // Search (stage G4b).
    search_files_recursive: (s, args) =>
        searchFilesRecursive(
            s,
            requireString(args, "dirPath"),
            requireString(args, "query"),
            args?.options,
        ),
    transliterate: (_s, args) => transliterate(requireStrings(args, "texts"), args?.options),
    collect_folder_media: (s, args) => {
        const o = args?.options as Record<string, unknown> | null | undefined;
        return fileBrowser.collectFolderMediaCommand(
            s,
            requireStrings(args, "dirs"),
            o === null || o === undefined
                ? null
                : {
                      recursive: o.recursive === true,
                      includeHidden: o.includeHidden === true,
                      maxFiles: typeof o.maxFiles === "number" ? o.maxFiles : null,
                  },
        );
    },
    create_directory: (s, args) =>
        fileBrowser.createDirectory(
            s,
            requireString(args, "parentDir"),
            requireString(args, "name"),
        ),
    rename_path: (s, args) =>
        fileBrowser.renamePath(s, requireString(args, "path"), requireString(args, "newName")),
    delete_paths: (s, args) =>
        fileBrowser.deletePaths(s, requireStrings(args, "paths"), requireBool(args, "permanent")),
    get_audio_file_info: (s, args) =>
        fileBrowser.getAudioFileInfo(s, requireString(args, "filePath")),
    get_media_audio_streams: (s, args) =>
        fileBrowser.getMediaAudioStreams(s, requireString(args, "filePath")),
    read_audio_preview: (s, args) =>
        fileBrowser.readAudioPreview(s, requireString(args, "filePath"), num(args?.maxFrames)),
    open_path_with_default_app: (s, args) =>
        fileBrowser.openPathWithDefaultApp(s, requireString(args, "path")),
    reveal_paths_in_file_manager: (s, args) =>
        fileBrowser.revealPaths(s, requireStrings(args, "paths"), "no paths given"),
    reveal_export_paths: (s, args) =>
        fileBrowser.revealPaths(s, requireStrings(args, "paths"), "no export paths found"),
    import_project: (s, args) =>
        importProject(
            s,
            requireString(args, "projectPath"),
            bool(args?.placeAtPlayhead),
            bool(args?.importTempoMap),
        ),

    // Settings (stage G).
    get_ui_settings: (s) => appSettings.getUiSettings(s),
    save_ui_settings: (s, args) => appSettings.saveUiSettings(s, args),
    ui_kv_dump: (s) => appSettings.uiKvDump(s),
    ui_kv_put: (s, args) => appSettings.uiKvPut(s, args),
    ui_kv_delete: (s, args) => appSettings.uiKvDelete(s, args),
    set_metronome: (s, args) => appSettings.setMetronome(s, args),
    cancel_clip_syllable_analysis: (s) => {
        s.host.cancelSyllableAnalysis?.();
        return { ok: true };
    },
    get_auto_backup_settings: (s) => appSettings.getAutoBackupSettings(s),
    save_auto_backup_settings: (s, args) => appSettings.saveAutoBackupSettings(s, args),
    // Stage G5b.
    run_timed_auto_backup: (s, args) => runTimedAutoBackup(s, requireString(args, "pathTemplate")),
    // Playback (stage F4).
    play_original: (s) => playback.playOriginal(s),
    stop_audio: (s) => playback.stopAudio(s),
    get_playback_state: (s) => playback.getPlaybackState(s),
    start_background_render: (s) => playback.startBackgroundRender(s),
    cancel_background_render: (s) => playback.cancelBackgroundRender(s),
    // Audio export (stage F3).
    get_export_audio_defaults: (s) => audioExport.getExportAudioDefaults(s),
    preview_export_audio_plan: (s, args) => audioExport.previewExportAudioPlan(s, args),
    export_audio_advanced: (s, args) => audioExport.exportAudioAdvanced(s, args),
    cancel_export_audio: (s) => audioExport.cancelExportAudio(s),
    quick_export_selected_clips: (s, args) => audioExport.quickExportSelectedClips(s, args),
    save_synthesized: (s, args) => audioExport.saveSynthesized(s, args),
    save_separated: (s, args) => audioExport.saveSeparated(s, args),
    // Stage G6.
    export_pitch_to_midi: (s, args) => exportPitchToMidi(s, args),
    preview_pitch_midi_export: (s, args) => previewPitchMidiExport(s, args),
    get_pitch_midi_export_progress: (s) => getPitchMidiExportProgress(s),
    cancel_pitch_midi_export: (s) => cancelPitchMidiExport(s),
    emit_ui_event: (s, args) => {
        const event = args?.event;
        if (typeof event !== "string") throw new Error("event missing");
        s.emit(event, args?.payload ?? null);
        return null;
    },
    export_layout_json: (s, args) => diagnostics.exportLayoutJson(s, requireString(args, "json")),
    export_theme_json: (s, args) =>
        diagnostics.exportThemeJson(
            s,
            requireString(args, "json"),
            requireString(args, "defaultFileName"),
        ),
    export_vibrato_presets_json: (s, args) =>
        diagnostics.exportVibratoPresetsJson(
            s,
            requireString(args, "json"),
            requireString(args, "defaultFileName"),
        ),
    pick_diagnostics_output_path: (s, args) =>
        diagnostics.pickDiagnosticsOutputPath(s, str(args?.dialogTitle)),
    export_diagnostics: (s, args) =>
        diagnostics.exportDiagnostics(
            s,
            requireString(args, "outputPath"),
            args?.frontendSettings ?? null,
        ),
    get_recording_settings: (s) => appSettings.getRecordingSettings(s),
    save_recording_settings: (s, args) => appSettings.saveRecordingSettings(s, args),
    get_midi_take: (s, args) => midi.getMidiTakeCommand(s, args),
    edit_midi_take: (s, args) => midi.editMidiTakeCommand(s, args),
    create_midi_clip: (s, args) => midi.createMidiClipCommand(s, args),
    attach_midi_pitch_source: (s, args) => timeline(midi.attachMidiPitchSourceCommand(s, args)),
    bake_midi_pitch_source: (s, args) => timeline(midi.bakeMidiPitchSourceCommand(s, args)),
    set_project_base_scale: (s, args) => settings.setProjectBaseScaleCommand(s, args),
    set_project_custom_scale: (s, args) => settings.setProjectCustomScaleCommand(s, args),
    set_project_timeline_settings: (s, args) => settings.setProjectTimelineSettingsCommand(s, args),
    set_project_stretch_settings: (s, args) => settings.setProjectStretchSettingsCommand(s, args),
    set_timeline_tempo_map: (s, args) => timeline(settings.setTimelineTempoMapCommand(s, args)),

    // Stage E5a: REAPER / VocalShifter import and REAPER paste (interchangeCommands.ts).
    open_reaper_dialog: (s) => interchange.openReaperDialog(s),
    import_reaper_project: (s, args) =>
        interchange.importReaperProject(s, requireString(args, "rppPath")),
    paste_reaper_clipboard: (s) => interchange.pasteReaperClipboard(s),
    has_reaper_clipboard: (s) => interchange.hasReaperClipboard(s),
    open_vocalshifter_dialog: (s) => interchange.openVocalShifterDialog(s),
    import_vocalshifter_project: (s, args) =>
        interchange.importVocalShifterProject(s, requireString(args, "vspPath")),

    get_clip_pitch_data: (s, args) => getClipPitchData(s, requireStrings(args, "clipIds")),
    get_pitch_analysis_progress: (s) => getPitchAnalysisProgress(s),
    // Stage E5c: the timeline clipboard (timelineClipboardCommands.ts).
    get_param_frames: (s, args) =>
        params.getParamFrames(s, {
            trackId: requireString(args, "trackId"),
            param: requireString(args, "param"),
            startFrame: requireIndex(args, "startFrame"),
            frameCount: requireIndex(args, "frameCount"),
            stride: index(args?.stride),
            binary: bool(args?.binary),
            withSentinel: bool(args?.withSentinel),
        }),
    set_param_frames: (s, args) =>
        params.setParamFrames(
            s,
            requireString(args, "trackId"),
            requireString(args, "param"),
            requireIndex(args, "startFrame"),
            requireFloats(args, "values"),
            bool(args?.checkpoint),
            optionalBools(args, "present"),
        ),
    restore_param_frames: (s, args) =>
        params.restoreParamFrames(
            s,
            requireString(args, "trackId"),
            requireString(args, "param"),
            requireIndex(args, "startFrame"),
            requireIndex(args, "frameCount"),
            bool(args?.checkpoint),
        ),
    get_static_param: (s, args) =>
        params.getStaticParam(s, requireString(args, "trackId"), requireString(args, "param")),
    set_static_param: (s, args) =>
        params.setStaticParam(
            s,
            requireString(args, "trackId"),
            requireString(args, "param"),
            requireNumber(args, "value"),
            bool(args?.checkpoint),
        ),
    stretch_track_linked_params: (s, args) =>
        params.stretchTrackLinkedParams(
            s,
            requireString(args, "trackId"),
            requireRecords(args, "mappings").map((m) => ({
                oldStartSec: requireNumber(m, "oldStartSec"),
                oldLengthSec: requireNumber(m, "oldLengthSec"),
                newStartSec: requireNumber(m, "newStartSec"),
                newLengthSec: requireNumber(m, "newLengthSec"),
            })),
            bool(args?.checkpoint),
        ),
    convert_mix_param: (s, args) =>
        params.convertMixParam(
            s,
            requireString(args, "trackId"),
            requireString(args, "from"),
            requireRecords(args, "ranges").map((r) => ({
                startFrame: requireIndex(r, "startFrame"),
                frameCount: requireIndex(r, "frameCount"),
            })),
        ),
    copy_timeline_clips: (s, args) =>
        clipboard.copyTimelineClips(s, requireStrings(args, "clipIds")),
    copy_timeline_tracks: (s, args) =>
        clipboard.copyTimelineTracks(s, requireStrings(args, "trackIds")),
    paste_timeline_clipboard: (s, args) => clipboard.pasteTimelineClipboard(s, str(args?.mode)),
    has_timeline_clipboard: (s) => clipboard.hasTimelineClipboard(s),
    clipboard_kind: (s) => clipboard.clipboardKind(s),
    write_clipboard_text: (s, args) => clipboard.writeClipboardText(s, requireString(args, "text")),
    write_system_clipboard_object: (s, args) =>
        clipboard.writeSystemClipboardObject(
            s,
            requireString(args, "payload"),
            str(args?.textSummary),
        ),
    read_system_clipboard_object: (s) => clipboard.readSystemClipboardObject(s),

    // Stage E5d: the VocalShifter clipboard (vocalshifterPasteCommands.ts).
    paste_vocalshifter_clipboard: (s, args) => vsPaste.pasteVocalShifterClipboard(s, args),

    // Stage E7b: MIDI files and the MIDI clipboard (midiFileCommands.ts).
    get_midi_tracks: (s, args) =>
        midiFiles.getMidiTracks(s, requireString(args, "midiPath"), str(args?.clipboardGuid)),
    read_midi_clipboard_to_memory: (s) => midiFiles.readMidiClipboardToMemory(s),
    import_midi_to_pitch: (s, args) =>
        midiFiles.importMidiToPitch(s, {
            midiPath: requireString(args, "midiPath"),
            trackIndices: requireIndices(args, "trackIndices"),
            selectionRanges: vsPaste.selectionRanges(args?.selectionRanges),
            fillGaps: bool(args?.fillGaps),
            noteBpmMode: str(args?.noteBpmMode),
            specifiedBpm: num(args?.specifiedBpm),
            importMidiBpmAsProject: bool(args?.importMidiBpmAsProject),
            clipboardGuid: str(args?.clipboardGuid),
            closeLeadingGap: bool(args?.closeLeadingGap),
        }),
    read_midi_file_notes: (s, args) =>
        midiFiles.readMidiFileNotes(s, requireString(args, "path"), num(args?.fallbackBpm)),
    read_midi_file_summary: (s, args) =>
        midiFiles.readMidiFileSummary(s, requireString(args, "path"), num(args?.fallbackBpm)),
    export_midi_take: (s, args) =>
        midiFiles.exportMidiTake(
            s,
            requireString(args, "clipId"),
            requireString(args, "outputPath"),
            optionalIndices(args, "noteIndices"),
        ),
    copy_midi_take: (s, args) =>
        midiFiles.copyMidiTake(s, requireString(args, "clipId"), str(args?.takeId)),
    copy_midi_notes: (s, args) =>
        midiFiles.copyMidiNotes(
            s,
            requireString(args, "clipId"),
            str(args?.takeId),
            requireIndices(args, "indices"),
        ),
    paste_midi_notes: (s, args) => midiFiles.pasteMidiNotes(s, num(args?.fallbackBpm)),

    // Stage E7c/E7d: MIDI files as MIDI-take and pitch-reference clips
    // (midiTakeImportCommands.ts, midiClipImportCommands.ts).
    import_midi_as_take: async (s, args) =>
        timeline(
            await midiTakes.importMidiAsTake(s, {
                midiPath: requireString(args, "midiPath"),
                trackIndices: requireIndices(args, "trackIndices"),
                trackId: str(args?.trackId),
                startSec: requireNumber(args, "startSec"),
                multiTrackMerge: bool(args?.multiTrackMerge),
                noteBpmMode: str(args?.noteBpmMode),
                specifiedBpm: num(args?.specifiedBpm),
                importMidiBpmAsProject: bool(args?.importMidiBpmAsProject),
                clipboardGuid: str(args?.clipboardGuid),
                closeLeadingGap: bool(args?.closeLeadingGap),
                midiPitchSource: bool(args?.midiPitchSource),
            }),
        ),
    replace_midi_take: async (s, args) =>
        timeline(
            await midiTakes.replaceMidiTake(s, {
                clipId: requireString(args, "clipId"),
                midiPath: requireString(args, "midiPath"),
                trackIndices: requireIndices(args, "trackIndices"),
                noteBpmMode: str(args?.noteBpmMode),
                specifiedBpm: num(args?.specifiedBpm),
                importMidiBpmAsProject: bool(args?.importMidiBpmAsProject),
                clipboardGuid: str(args?.clipboardGuid),
                closeLeadingGap: bool(args?.closeLeadingGap),
                multiTrackMerge: bool(args?.multiTrackMerge),
            }),
        ),
    import_midi_as_clip: async (s, args) =>
        timeline(
            await midiClips.importMidiAsClip(s, {
                midiPath: requireString(args, "midiPath"),
                trackIndices: requireIndices(args, "trackIndices"),
                trackId: str(args?.trackId),
                startSec: requireNumber(args, "startSec"),
                fillGaps: bool(args?.fillGaps),
                multiTrackMerge: bool(args?.multiTrackMerge),
                noteBpmMode: str(args?.noteBpmMode),
                specifiedBpm: num(args?.specifiedBpm),
                importMidiBpmAsProject: bool(args?.importMidiBpmAsProject),
                clipboardGuid: str(args?.clipboardGuid),
                closeLeadingGap: bool(args?.closeLeadingGap),
                importMidiAsTempoMap: bool(args?.importMidiAsTempoMap),
                importMidiTempo: bool(args?.importMidiTempo),
                importMidiTimeSignature: bool(args?.importMidiTimeSignature),
                importMidiKeySignature: bool(args?.importMidiKeySignature),
            }),
        ),
    replace_midi_clip_data: async (s, args) =>
        timeline(
            await midiClips.replaceMidiClipData(s, {
                clipId: requireString(args, "clipId"),
                midiPath: requireString(args, "midiPath"),
                trackIndices: requireIndices(args, "trackIndices"),
                fillGaps: bool(args?.fillGaps),
                noteBpmMode: str(args?.noteBpmMode),
                specifiedBpm: num(args?.specifiedBpm),
                importMidiBpmAsProject: bool(args?.importMidiBpmAsProject),
                clipboardGuid: str(args?.clipboardGuid),
                closeLeadingGap: bool(args?.closeLeadingGap),
            }),
        ),
    split_midi_clip_tracks: async (s, args) =>
        timeline(
            await midiTakes.splitMidiClipTracks(
                s,
                requireString(args, "clipId"),
                requireIndices(args, "trackIndices"),
            ),
        ),
};
