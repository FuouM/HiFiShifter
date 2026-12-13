/**
 * Project lifecycle of the app shell: new / open / open-recent / import /
 * exit behind the unsaved-changes prompt, the "project file is newer"
 * confirmation, the import-project options pick, the mobile project library,
 * and the external entry points (OS file open, window file events).
 */
import { useCallback, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { useAppDispatch, useAppSelector } from "../app/hooks";
import { store } from "../app/store";
import type {
    AppDialogsProps,
    ProjectVersionDialogState,
    UnsavedDialogState,
} from "../components/layout/AppDialogs";
import type {
    ExternalFileActionKind,
    ImportMidiRequestDetail,
} from "../features/session/projectOpenEvents";
import { saveProjectAsWithLastFormat } from "../features/session/saveProjectCommands";
import { importAudioFromPath } from "../features/session/thunks/importThunks";
import {
    importProjectFromPath,
    newProjectRemote,
    openProjectFromDialog,
    openProjectFromPath,
    openProjectFromPathForced,
    openReaperFromPath,
    openVocalShifterFromPath,
    pickProjectToImport,
    saveProjectRemote,
} from "../features/session/thunks/projectThunks";
import { useExternalFileEvents } from "../features/session/useExternalFileEvents";
import { useExternalProjectOpen } from "../features/session/useExternalProjectOpen";
import { useSaveVersionConflictActions } from "../features/session/useSaveVersionConflictActions";
import { appForm } from "../services/hostDetect";
import { useWindowLifecycle } from "./useWindowLifecycle";
import { selectProject } from "../features/session/selectors/document";
import { selectSaveVersionConflictDialog } from "../features/session/selectors/jobs";

export interface ProjectImportPick {
    open: boolean;
    path: string | null;
}

export interface ProjectLifecycleOptions {
    /** Window request to import a MIDI file (opens the MIDI-clip dialog). */
    onImportMidi: (detail: ImportMidiRequestDetail) => void;
}

/** `AppDialogs` props owned by the project lifecycle (the rest come from Redux). */
export type ProjectDialogProps = Omit<
    AppDialogsProps,
    | "vocalShifterSkippedFilesDialog"
    | "reaperSkippedFilesDialog"
    | "saveVersionConflictDialog"
    | "sourceFiles"
>;

export interface ProjectLifecycle {
    handleNewProject: () => void;
    handleOpenProject: () => void;
    handleOpenRecentProject: (path: string) => void;
    handleImportProject: () => Promise<void>;
    handleImportProjectConfirmed: (options: {
        placeAtPlayhead: boolean;
        importTempoMap: boolean;
    }) => void;
    handleExitApp: () => void;
    projectImportPick: ProjectImportPick;
    setProjectImportPick: Dispatch<SetStateAction<ProjectImportPick>>;
    projectLibraryOpen: boolean;
    setProjectLibraryOpen: Dispatch<SetStateAction<boolean>>;
    dialogs: ProjectDialogProps;
}

export function useProjectLifecycle({ onImportMidi }: ProjectLifecycleOptions): ProjectLifecycle {
    const dispatch = useAppDispatch();
    const projectDirty = useAppSelector((state) => selectProject(state).dirty);
    const projectPath = useAppSelector((state) => selectProject(state).path);
    const saveVersionConflictDialog = useAppSelector(selectSaveVersionConflictDialog);

    const [unsavedDialog, setUnsavedDialog] = useState<UnsavedDialogState>({
        open: false,
        mode: "switch",
    });
    // 打开工程时发现文件版本高于当前程序：等待用户确认是否继续尝试加载。
    const [projectVersionDialog, setProjectVersionDialog] = useState<ProjectVersionDialogState>({
        open: false,
        path: "",
        fileVersion: 0,
        currentVersion: 0,
    });
    const [projectImportPick, setProjectImportPick] = useState<ProjectImportPick>({
        open: false,
        path: null,
    });
    /**
     * 工程库（移动端「打开工程」的入口）。
     *
     * 【为什么移动端不再走 SAF】保存是写进固定目录、打开却要用户自己找一个
     * `.hshp` —— 用户看不到那个目录，于是「我保存的工程去哪了」与「我该打开
     * 哪个文件」两个问题都回答不了。库把打开变成「从列表里点一条」；SAF 保留
     * 给「从设备导入…」。
     */
    const [projectLibraryOpen, setProjectLibraryOpen] = useState(false);
    // 检测/处理互斥：避免窗口 focus、工程打开、文件选择对话框等事件叠加触发重复检测。
    const pendingUnsavedActionRef = useRef<null | (() => Promise<void>)>(null);

    const promptUnsavedAction = useCallback(
        (mode: "switch" | "exit", action: () => Promise<void>) => {
            pendingUnsavedActionRef.current = action;
            setUnsavedDialog({ open: true, mode });
        },
        [],
    );
    // Close guard, window/viewport bridges, focus-surface tracking, browser guards.
    const { closeWindowNow } = useWindowLifecycle({ promptUnsavedAction });

    const runOrPromptUnsavedAction = useCallback(
        (mode: "switch" | "exit", action: () => Promise<void>) => {
            if (!projectDirty) {
                // action 可能 reject（如 openProjectFromDialog().unwrap() 后端失败、
                // closeWindowNow 双双失败）：干净工程这一支没有弹窗，若不接住，
                // 拒绝会变成 unhandledrejection 被全局上报当成崩溃。错误状态已由
                // Redux 呈现给用户，这里只需静默吞掉。
                void action().catch(() => {});
                return;
            }
            promptUnsavedAction(mode, action);
        },
        [projectDirty, promptUnsavedAction],
    );

    const executePendingUnsavedAction = useCallback(async () => {
        const action = pendingUnsavedActionRef.current;
        const mode = unsavedDialog.mode;
        pendingUnsavedActionRef.current = null;
        setUnsavedDialog((current) => ({ ...current, open: false }));
        if (action) {
            try {
                await action();
            } catch (error) {
                pendingUnsavedActionRef.current = action;
                setUnsavedDialog({ open: true, mode });
                throw error;
            }
        }
    }, [unsavedDialog.mode]);

    const cancelUnsavedAction = useCallback(() => {
        pendingUnsavedActionRef.current = null;
        setUnsavedDialog((current) => ({ ...current, open: false }));
    }, []);

    const discardUnsavedAndContinue = useCallback(() => {
        void executePendingUnsavedAction().catch(() => {});
    }, [executePendingUnsavedAction]);
    const saveUnsavedAndContinue = useCallback(() => {
        void (async () => {
            try {
                const result = (await (
                    projectPath
                        ? dispatch(saveProjectRemote())
                        : saveProjectAsWithLastFormat(dispatch, store.getState)
                ).unwrap()) as {
                    canceled?: boolean;
                    versionConflict?: boolean;
                };
                if (result?.canceled || result?.versionConflict) {
                    return;
                }
                await executePendingUnsavedAction();
            } catch {
                // Keep the dialog open so the user can retry or cancel.
            }
        })();
    }, [dispatch, executePendingUnsavedAction, projectPath]);

    const showProjectVersionConfirmationIfNeeded = useCallback((result: unknown) => {
        const payload = result as
            | {
                  projectVersionTooNew?: boolean;
                  path?: string;
                  projectFileVersion?: number;
                  currentProjectFileVersion?: number;
              }
            | undefined;
        if (payload?.projectVersionTooNew && payload.path) {
            setProjectVersionDialog({
                open: true,
                path: payload.path,
                fileVersion: Number(payload.projectFileVersion ?? 0),
                currentVersion: Number(payload.currentProjectFileVersion ?? 0),
            });
        }
    }, []);

    const confirmContinueLoadingNewerProject = useCallback(() => {
        const path = projectVersionDialog.path;
        setProjectVersionDialog((current) => ({ ...current, open: false }));
        if (!path) return;
        void dispatch(openProjectFromPathForced(path));
    }, [dispatch, projectVersionDialog.path]);

    const cancelContinueLoadingNewerProject = useCallback(() => {
        setProjectVersionDialog((current) => ({ ...current, open: false }));
    }, []);

    // ── 保存/另存为目标存在版本不一致工程文件时的确认操作 ──
    const {
        cancel: cancelSaveVersionConflict,
        saveAs: saveAsFromVersionConflict,
        overwrite: continueForceSave,
    } = useSaveVersionConflictActions(dispatch, saveVersionConflictDialog);

    const handleNewProject = useCallback(() => {
        runOrPromptUnsavedAction("switch", async () => {
            await dispatch(newProjectRemote()).unwrap();
        });
    }, [dispatch, runOrPromptUnsavedAction]);

    const handleOpenProject = useCallback(() => {
        if (appForm() === "mobile") {
            // 未保存改动的确认发生在**真正打开**那一步（`handleOpenRecentProject`），
            // 因此这里只负责把库打开。
            setProjectLibraryOpen(true);
            return;
        }
        runOrPromptUnsavedAction("switch", async () => {
            const result = await dispatch(openProjectFromDialog()).unwrap();
            showProjectVersionConfirmationIfNeeded(result);
        });
    }, [dispatch, runOrPromptUnsavedAction, showProjectVersionConfirmationIfNeeded]);

    const handleOpenRecentProject = useCallback(
        (path: string) => {
            runOrPromptUnsavedAction("switch", async () => {
                const result = await dispatch(openProjectFromPath(path)).unwrap();
                showProjectVersionConfirmationIfNeeded(result);
            });
        },
        [dispatch, runOrPromptUnsavedAction, showProjectVersionConfirmationIfNeeded],
    );

    const handleImportProject = useCallback(async () => {
        try {
            const picked = await dispatch(pickProjectToImport()).unwrap();
            if (!picked?.ok || picked.canceled || !picked.path) {
                return;
            }
            setProjectImportPick({ open: true, path: picked.path });
        } catch {
            // Reducer already surfaces the error.
        }
    }, [dispatch]);

    const handleImportProjectConfirmed = useCallback(
        (options: { placeAtPlayhead: boolean; importTempoMap: boolean }) => {
            const { path } = projectImportPick;
            setProjectImportPick({ open: false, path: null });
            if (!path) return;
            void dispatch(
                importProjectFromPath({
                    projectPath: path,
                    placeAtPlayhead: options.placeAtPlayhead,
                    importTempoMap: options.importTempoMap,
                }),
            );
        },
        [dispatch, projectImportPick],
    );

    const handleExternalFileAction = useCallback(
        (kind: ExternalFileActionKind, path: string) => {
            const normalized = String(path ?? "").trim();
            if (!normalized) return;
            if (kind === "openProject") {
                runOrPromptUnsavedAction("switch", async () => {
                    const result = await dispatch(openProjectFromPath(normalized)).unwrap();
                    showProjectVersionConfirmationIfNeeded(result);
                });
                return;
            }
            if (kind === "importVocalShifter") {
                void dispatch(openVocalShifterFromPath(normalized));
                return;
            }
            if (kind === "importReaper") {
                void dispatch(openReaperFromPath(normalized));
                return;
            }
            if (kind === "importAudio") {
                void dispatch(importAudioFromPath(normalized));
            }
        },
        [dispatch, runOrPromptUnsavedAction, showProjectVersionConfirmationIfNeeded],
    );

    const handleExitApp = useCallback(() => {
        runOrPromptUnsavedAction("exit", closeWindowNow);
    }, [closeWindowNow, runOrPromptUnsavedAction]);

    // macOS LaunchServices / 启动参数的统一入口：先注册 Tauri 监听，再报告
    // 前端就绪，最后消费 pending 路径（详见 useExternalProjectOpen 的时序说明）。
    useExternalProjectOpen(handleExternalFileAction);

    // 外部文件事件（打开工程 / 导入工程 / 导入 MIDI）的窗口接线，见 useExternalFileEvents。
    useExternalFileEvents({
        onOpenProjectPath: handleExternalFileAction,
        onImportProjectPick: (path) => setProjectImportPick({ open: true, path }),
        onImportMidi,
    });

    return {
        handleNewProject,
        handleOpenProject,
        handleOpenRecentProject,
        handleImportProject,
        handleImportProjectConfirmed,
        handleExitApp,
        projectImportPick,
        setProjectImportPick,
        projectLibraryOpen,
        setProjectLibraryOpen,
        dialogs: {
            unsavedDialog,
            cancelUnsavedAction,
            discardUnsavedAndContinue,
            saveUnsavedAndContinue,
            projectVersionDialog,
            setProjectVersionDialog,
            cancelContinueLoadingNewerProject,
            confirmContinueLoadingNewerProject,
            cancelSaveVersionConflict,
            saveAsFromVersionConflict,
            continueForceSave,
        },
    };
}
