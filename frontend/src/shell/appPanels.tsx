/* eslint-disable react-refresh/only-export-components -- exports a registration hook; the lazy panels stay file-local (refresh boundary accepted per file) */
/**
 * Panel render functions of the main window's dock: which component (and
 * which App-owned props) each built-in panel id renders. Heavy panels are
 * lazy-loaded so they stay out of the first-screen bundle.
 */
import { Suspense, lazy } from "react";
import { useAppDispatch } from "../app/hooks";
import {
    PANEL_APPEARANCE,
    PANEL_FILE_BROWSER,
    PANEL_HOST_LINK,
    PANEL_MIDI_EDITOR,
    PANEL_NOTEBOOK,
    PANEL_PARAM_EDITOR,
    PANEL_TIMELINE,
    PANEL_UNDO_HISTORY,
} from "../components/dock/registerBuiltinPanels";
import { UndoHistoryPanel } from "../components/layout/UndoHistoryPanel";
import { setPanelRenderer } from "../features/dock/panelRenderer";
import { HostLinkPanel } from "../features/hostLink/HostLinkPanel";
import { fetchTimeline } from "../features/session/thunks/transportThunks";

const TimelinePanel = lazy(() =>
    import("../components/layout/TimelinePanel").then((module) => ({
        default: module.TimelinePanel,
    })),
);
const PianoRollPanel = lazy(() =>
    import("../components/layout/PianoRollPanel").then((module) => ({
        default: module.PianoRollPanel,
    })),
);
const MidiEditorPanel = lazy(() =>
    import("../components/layout/midiEditor/MidiEditorPanel").then((module) => ({
        default: module.MidiEditorPanel,
    })),
);
const FileBrowserPanel = lazy(() =>
    import("../components/layout/FileBrowserPanel").then((module) => ({
        default: module.FileBrowserPanel,
    })),
);
const AppearanceSettingsPanel = lazy(() =>
    import("../components/layout/AppearanceSettingsPanel").then((module) => ({
        default: module.AppearanceSettingsPanel,
    })),
);
// 记事本按需加载：TipTap/ProseMirror/Turndown 加起来几百 KB，只有真正打开
// 记事本时才需要 —— 静态导入会把这些全塞进首屏主包。
const NotebookPanel = lazy(() =>
    import("../components/layout/notebook/NotebookPanel").then((module) => ({
        default: module.NotebookPanel,
    })),
);
// 记事本自带的错误边界与按需加载放在一起：动态 chunk 加载失败或模块求值抛错
// 都由它兜住，不会把整个窗口打空（根级 ErrorBoundary 在 mount.tsx 的 AppRootErrorBoundary）。
const NotebookErrorBoundary = lazy(() =>
    import("../components/layout/notebook/NotebookErrorBoundary").then((module) => ({
        default: module.NotebookErrorBoundary,
    })),
);

export interface AppPanelProps {
    projectDirty: boolean;
}

// ── 面板渲染函数登记 ─────────────────────────────────────────────
//
// 停靠系统只负责"把面板摆在哪儿"，面板需要什么 props 仍由 App 提供 ——
// 这些状态（文件浏览器的关闭回调、工程脏标记等）的所有者自始至终
// 是 App，搬进注册表只会变成第二份拷贝。写在渲染期是安全的：写入幂等，
// 且读取发生在同一趟渲染里更靠后的子组件（见 `panelRenderer` 注释）。
export function useAppPanelRenderers({ projectDirty }: AppPanelProps): void {
    const dispatch = useAppDispatch();
    setPanelRenderer(PANEL_TIMELINE, () => (
        <Suspense fallback={null}>
            <TimelinePanel />
        </Suspense>
    ));
    // 把窗体身份传进去：参数编辑器要判断"我是否与时间轴上下堆叠"，以决定同步
    // 偏移怎么算（多实例时每个窗体各判各的）。
    setPanelRenderer(PANEL_PARAM_EDITOR, (form) => (
        <Suspense fallback={null}>
            <PianoRollPanel dockFormId={form.id} />
        </Suspense>
    ));
    // MIDI 音符编辑器：与参数编辑器同级的工作面板；面板内部从 Redux 读目标
    // Clip/Take，面板 props 只记绑定身份（多实例时各绑各的）。
    setPanelRenderer(PANEL_MIDI_EDITOR, (form) => (
        <Suspense fallback={null}>
            <MidiEditorPanel dockFormId={form.id} panelProps={form.props} />
        </Suspense>
    ));
    setPanelRenderer(PANEL_FILE_BROWSER, () => (
        <Suspense fallback={null}>
            <FileBrowserPanel />
        </Suspense>
    ));
    setPanelRenderer(PANEL_UNDO_HISTORY, () => <UndoHistoryPanel />);
    // 外观设置：曾经是独立 OS 窗口（`appearance.html` + 独立 React 根），现在复用
    // 停靠机制 —— 居中浮出、不可停靠、不进「窗口」菜单（见注册表声明）。
    setPanelRenderer(PANEL_APPEARANCE, (form) => (
        <Suspense fallback={null}>
            <AppearanceSettingsPanel formId={form.id} />
        </Suspense>
    ));
    // 宿主链接（仅独立 App）：默认关闭的浮出面板，入口在「视图」菜单。
    // 它取代了旧的 "ARA 宿主连接" —— 宿主导出的是一份磁盘上的工作区，没有实例可连。
    setPanelRenderer(PANEL_HOST_LINK, () => (
        <HostLinkPanel
            dirty={projectDirty}
            onTimelineChanged={async () => {
                await dispatch(fetchTimeline()).unwrap();
            }}
        />
    ));
    // Capture 面板（仅在不支持 ARA 的宿主里出现）：录制宿主播放中的音频。
    // 与 ARA 面板互斥 —— 由后端 `hostKind` 决定，前端不需要自己判断。
    // 记事本走 Suspense：TipTap 那几百 KB 只在真正打开时才拉取。
    setPanelRenderer(PANEL_NOTEBOOK, () => (
        <Suspense fallback={null}>
            <NotebookErrorBoundary>
                <NotebookPanel />
            </NotebookErrorBoundary>
        </Suspense>
    ));
}
