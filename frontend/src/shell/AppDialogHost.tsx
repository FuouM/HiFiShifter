/**
 * App-level dialog family around the dock workspace: unsaved-changes,
 * newer-project, save-version-conflict, skipped-files and source-file dialogs
 * (`components/layout/AppDialogs`), project import options, quick search,
 * folder import and the mobile project library.
 */
import type { ReactNode } from "react";
import { useAppSelector } from "../app/hooks";
import { AppDialogs } from "../components/layout/AppDialogs";
import { FolderImportHost } from "../components/layout/FolderImportHost";
import { ImportProjectDialog } from "../components/layout/ImportProjectDialog";
import { ProjectLibrarySheet } from "../components/layout/ProjectLibrarySheet";
import { QuickSearchPopup } from "../components/layout/QuickSearchPopup";
import type { SourceFileMonitor } from "../features/session/useSourceFileMonitor";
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
    quickSearchOpen: boolean;
    onCloseQuickSearch: () => void;
    /** The workspace, rendered between the project dialogs and the overlays. */
    children: ReactNode;
}

export function AppDialogHost({
    project,
    sourceFiles,
    quickSearchOpen,
    onCloseQuickSearch,
    children,
}: AppDialogHostProps) {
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

            <ImportProjectDialog
                key={projectImportPick.open ? (projectImportPick.path ?? "open") : "closed"}
                open={projectImportPick.open}
                projectPath={projectImportPick.path}
                hasExistingTempoMap={hasExistingTempoMap}
                onOpenChange={(open) => setProjectImportPick((prev) => ({ ...prev, open }))}
                onConfirm={project.handleImportProjectConfirmed}
            />

            {children}
            {/* Quick Search Popup */}
            <QuickSearchPopup open={quickSearchOpen} onClose={onCloseQuickSearch} />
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
