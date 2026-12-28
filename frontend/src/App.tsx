/**
 * Main-window composition: wires the shell hooks (boot, backend events,
 * project lifecycle, commands, polling, dock persistence) and lays out the
 * chrome (menu, toolbar, status bar), the dock workspace and the dialogs.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { MenuBar } from "./components/layout/MenuBar";
import { ActionBar } from "./components/layout/ActionBar";
import { ToolbarStrip } from "./components/layout/toolbar/ToolbarStrip";
import { HostAudioNotice } from "./features/ara/HostAudioNotice";
import { UiHealthNotice } from "./features/health/UiHealthNotice";
import { installFocusManager } from "./features/uiFocus/focusManager";
import { useGestureSessionWatchdog } from "./features/session/gestureWatchdog";
import { installUiStallWatchdog } from "./services/uiStallWatchdog";
import { usePluginModeBridges } from "./features/ara/usePluginModeBridges";
import { useAppSelector } from "./app/hooks";
import { useSaveProjectAsNotice } from "./features/session/useSaveProjectAsNotice";
import { useSourceFileMonitor } from "./features/session/useSourceFileMonitor";
import { useTransportPolling } from "./features/session/useTransportPolling";
import { useI18n } from "./i18n/I18nProvider";
import { announce, announceError } from "./a11y/announcerStore";
import { PitchAnalysisProvider } from "./contexts/PitchAnalysisContext";
import { DockRoot } from "./components/dock/DockRoot";
import { registerBuiltinPanels } from "./components/dock/registerBuiltinPanels";
import { attachBuiltinPanelComponents } from "./components/dock/attachBuiltinPanelComponents";
import { useDockPersistence } from "./features/dock/useDockPersistence";
import { useAppCommands } from "./features/commands/useAppCommands";
import { AppCommandRunnerContext } from "./features/commands/AppCommandRunner";
import type { ActionId } from "./features/keybindings/types";
import type { HostKeyStroke } from "./services/hostKeyRelay";
import { isPluginMode } from "./services/hostCapabilities";
import { AppChrome } from "./shell/AppChrome";
import { AppDialogHost } from "./shell/AppDialogHost";
import { DesktopStatusBar, MobileStatusBar } from "./shell/AppStatusBar";
import { DesktopChrome } from "./shell/DesktopChrome";
import { useAppPanelRenderers } from "./shell/appPanels";
import { useBackendEvents } from "./shell/backendEvents/useBackendEvents";
import { useAppBoot } from "./shell/useAppBoot";
import { useEditTelemetryFlush } from "./shell/useEditTelemetryFlush";
import { useImportPreferences } from "./shell/useImportPreferences";
import { useProjectLifecycle } from "./shell/useProjectLifecycle";
import { useStatusNotice } from "./shell/useStatusNotice";
import { selectHostAudio, selectProject } from "./features/session/selectors/document";
import {
    selectHistoryRedoDepth,
    selectHistoryUndoDepth,
} from "./features/session/selectors/editPipeline";
import { selectError, selectStatus } from "./features/session/selectors/jobs";
import { selectIsPlaying } from "./features/session/selectors/transport";

// 面板注册必须在首次渲染前完成：布局归一化要按注册表判定"这个面板还在不在"。
registerBuiltinPanels();
attachBuiltinPanelComponents();

const COMMAND_PALETTE_STROKE: HostKeyStroke = {
    code: "__command_palette__",
    ctrl: false,
    shift: false,
    alt: false,
    meta: false,
};

function AppInner() {
    // 手势会话看门狗：把窗口失焦 / 页面隐藏 / pointercancel 映射成一次显式收尾。
    // 挂一次就够 —— 会话深度是全局状态，不区分是哪个画布开的会。
    useGestureSessionWatchdog();
    /*
     * 主线程卡顿探针：心跳晚到多少，主线程就被占住了多久。没有它，
     * 「拖一下就整窗卡死」在日志里连一行都不会留下（见 services/uiStallWatchdog）。
     *
     * 【它只覆盖"卡了但活过来了"】心跳定时器跑在主线程上：主线程**永久**阻塞时
     * 它自己也不会触发。永久挂起由 `main.tsx` 里的看门狗负责（Worker 线程 +
     * 落盘，下次启动读出来上报）；两处都装会得到两份 Worker、两份日志本。
     */
    useEffect(() => installUiStallWatchdog(), []);
    // `window.hfsFocus.restore()` 是 Windows WM_SETFOCUS 的页面侧入口（见
    // editor/gui/windows.rs）；它只把焦点交给上次编辑表面或中性锚点，绝不再
    // 用 MoveFocus(NEXT) 选中第一个「文件」菜单按钮。
    useEffect(() => installFocusManager(), []);
    const { t, tVars } = useI18n();
    const notice = useStatusNotice();
    const { showNotice } = notice;

    const runtimeIsPlaying = useAppSelector(selectIsPlaying);
    const projectDirty = useAppSelector((state) => selectProject(state).dirty);
    // 移动外壳的顶栏标题：工程名。空名按 "Untitled" 显示（与窗口标题同一口径）。
    const projectName = useAppSelector((state) => selectProject(state).name || "Untitled");
    // Window/document names are part of the accessibility contract: screen readers
    // announce the document title when focus enters a window. Keep it in sync with
    // both the App and plugin editor (the plugin WebView shares this bundle).
    useEffect(() => {
        document.title = `HiFiShifter — ${projectName}${projectDirty ? " *" : ""}`;
    }, [projectName, projectDirty]);
    // 撤销/重做可用性。移动端没有菜单栏，按钮的置灰状态是**唯一**的可用性提示 ——
    // 桌面还能靠菜单项灰掉来表达，移动端只能靠这两枚按钮。
    const historyUndoDepth = useAppSelector(selectHistoryUndoDepth);
    const historyRedoDepth = useAppSelector(selectHistoryRedoDepth);
    const status = useAppSelector(selectStatus);
    const error = useAppSelector(selectError);
    // Discrete status updates are the existing user-visible outcome channel; mirror
    // them once into the single polite live region. The initial value is not news.
    const lastAnnouncedStatusRef = useRef<string | null>(null);
    useEffect(() => {
        if (lastAnnouncedStatusRef.current === null) {
            lastAnnouncedStatusRef.current = status;
            return;
        }
        if (status && status !== lastAnnouncedStatusRef.current) {
            lastAnnouncedStatusRef.current = status;
            announce(status);
        }
    }, [status]);
    useEffect(() => {
        if (error) announceError(tVars("a11y_announce_assertive", {}) + ": " + error);
    }, [error, tVars]);
    // 注意（订阅纪律）：
    // - playbackPositionSec 以 ~30Hz 持续变化，不能订阅 —— 需要它的地方（录音
    //   自动停止）在回调内经 store.getState() 同步读取最新值。
    // - selectedClipId / multiSelectedClipIds / session.clips 同理：clips 是拖拽
    //   热路径（pointermove 每帧写），它们的唯一消费方（录音自动停止看门狗）也在
    //   回调内现读。订阅它们会让 AppInner 连同 MenuBar/对话框/全部面板每帧重渲。
    // - 音高分析进度经独立的 <PitchAnalysisStatusChip /> 订阅（逐 clip 高频流）。
    /*
     * 宿主音频读数（仅插件模式产生）。它只在"插件挂在 REAPER 轨道组父轨上"时
     * 变成一条可见提示，因此这里订阅的代价只有一次浅比较。
     */
    const hostAudio = useAppSelector(selectHostAudio);
    // 参数/曲线恢复读数：恢复失败时必须连同真因一起显示（见 `HostAudioNotice`）。
    const hostAudioRestore = useAppSelector((state) => selectHostAudio(state)?.restore ?? null);

    // 当前会话中已忽略的缺失媒体路径集合（用户点击"忽略"后不再重复弹窗）
    const ignoredSourcePathsRef = useRef<Set<string>>(new Set());
    const [quickSearchOpen, setQuickSearchOpen] = useState(false);
    const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);

    // MIDI import entry points + persisted import preferences (owns the single startup UI-settings load).
    const importPrefs = useImportPreferences();
    // Startup loads and background services (vslib probe, auto backup, background render).
    const { autoBackupSettings, handleAutoBackupSettingsSaved } = useAppBoot();
    // Dock layout: load at startup, debounced save afterwards.
    useDockPersistence();
    // 另存为失败统一走状态栏提示（见 hook 内的说明）。
    useSaveProjectAsNotice(showNotice);
    // Backend event listeners, one hook per event family (shell/backendEvents).
    useBackendEvents({ ignoredSourcePathsRef, showNotice });
    // New / open / import / exit behind the unsaved-changes prompt, external open entry points.
    const project = useProjectLifecycle({ onImportMidi: importPrefs.openMidiImportForFile });
    // 编辑链路埋点的唯一出口（快照被丢弃 / 被推迟都会在这里留下证据）。
    useEditTelemetryFlush();

    // 源文件监控（缺失/被外部修改的媒体）：状态、检测触发与对话框动作，见 useSourceFileMonitor。
    const sourceFileMonitor = useSourceFileMonitor({
        status,
        autoReloadModifiedMedia: importPrefs.autoReloadModifiedMedia,
        ignoredSourcePathsRef,
    });

    const openQuickSearch = useCallback(() => setQuickSearchOpen(true), []);
    const openCommandPalette = useCallback(() => setCommandPaletteOpen(true), []);
    // The single action dispatcher (shortcuts / detached-window relays / mobile drawer).
    const { handleKeybindingAction, handleMobileAction } = useAppCommands({
        showNotice,
        t,
        newProject: project.handleNewProject,
        openProject: project.handleOpenProject,
        importMidi: importPrefs.openMidiImportFromMenu,
        importProject: project.handleImportProject,
        openQuickSearch,
        openCommandPalette,
    });
    /* 命令带调用现有动作分发器：不伪造按键，来源明确为 commandPalette，不布防长按重复。 */
    const runCommandPaletteAction = useCallback(
        (actionId: ActionId) => {
            handleKeybindingAction(actionId, COMMAND_PALETTE_STROKE, undefined, {
                source: "commandPalette",
                repeat: false,
            });
        },
        [handleKeybindingAction],
    );

    // Plugin-only bridges (all no-ops in the standalone app).
    usePluginModeBridges({ showNotice, t });
    // Always-on transport sampling and recording auto-stop.
    useTransportPolling();

    useAppPanelRenderers({ projectDirty });

    /*
     * 菜单栏节点**只构造一次**，桌面与移动共用同一个实例。
     *
     * 【为什么必须是同一个实例】`MenuBar` 内部持有十几套对话框的开关状态，并在
     * `useEffect` 里监听 `hifi:openEditDialog` / `hifi:importMediaFromMenu`。
     * 渲染两份会让同一个事件触发两次、同一个对话框被打开两次；而移动端此前
     * `display:none` 挂载它的理由（对话框宿主）也要求它只有一份。
     *
     * 桌面把它放进 `DesktopChrome` 的菜单槽位；移动端把它放进菜单 sheet
     * （见 `AppChrome` 的 `mobileMenu`）—— 同一时刻只会出现在其中一处。
     */
    const menuBarNode = (
        <MenuBar
            onNewProject={project.handleNewProject}
            onOpenProject={project.handleOpenProject}
            onOpenRecentProject={project.handleOpenRecentProject}
            onRecaptureMissingMedia={sourceFileMonitor.handleRecaptureMissingMedia}
            onImportProject={project.handleImportProject}
            onExit={project.handleExitApp}
            onImportMidiFromMenu={importPrefs.openMidiImportFromMenu}
            onImportMidiTempoMapFromMenu={importPrefs.openMidiTempoMapImport}
            onOpenCommandPalette={openCommandPalette}
            autoBackupSettings={autoBackupSettings}
            onAutoBackupSettingsSaved={handleAutoBackupSettingsSaved}
            autoReloadModifiedMedia={importPrefs.autoReloadModifiedMedia}
            onAutoReloadModifiedMediaChange={importPrefs.onAutoReloadModifiedMediaChange}
            loopNewClips={importPrefs.loopNewClips}
            onLoopNewClipsChange={importPrefs.onLoopNewClipsChange}
        />
    );

    return (
        // Menus run app commands through the same dispatcher as the shortcuts.
        <AppCommandRunnerContext.Provider value={handleKeybindingAction}>
            <AppChrome
                /*
                 * 【为什么外壳只有一个装配点】见 `shell/AppChrome.tsx` 的说明：
                 * 形态分支、根容器度量（dvh / 安全区 / overflow）、抽屉生命周期必须同时
                 * 成立。分散在三处时，漏掉任何一条的症状都是"底部工具栏被手势条盖住 8px"
                 * 这种肉眼要盯很久才发现的问题。
                 */
                mobileMenu={menuBarNode}
                /*
                 * 工具栏的两个宿主：桌面在 `DesktopChrome` 的第二层（菜单与宿主提示条之间），
                 * 移动端在工具栏 sheet 里。**同一个组件**，只是 `variant` 不同 —— 控件定义
                 * 只有一份，所以"桌面有、手机没有"这类分叉不可能再长出来。
                 */
                mobileToolbar={<ToolbarStrip variant="sheet" />}
                desktopHeader={
                    <DesktopChrome
                        menuBar={menuBarNode}
                        actionBar={<ActionBar />}
                        notice={
                            // 【为什么界面卡顿的横幅排在宿主音频之前】它说的是"这一屏刚才
                            // 不能动"，比任何一条具体成因都更根本。它独立于插件形态
                            // （独立 App 也会卡），所以不在 `isPluginMode()` 里面。
                            <>
                                <UiHealthNotice />
                                {isPluginMode() ? (
                                    <HostAudioNotice
                                        status={hostAudio}
                                        restore={hostAudioRestore}
                                    />
                                ) : null}
                            </>
                        }
                    />
                }
                desktopFooter={<DesktopStatusBar {...notice} />}
                mobileTitle={projectName}
                mobileDirty={projectDirty}
                canUndo={historyUndoDepth > 0}
                canRedo={historyRedoDepth > 0}
                isPlaying={Boolean(runtimeIsPlaying)}
                onTogglePlay={() => handleMobileAction("playback.toggle")}
                onStop={() => handleMobileAction("playback.stop")}
                onMobileAction={handleMobileAction}
                mobileStatusBar={<MobileStatusBar {...notice} />}
            >
                {/*
                 * 菜单栏 / 动作栏 / 宿主提示条已经搬到 `desktopHeader`（见 return 处）。
                 * 移动形态根本不渲染它们 —— 移动端的外壳是顶栏 + 抽屉 + 底栏。
                 */}
                <AppDialogHost
                    project={project}
                    sourceFiles={sourceFileMonitor}
                    importPrefs={importPrefs}
                    quickSearchOpen={quickSearchOpen}
                    onCloseQuickSearch={() => setQuickSearchOpen(false)}
                    commandPaletteOpen={commandPaletteOpen}
                    onCloseCommandPalette={() => setCommandPaletteOpen(false)}
                    runCommandPaletteAction={runCommandPaletteAction}
                >
                    {/*
                     * 工作区：全部可停靠窗体由布局树驱动。
                     *
                     * 这里取代了原先写死的"时间轴 / 分隔条 / 参数编辑器 + 右侧固定宽度栏"
                     * 结构。每个面板的组件实例只挂载一次，靠搬 DOM 宿主换位置（见
                     * `components/dock/panelHostRegistry`），因此停靠重排不会重建
                     * WebGL 上下文、不会丢滚动位置。面板自己的 props 由
                     * `useAppPanelRenderers` 注入，App 仍是这些状态的唯一所有者。
                     */}
                    <DockRoot />
                </AppDialogHost>
                {/* 状态栏内容已上移到 `desktopFooter` / `mobileStatusBar`（见 return 处）。 */}
            </AppChrome>
        </AppCommandRunnerContext.Provider>
    );
}

function App() {
    return (
        <PitchAnalysisProvider>
            <AppInner />
        </PitchAnalysisProvider>
    );
}

export default App;
