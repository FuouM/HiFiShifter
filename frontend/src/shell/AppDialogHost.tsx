/**
 * App-level dialog family around the dock workspace: unsaved-changes,
 * newer-project, save-version-conflict, skipped-files and source-file dialogs
 * (`components/layout/AppDialogs`), MIDI tempo-map import, project import
 * options, quick search, the voicebank workspace, folder import and the mobile
 * project library.
 */
import type { ReactNode } from "react";
import { useAppDispatch, useAppSelector } from "../app/hooks";
import { AppDialogs } from "../components/layout/AppDialogs";
import { FolderImportHost } from "../components/layout/FolderImportHost";
import { ImportProjectDialog } from "../components/layout/ImportProjectDialog";
import { ProjectLibrarySheet } from "../components/layout/ProjectLibrarySheet";
import { MidiTempoMapImportDialog } from "../components/layout/midiEditor/MidiTempoMapImportDialog";
import { importMidiAsClip } from "../features/session/thunks/importThunks";
import { CommandPaletteHost } from "../components/layout/commandPalette/CommandPaletteHost";
import type { ActionId } from "../features/keybindings/types";
import { VoicebankQuickSearch } from "../features/voicebank/VoicebankQuickSearch";
import { VoicebankWorkspace } from "../features/voicebank/VoicebankWorkspace";
import { isPluginMode } from "../services/hostCapabilities";
import type { SourceFileMonitor } from "../features/session/useSourceFileMonitor";
import type { ImportPreferences } from "./useImportPreferences";
import type { ProjectLifecycle } from "./useProjectLifecycle";
import { selectTempoMap } from "../features/session/selectors/document";
import {
    selectReaperSkippedFilesDialog,
    selectSaveVersionConflictDialog,
    selectVocalShifterSkippedFilesDialog,
} from "../features/session/selectors/jobs";

export interface AppDialogHostProps {
    project: ProjectLifecycle;
    sourceFiles: SourceFileMonitor;
    /** Tempo-map import dialog state (`tempoMapImportPath` / `closeMidiTempoMapImport`). */
    importPrefs: Pick<ImportPreferences, "tempoMapImportPath" | "closeMidiTempoMapImport">;
    quickSearchOpen: boolean;
    onCloseQuickSearch: () => void;
    commandPaletteOpen: boolean;
    onCloseCommandPalette: () => void;
    runCommandPaletteAction: (actionId: ActionId) => void;
    /** The workspace, rendered between the project dialogs and the overlays. */
    children: ReactNode;
}

export function AppDialogHost({
    project,
    sourceFiles,
    importPrefs,
    quickSearchOpen,
    onCloseQuickSearch,
    commandPaletteOpen,
    onCloseCommandPalette,
    runCommandPaletteAction,
    children,
}: AppDialogHostProps) {
    const dispatch = useAppDispatch();
    const { tempoMapImportPath } = importPrefs;
    const hasExistingTempoMap = useAppSelector((state) => Boolean(selectTempoMap(state)));
    const vocalShifterSkippedFilesDialog = useAppSelector(selectVocalShifterSkippedFilesDialog);
    const reaperSkippedFilesDialog = useAppSelector(selectReaperSkippedFilesDialog);
    const saveVersionConflictDialog = useAppSelector(selectSaveVersionConflictDialog);
    const { projectImportPick, setProjectImportPick, setProjectLibraryOpen } = project;
    return (
        <>
            {/* App 级对话框族（渲染层见 components/layout/AppDialogs.tsx） */}
            <AppDialogs
                vocalShifterSkippedFilesDialog={vocalShifterSkippedFilesDialog}
                reaperSkippedFilesDialog={reaperSkippedFilesDialog}
                saveVersionConflictDialog={saveVersionConflictDialog}
                {...project.dialogs}
                sourceFiles={sourceFiles}
            />

            {/*
              从 MIDI 导入**速度映射**：工程级命令，与"导入一个片段"是两件事。
              对话框本身只回答"这三类事件要不要写进工程"。
            */}
            <MidiTempoMapImportDialog
                key={tempoMapImportPath ?? "tempo-map-closed"}
                open={tempoMapImportPath != null}
                midiPath={tempoMapImportPath}
                onOpenChange={(next) => {
                    if (!next) importPrefs.closeMidiTempoMapImport();
                }}
                onConfirm={(selection) => {
                    const path = tempoMapImportPath;
                    if (!path) return;
                    void dispatch(
                        importMidiAsClip({
                            midiPath: path,
                            trackIndices: [],
                            // 导入速度映射时音符时间沿用文件自身速度（不做全局缩放）。
                            noteBpmMode: "midi",
                            importAsTempoMap: true,
                            importTempo: selection.tempo,
                            importTimeSignature: selection.timeSignature,
                            importKeySignature: selection.keySignature,
                        }),
                    );
                }}
            />

            <ImportProjectDialog
                key={
                    projectImportPick.open
                        ? (projectImportPick.path ?? "project-import-open")
                        : "project-import-closed"
                }
                open={projectImportPick.open}
                projectPath={projectImportPick.path}
                hasExistingTempoMap={hasExistingTempoMap}
                onOpenChange={(open) => setProjectImportPick((prev) => ({ ...prev, open }))}
                onConfirm={project.handleImportProjectConfirmed}
            />

            {children}
            {/* Quick Search Popup */}
            <VoicebankQuickSearch open={quickSearchOpen} onClose={onCloseQuickSearch} />
            <CommandPaletteHost
                open={commandPaletteOpen}
                onClose={onCloseCommandPalette}
                runAction={runCommandPaletteAction}
            />
            {!isPluginMode() && <VoicebankWorkspace />}
            {/*
              目录导入的宿主：监听"导入文件夹"请求、扫描、必要时弹选项对话框。
              挂在最外层是因为三个入口（系统拖放 / 文件浏览器拖拽 / 右键菜单）分散在
              不同位置 —— 只有一份对话框状态，才不会出现"两个面板各弹一个"。
            */}
            <FolderImportHost />
            {/* 工程库：移动端「打开工程」的列表表面（见 `handleOpenProject`）。 */}
            <ProjectLibrarySheet
                open={project.projectLibraryOpen}
                onClose={() => setProjectLibraryOpen(false)}
                onOpenProject={(path) => project.handleOpenRecentProject(path)}
                onImportFromDevice={() => {
                    setProjectLibraryOpen(false);
                    void project.handleImportProject();
                }}
            />
        </>
    );
}
