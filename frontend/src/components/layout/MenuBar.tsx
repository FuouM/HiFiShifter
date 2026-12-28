/**
 * Main menu bar: assembles the menu definitions from `menuBar/` (plain data
 * built from session state), renders them through one generic renderer, and
 * hosts the dialogs its menus open. Items that have an app command run it
 * through the command table, the same path as their shortcut.
 */
import React, { useCallback, useEffect, useState } from "react";
import { isPluginMode, canImportAsTakes } from "../../services/hostCapabilities";
import { Flex } from "@radix-ui/themes";
import { useI18n } from "../../i18n/I18nProvider";
import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { shallowEqual } from "react-redux";
import { store, type RootState } from "../../app/store";
import {
    importAudioAtPosition,
    importAudioFromDialog,
    importMultipleAudioAtPosition,
} from "../../features/session/thunks/importThunks";
import type { MediaAudioStream } from "../../services/api/fileBrowser";
import { useAppTheme } from "../../theme/AppThemeProvider";
import { GlobeIcon } from "@radix-ui/react-icons";
import {
    selectMergedKeybindings,
    formatKeybindingList,
} from "../../features/keybindings/keybindingsSlice";
import type { ActionId } from "../../features/keybindings/types";
import {
    resolveCopyCutRoute,
    resolveEditOpRoute,
    resolvePasteRoute,
} from "../../features/keybindings/focusRouting";
import { getActiveSurface } from "../../features/uiFocus/focusSurface";
import { webApi } from "../../services/webviewApi";
import { emitWindowEvent } from "../../features/dock/windowEventBridge";
import { useRunAppCommand } from "../../features/commands/AppCommandRunner";
import { useDockLayoutMenuItems } from "../dock/useDockLayoutMenuItems";
import { useLogVerbosityMenu } from "./useLogVerbosityMenu";
import { isMobileForm } from "../../services/hostDetect";
import type { AutoBackupSettings } from "../../services/api/project";
import { AppDialog } from "../../ui/Dialog";
import { AppChoiceList } from "../../ui/ChoiceList";
import { AppBusy, AppNoticeDialog } from "../../ui";
import { copyTextToClipboard } from "../../utils/copyText";
import { logFolderNotice } from "./logFolderNotice";
import { buildEditMenu, buildTrackMenu } from "./menuBar/editTrackMenus";
import { EditOpDialogs } from "./menuBar/EditOpDialogs";
import { buildFileMenu } from "./menuBar/fileMenu";
import { buildHelpMenu, buildLanguageMenu } from "./menuBar/helpLanguageMenus";
import { MenuBarDialogs } from "./menuBar/MenuBarDialogs";
import { useMenuBarDialogState } from "./menuBar/useMenuBarDialogState";
import { MenuBarMenus } from "./menuBar/MenuBarMenus";
import type { MenuBuildContext } from "./menuBar/menuContext";
import { selectMenuBarSession, withCheck } from "./menuBar/menuModel";
import { buildOptionsMenu, type DmlAdapterEntry } from "./menuBar/optionsMenu";
import { buildViewMenu } from "./menuBar/viewMenu";
import { selectPlayheadSec, selectRuntime } from "../../features/session/selectors/transport";

interface MenuBarProps {
    onNewProject: () => void;
    onOpenProject: () => void;
    onOpenRecentProject: (projectPath: string) => void;
    onRecaptureMissingMedia: () => void;
    onExit: () => void;
    onImportMidiFromMenu: () => void;
    /** 从 MIDI 导入**速度映射**（工程级，不建片段）。 */
    onImportMidiTempoMapFromMenu: () => void;
    /** 打开应用级命令带（菜单是键盘之外的发现入口）。 */
    onOpenCommandPalette: () => void;
    onImportProject: () => void;
    autoBackupSettings: AutoBackupSettings;
    onAutoBackupSettingsSaved: (settings: AutoBackupSettings) => void;
    autoReloadModifiedMedia: boolean;
    onAutoReloadModifiedMediaChange: (value: boolean) => void;
    /** 为新的音频块启用循环（Loop / 循环源，默认开启）。 */
    loopNewClips: boolean;
    onLoopNewClipsChange: (value: boolean) => void;
}

export const MenuBar: React.FC<MenuBarProps> = ({
    onNewProject,
    onOpenProject,
    onOpenRecentProject,
    onRecaptureMissingMedia,
    onExit,
    onImportMidiFromMenu,
    onImportMidiTempoMapFromMenu,
    onOpenCommandPalette,
    onImportProject,
    autoBackupSettings,
    onAutoBackupSettingsSaved,
    autoReloadModifiedMedia,
    onAutoReloadModifiedMediaChange,
    loopNewClips,
    onLoopNewClipsChange,
}) => {
    const { t, tf, setLocale, plural, locale } = useI18n();
    const dispatch = useAppDispatch();
    const runCommand = useRunAppCommand();
    // 只选取本组件实际消费的字段子集并以 shallowEqual 比较：播放期间
    // runtime.playbackPositionSec 每 ~33ms 变一次，整片 session 的对象引用
    // 随之失效，若直接订阅整片会话状态，全部菜单定义会以 ≥30Hz 重建。
    const s = useAppSelector(selectMenuBarSession, shallowEqual);
    const gpuBackend = useAppSelector((state: RootState) => selectRuntime(state).gpuBackend);
    const theme = useAppTheme();
    const keybindings = useAppSelector(selectMergedKeybindings);
    const dialogs = useMenuBarDialogState();
    const { setOpen: setDialogOpen } = dialogs;
    // 导出诊断信息（含基准测试，耗时较长）进行中：菜单项禁用 + 模态提示，
    // 避免用户以为点击没生效而反复触发。
    const [diagnosticsExporting, setDiagnosticsExporting] = useState(false);
    // 纯通知对话框（取代此前的 window.alert）：错误报告用标题 + 正文两段。
    const [notice, setNotice] = useState<{
        title: React.ReactNode;
        message: React.ReactNode;
        /**
         * 设置后对话框多出一个「复制」动作。
         *
         * 【为什么正文是 ReactNode 而不是 string】插件里"打开日志文件夹"失败时
         * 要展示的是一段路径，它必须**可选中**（`data-hs-selectable`）—— 全站默认
         * `user-select: none`，纯字符串传不进去这个属性。
         */
        copyText?: string;
    } | null>(null);
    // `vendorId` / `deviceIdPci` 是持久化用的稳定标识（`vendor:device`）；
    // `deviceId` 只用于显示与本次进程内的对照，**不能**存盘（见 `UiSettings::ort_device_key`）。
    const [dmlAdapters, setDmlAdapters] = useState<DmlAdapterEntry[]>([]);

    // Fetch DML adapters on mount for GPU device selector.
    //
    // 【为什么插件里也要取】插件的推理设备子菜单现在可用（插件与独立 App 共用同一份
    // 设置与同一个内核，见 `editor/commands.rs` 的 `get_dml_adapters`）。此前这里
    // 直接早退，插件里 GPU 设备清单恒空 —— 子菜单即使打开也选不到具体显卡。
    useEffect(() => {
        import("../../services/api/core")
            .then(({ coreApi }) => coreApi.getDmlAdapters())
            .then((result) => {
                if (result.adapters && result.adapters.length > 0) {
                    setDmlAdapters(
                        result.adapters.map((a) => ({
                            deviceId: a.deviceId,
                            name: a.name,
                            memoryMb: a.dedicatedVideoMemoryMb,
                            vendorId: a.vendorId,
                            deviceIdPci: a.deviceIdPci,
                        })),
                    );
                }
            })
            .catch(() => {
                // DML adapters unavailable — device selector won't show
            });
    }, []);

    const [menuImportMode, setMenuImportMode] = useState<{
        audioPaths: string[];
        trackId: string | null;
        startSec: number;
    } | null>(null);
    const [mediaStreamImport, setMediaStreamImport] = useState<{
        path: string;
        streams: MediaAudioStream[];
        trackId: string | null;
        startSec: number;
    } | null>(null);

    /** 「视图」里的两个停靠二级菜单（停靠状态的订阅收在 DockLayoutMenu 模块内部）。 */
    const dockLayoutItems = useDockLayoutMenuItems({ withCheck });

    /** 「帮助」里的日志详细程度子菜单（含它自己的一份设置订阅）。 */
    const logVerbosity = useLogVerbosityMenu({
        onSaveFailed: (message) => setNotice({ title: tf("status_error_prefix"), message }),
    });

    // Context menu → export dialog (the edit-op dialogs listen in `EditOpDialogs`).
    useEffect(() => {
        const handler = (e: Event) => {
            if ((e as CustomEvent).detail?.dialog === "exportAudio") {
                setDialogOpen("exportAudio", true);
            }
        };
        window.addEventListener("hifi:openEditDialog", handler);
        return () => window.removeEventListener("hifi:openEditDialog", handler);
    }, [setDialogOpen]);

    // Status-bar MCP badge click -> the same Agent MCP dialog host.
    useEffect(() => {
        const open = () => setDialogOpen("mcp", true);
        window.addEventListener("hifi:openMcpDialog", open);
        return () => window.removeEventListener("hifi:openMcpDialog", open);
    }, [setDialogOpen]);

    /**
     * 获取某个操作的快捷键显示文本（未绑定 / 无绑定时返回空字符串，不显示）。
     *
     * 【绑了多个键就显示多个】用户既然绑了 `Ctrl+Shift+Z` 与 `Ctrl+Y` 两个，
     * 菜单里就必须让他看见两个 —— 只显示主绑定会让他以为备用键没生效。
     * 多个文本用 `;` 连接（与右键菜单、tooltip 走同一个 `formatKeybindingList`）。
     */
    function shortcutLabel(actionId: ActionId): string {
        return formatKeybindingList(keybindings[actionId], "");
    }

    /**
     * 派发编辑操作事件：与键盘快捷键共用同一裁决（focusRouting）。
     * copy/cut 按"当前选中了什么"路由（resolveCopyCutRoute，双选区并存时
     * 按 selectionContext 仲裁）；paste 按剪贴板载荷类型路由
     * （last-copy-wins，resolvePasteRoute），槽位为空/外来数据时才退回活动
     * 表面兜底。未收录的操作（参数编辑器专有：对话框确认、pasteVocalShifter
     * 等）落回参数编辑器通道，与既有行为一致。
     */
    const dispatchEditOp = useCallback(
        (op: string, data?: Record<string, unknown>) => {
            if (op === "copy" || op === "cut") {
                const channel = resolveCopyCutRoute({
                    surface: getActiveSurface(),
                    clipSelectionActive: s.multiSelectedClipIds.length > 0 || !!s.selectedClipId,
                    paramSelectionActive: s.paramSelectionActive,
                    selectionContext: s.selectionContext,
                });
                if (channel) {
                    emitWindowEvent(
                        channel === "hifi:timelineEditOp" ? "main" : "activeEditor",
                        channel,
                        { op, ...data },
                    );
                }
                return;
            }
            if (op === "paste") {
                void (async () => {
                    let kind: string | null = null;
                    try {
                        kind = (await webApi.clipboardKind()).kind ?? null;
                    } catch {
                        // 探测失败不阻塞粘贴。
                    }
                    const channel = resolvePasteRoute(kind, getActiveSurface());
                    if (channel) {
                        emitWindowEvent(
                            channel === "hifi:timelineEditOp" ? "main" : "activeEditor",
                            channel,
                            { op, ...data },
                        );
                    }
                })();
                return;
            }
            const channel = resolveEditOpRoute(getActiveSurface(), op, s.toolMode) ?? "hifi:editOp";
            emitWindowEvent(channel === "hifi:timelineEditOp" ? "main" : "activeEditor", channel, {
                op,
                ...data,
            });
        },
        [s],
    );

    const handleImportAudioFromMenu = useCallback(async () => {
        try {
            const res = (await dispatch(importAudioFromDialog()).unwrap()) as {
                canceled?: boolean;
                requiresModeChoice?: boolean;
                requiresStreamChoice?: boolean;
                audioPaths?: string[];
                mediaAudioStreams?: MediaAudioStream[];
                path?: string;
                trackId?: string | null;
                startSec?: number;
            };
            if (res?.canceled) {
                return;
            }
            if (res?.requiresStreamChoice && res.path) {
                setMediaStreamImport({
                    path: res.path,
                    streams: res.mediaAudioStreams ?? [],
                    trackId: res.trackId ?? s.selectedTrackId ?? null,
                    startSec:
                        typeof res.startSec === "number"
                            ? res.startSec
                            : (selectPlayheadSec(store.getState()) ?? 0),
                });
                return;
            }
            if (!res?.requiresModeChoice) {
                return;
            }
            if (!Array.isArray(res.audioPaths) || res.audioPaths.length <= 1) {
                return;
            }
            setMenuImportMode({
                audioPaths: res.audioPaths,
                trackId: res.trackId ?? s.selectedTrackId ?? null,
                startSec:
                    typeof res.startSec === "number"
                        ? res.startSec
                        : (selectPlayheadSec(store.getState()) ?? 0),
            });
        } catch {
            // Error state is already handled by session thunk reducers.
        }
    }, [dispatch, s.selectedTrackId]);

    /**
     * 导出诊断信息：先弹原生保存对话框选路径，再在后台打包并跑基准测试（较慢，
     * 约 20–60 秒）。期间用模态提示「仍在进行」并禁用菜单项，避免用户误以为点击
     * 没有反应而反复触发。
     */
    const handleExportDiagnostics = useCallback(async () => {
        const { pickDiagnosticsOutputPath, exportDiagnostics } =
            await import("../../services/api/diagnostics");
        try {
            // 对话框标题按当前语言传入：原生保存对话框的标题栏是用户可见 UI，
            // 不能在后端硬编码英文。
            const pick = await pickDiagnosticsOutputPath(tf("export_diagnostics_dialog_title"));
            if (!pick?.ok || !pick.path) return; // 用户取消
            setDiagnosticsExporting(true);
            const res = await exportDiagnostics(pick.path);
            if (!res.ok) {
                setNotice({
                    title: tf("status_error_prefix"),
                    message: res.error || tf("menu_export_diagnostics_failed"),
                });
                return;
            }
            /*
             * 移动端：把落点**直接说出来**。
             *
             * 桌面导出成功后由后端在资源管理器里定位文件，用户看得见；移动端没有
             * 这个动作（见 `platform::share`），而导出物落在
             * `Android/media/<pkg>/HiFiShifter` —— 那是文件管理器与 USB 都可见的
             * 位置，但用户不会知道。只报"成功"等于让他自己去找。
             */
            if (isMobileForm() && res.path) {
                setNotice({
                    title: tf("menu_export_diagnostics"),
                    message: <span data-hs-selectable="true">{res.path}</span>,
                    copyText: res.path,
                });
            }
        } catch (e) {
            setNotice({ title: tf("status_error_prefix"), message: String(e) });
        } finally {
            setDiagnosticsExporting(false);
        }
    }, [tf]);

    const handleOpenLogFolder = useCallback(async () => {
        const { openLogFolder } = await import("../../services/api/diagnostics");
        try {
            const res = await openLogFolder();
            // 判定收在纯函数里（logFolderNotice）—— 这段逻辑恰恰是用户抱怨过
            // 的地方，抽出来才有回归测试。
            const outcome = logFolderNotice(res, isPluginMode());
            if (outcome.kind === "none") return;
            if (outcome.kind === "error") {
                setNotice({
                    title: tf("status_error_prefix"),
                    message: outcome.detail || tf("menu_open_log_folder_failed"),
                });
                return;
            }
            /*
             * 日志没在写：**先说原因，再给路径**。用户点这个菜单时默认假设
             * 「那里有我刚才那次崩溃的记录」。档位是「无」时目录是空的 ——
             * 只显示路径等于让他去找一个永远不会出现的文件。
             */
            if (outcome.kind === "disabled") {
                setNotice({
                    title: tf("menu_open_log_folder"),
                    message: (
                        <>
                            <div>{tf("log_file_disabled_hint")}</div>
                            <span data-hs-selectable="true">{outcome.path}</span>
                        </>
                    ),
                    copyText: outcome.path,
                });
                return;
            }
            // 打不开时把路径摆出来，并且**必须能复制**：路径最容易手抄错，
            // 而「打不开」正是用户最需要把它交给我们的时候。
            setNotice({
                title: tf("menu_open_log_folder"),
                message: <span data-hs-selectable="true">{outcome.path}</span>,
                copyText: outcome.path,
            });
        } catch (e) {
            setNotice({
                title: tf("status_error_prefix"),
                message: String(e),
            });
        }
    }, [tf]);

    // 快捷键「导入媒体文件」→ 复用文件菜单的导入流程（多文件/多音轨选择）。
    useEffect(() => {
        const handler = () => {
            void handleImportAudioFromMenu();
        };
        window.addEventListener("hifi:importMediaFromMenu", handler);
        return () => window.removeEventListener("hifi:importMediaFromMenu", handler);
    }, [handleImportAudioFromMenu]);

    /*
     * ── 菜单条目（数据） ────────────────────────────────────────────────────
     *
     * 【为什么是数组而不是 JSX】全仓只有一套菜单表面（hs-menu）与一条条目渲染
     * 路径。写成 <DropdownMenu.Item> 时「视图」这张菜单里会混着两种条目来源，
     * 于是键盘、滚动、勾选、禁用态都要各写一遍 —— 而这正是本次要消除的分叉。
     *
     * 【条件项怎么表达】一律用条件展开（...(cond ? [x] : [])）。**分隔线必须跟着
     * 条件走**：写成「下一条带 separatorBefore」时，条件一旦为假就会留下一条孤立的
     * 分隔线（本仓在「粘贴 VocalShifter 剪贴板」那里踩过这个坑）。
     *
     * 【快捷键列】shortcutLabel() 与快捷键设置面板同源：绑了多个键就显示多个。
     *
     * The definitions live in `menuBar/` as plain functions of this context.
     */
    const ctx: MenuBuildContext = {
        t,
        tf,
        s,
        dispatch,
        shortcut: shortcutLabel,
        runCommand,
        openDialog: (dialog) => setDialogOpen(dialog, true),
        dispatchEditOp,
    };
    const menus = [
        {
            id: "file",
            label: t("menu_file"),
            items: buildFileMenu(ctx, {
                onNewProject,
                onOpenProject,
                onOpenRecentProject,
                onRecaptureMissingMedia,
                onExit,
                onImportMidiFromMenu,
                onImportMidiTempoMapFromMenu,
                onImportProject,
                importMedia: () => void handleImportAudioFromMenu(),
            }),
        },
        { id: "edit", label: t("menu_edit"), items: buildEditMenu(ctx) },
        { id: "track", label: t("menu_track"), items: buildTrackMenu(ctx) },
        {
            id: "view",
            label: t("menu_view"),
            items: buildViewMenu(ctx, { dockLayoutItems, onOpenCommandPalette, theme }),
        },
        {
            id: "options",
            label: t("menu_options"),
            items: buildOptionsMenu(ctx, {
                gpuBackend,
                dmlAdapters,
                autoReloadModifiedMedia,
                onAutoReloadModifiedMediaChange,
                loopNewClips,
                onLoopNewClipsChange,
            }),
        },
        {
            id: "help",
            label: t("menu_help"),
            items: buildHelpMenu(ctx, {
                logVerbosity,
                onOpenLogFolder: handleOpenLogFolder,
                onExportDiagnostics: () => void handleExportDiagnostics(),
                diagnosticsExporting,
            }),
        },
    ];
    const languageMenu = {
        id: "language",
        label: t("common_language"),
        items: buildLanguageMenu(ctx, locale, setLocale),
        trigger: (
            <Flex align="center" gap="1">
                <GlobeIcon width={14} height={14} />
                <span>{t("common_language")}</span>
            </Flex>
        ),
    };

    return (
        <Flex
            role="navigation"
            aria-label={t("a11y_app_menu")}
            data-hs-menu-bar=""
            align="center"
            /* 【为什么也换行】菜单栏此前是 flex-nowrap + overflow-x-auto，与主工具栏
               同一形态：窄窗口下出现横向滚动条，而 ui/Toolbar 已经把「滚动条吃高度、
               并把容器变成裁剪上下文」写成已知问题。菜单项都是唯一入口，不能像参数
               工具栏那样分级隐藏，因此同样按「行」降级：min-h- 让条形自然长高。
               下拉弹层由原语 portal 到 body，不受 overflow-hidden 影响。 */
            className="min-h-qt-bar-main bg-qt-panel border-b border-qt-border px-1 py-1 select-none z-50 flex-wrap items-center gap-x-1 gap-y-0.5 overflow-hidden min-w-0"
        >
            {/* 文件 / 编辑 / 轨道 / 视图 / 选项 / 帮助；语言在最右端 */}
            <MenuBarMenus menus={menus} endMenus={[languageMenu]} />

            <MenuBarDialogs
                dialogs={dialogs}
                autoBackupSettings={autoBackupSettings}
                onAutoBackupSettingsSaved={onAutoBackupSettingsSaved}
                searchSettingsDialogOpen={s.searchSettingsDialogOpen}
                editParam={s.editParam}
            />

            {/* 导出诊断信息进行中：含基准测试（约 20–60 秒），给出明确的进行中提示。
                不可中断（后端没有取消通道），因此屏蔽 Esc / 点击遮罩关闭
                —— 这一条现在由 `dismissible={false}` 表达，不再靠
                `onOpenChange={() => {}}` 把回调整个废掉。 */}
            <AppDialog
                open={diagnosticsExporting}
                onOpenChange={setDiagnosticsExporting}
                title={tf("menu_export_diagnostics")}
                size="sm"
                dismissible={false}
            >
                <Flex align="center" gap="3">
                    <AppBusy size="md" label={tf("menu_export_diagnostics_running")} />
                </Flex>
            </AppDialog>

            {/* 错误报告：取代此前的 window.alert（原生弹窗在 Tauri 里不可主题化、
                按钮不可本地化）。标题与正文分开，便于放系统错误原文。 */}
            <AppNoticeDialog
                open={notice !== null}
                onOpenChange={(open) => {
                    if (!open) setNotice(null);
                }}
                title={notice?.title ?? ""}
                message={notice?.message ?? ""}
                closeLabel={t("ok")}
                extraActions={
                    notice?.copyText
                        ? [
                              {
                                  id: "copy",
                                  label: tf("menu_open_log_folder_copy_path"),
                                  onClick: () => {
                                      void copyTextToClipboard(notice.copyText ?? "").then((ok) => {
                                          if (ok) {
                                              setNotice((current) =>
                                                  current
                                                      ? {
                                                            ...current,
                                                            title: tf(
                                                                "menu_open_log_folder_copied",
                                                            ),
                                                        }
                                                      : current,
                                              );
                                          }
                                      });
                                  },
                              },
                          ]
                        : undefined
                }
            />

            {/*
              菜单导入模式选择（多文件）。

              此前是手写模态：缺 Esc、无焦点管理、不抑制全局快捷键（框内按空格会触发
              播放）、无 Enter 默认动作，标题 13px（其余对话框是 20px），宽度写死
              380px（四档是 400/520/640/800）。改走 `AppDialog` 后这些一次对齐。
             */}
            <AppDialog
                open={menuImportMode !== null}
                onOpenChange={(open) => {
                    if (!open) setMenuImportMode(null);
                }}
                title={tf("import_dialog_title")}
                message={
                    menuImportMode
                        ? plural("import_files_selected", menuImportMode.audioPaths.length)
                        : null
                }
                size="sm"
                actions={[
                    {
                        id: "cancel",
                        label: tf("cancel"),
                        onClick: () => setMenuImportMode(null),
                    },
                ]}
            >
                <AppChoiceList
                    options={[
                        { id: "across-time", label: t("import_across_time") },
                        { id: "across-tracks", label: t("import_across_tracks") },
                        // 【插件里为什么整项不出现】多 take 的**新建**没有宿主对应
                        // （ARA 侧只能读宿主已有的 take）。一项永远选不动的选项只会
                        // 让用户先选错再被打回，所以整项隐藏。
                        ...(canImportAsTakes()
                            ? [{ id: "as-takes", label: t("import_as_takes") }]
                            : []),
                    ]}
                    onSelect={(id) => {
                        const mode = menuImportMode;
                        if (!mode) return;
                        setMenuImportMode(null);
                        void dispatch(
                            importMultipleAudioAtPosition({
                                audioPaths: mode.audioPaths,
                                mode: id as "across-time" | "across-tracks" | "as-takes",
                                trackId: mode.trackId,
                                startSec: mode.startSec,
                            }),
                        );
                    }}
                />
            </AppDialog>

            {/* 多音轨媒体：选择要导入的音轨（同样从手写模态迁入 UI 系统） */}
            <AppDialog
                open={mediaStreamImport !== null}
                onOpenChange={(open) => {
                    if (!open) setMediaStreamImport(null);
                }}
                title={tf("media_stream_select_title")}
                message={tf("media_stream_select_hint")}
                description={
                    mediaStreamImport ? (
                        <span className="block truncate">{mediaStreamImport.path}</span>
                    ) : null
                }
                size="md"
                actions={[
                    {
                        id: "cancel",
                        label: tf("cancel"),
                        onClick: () => setMediaStreamImport(null),
                    },
                ]}
            >
                <AppChoiceList
                    options={(mediaStreamImport?.streams ?? []).map((stream) => {
                        const meta = [
                            stream.codec,
                            stream.channels > 0 ? `${stream.channels} ch` : null,
                            stream.sampleRate > 0 ? `${stream.sampleRate} Hz` : null,
                            stream.title || stream.language,
                            stream.durationSec > 0 ? `${stream.durationSec.toFixed(2)} s` : null,
                        ].filter(Boolean);
                        return {
                            id: String(stream.index),
                            label: `${tf("media_stream_track")} ${stream.index + 1}`,
                            description: meta.join(" · "),
                        };
                    })}
                    onSelect={(id) => {
                        const m = mediaStreamImport;
                        if (!m) return;
                        setMediaStreamImport(null);
                        void dispatch(
                            importAudioAtPosition({
                                audioPath: m.path,
                                trackId: m.trackId,
                                startSec: m.startSec,
                                mediaAudioStreamIndex: Number(id),
                            }),
                        );
                    }}
                />
            </AppDialog>

            {/* Edit operation dialogs */}
            <EditOpDialogs s={s} dispatchEditOp={dispatchEditOp} />
        </Flex>
    );
};
