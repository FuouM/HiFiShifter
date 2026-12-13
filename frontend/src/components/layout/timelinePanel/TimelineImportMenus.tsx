/**
 * Floating menus shown after a file drop on the timeline: audio import mode
 * (across time / across tracks / as takes) and open-vs-import for project files.
 */

import React from "react";
import { canImportAsTakes } from "../../../services/hostCapabilities";
import { AppContextMenu } from "../../../ui/Menu";
import { useMenuShortcut } from "../../../ui/useMenuShortcut";
import {
    importAudioAtPosition,
    importMultipleAudioAtPosition,
} from "../../../features/session/thunks/importThunks";
import { emitExternalFileAction } from "../../../features/session/projectOpenEvents";
import type { TimelineStateResult } from "../timeline/hooks/useTimelineState";
import type { UseTimelineClipActionsResult } from "../timeline/hooks/useTimelineClipActions";
import type { useI18n } from "../../../i18n/I18nProvider";

type I18n = ReturnType<typeof useI18n>;

type ClipActions = UseTimelineClipActionsResult;

/** Pending drop of a HiFiShifter project file: offers open vs import. */
export type ProjectActionMenuState = {
    x: number;
    y: number;
    path: string;
} | null;

export interface TimelineImportMenusProps {
    importModeMenu: ClipActions["importModeMenu"];
    setImportModeMenu: ClipActions["setImportModeMenu"];
    projectActionMenu: ProjectActionMenuState;
    setProjectActionMenu: React.Dispatch<React.SetStateAction<ProjectActionMenuState>>;
    dispatch: TimelineStateResult["dispatch"];
    t: I18n["t"];
    tf: I18n["tf"];
}

/** Import-mode menu (audio drop) and project-file action menu (project drop). */
export function TimelineImportMenus({
    importModeMenu,
    setImportModeMenu,
    projectActionMenu,
    setProjectActionMenu,
    dispatch,
    t,
    tf,
}: TimelineImportMenusProps) {
    // 该菜单里「打开工程」的快捷键提示（与菜单栏「文件 → 打开工程」同一个动作）。
    // 取值是原始字符串，因此只有在用户真的改了绑定时才会让本面板重渲染。
    const openProjectShortcut = useMenuShortcut("project.open");
    return (
        <>
            {importModeMenu ? (
                <AppContextMenu
                    x={importModeMenu.x}
                    y={importModeMenu.y}
                    floating
                    ariaLabel={t("menu_import_media")}
                    onClose={() => setImportModeMenu(null)}
                    items={[
                        {
                            key: "across-time",
                            label: t("import_across_time"),
                            onSelect: () => {
                                const m = importModeMenu;
                                if (m.audioPaths.length === 1) {
                                    void dispatch(
                                        importAudioAtPosition({
                                            audioPath: m.audioPaths[0],
                                            trackId: m.trackId,
                                            startSec: m.startSec,
                                        }),
                                    );
                                } else {
                                    void dispatch(
                                        importMultipleAudioAtPosition({
                                            audioPaths: m.audioPaths,
                                            mode: "across-time",
                                            trackId: m.trackId,
                                            startSec: m.startSec,
                                        }),
                                    );
                                }
                            },
                        },
                        {
                            key: "across-tracks",
                            label: t("import_across_tracks"),
                            onSelect: () => {
                                const m = importModeMenu;
                                if (m.audioPaths.length === 1) {
                                    void dispatch(
                                        importAudioAtPosition({
                                            audioPath: m.audioPaths[0],
                                            trackId: null,
                                            startSec: m.startSec,
                                        }),
                                    );
                                } else {
                                    void dispatch(
                                        importMultipleAudioAtPosition({
                                            audioPaths: m.audioPaths,
                                            mode: "across-tracks",
                                            trackId: m.trackId,
                                            startSec: m.startSec,
                                        }),
                                    );
                                }
                            },
                        },
                        // 【插件里为什么整项不出现】多 take 的**新建**没有宿主
                        // 对应（ARA 侧只能读宿主已有的 take）；与 MenuBar 的
                        // 模式选择同一道闸，免得这里留下一个点了没反应的入口。
                        ...(canImportAsTakes()
                            ? [
                                  {
                                      key: "as-takes",
                                      label: t("import_as_takes"),
                                      onSelect: () => {
                                          const m = importModeMenu;
                                          void dispatch(
                                              importMultipleAudioAtPosition({
                                                  audioPaths: m.audioPaths,
                                                  mode: "as-takes",
                                                  trackId: m.trackId,
                                                  startSec: m.startSec,
                                              }),
                                          );
                                      },
                                  },
                              ]
                            : []),
                    ]}
                />
            ) : null}

            {projectActionMenu ? (
                <AppContextMenu
                    x={projectActionMenu.x}
                    y={projectActionMenu.y}
                    floating
                    ariaLabel={tf("import_project_dialog_title")}
                    onClose={() => setProjectActionMenu(null)}
                    items={[
                        {
                            key: "open-project",
                            label: t("menu_open_project"),
                            shortcut: openProjectShortcut,
                            onSelect: () =>
                                emitExternalFileAction("openProject", projectActionMenu.path),
                        },
                        {
                            key: "import-project",
                            label: tf("import_project_dialog_title"),
                            onSelect: () =>
                                window.dispatchEvent(
                                    new CustomEvent("hifi:importProjectPick", {
                                        detail: { path: projectActionMenu.path },
                                    }),
                                ),
                        },
                    ]}
                />
            ) : null}
        </>
    );
}
