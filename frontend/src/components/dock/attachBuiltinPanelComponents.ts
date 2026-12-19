/**
 * Attaches the component implementations of the self-contained built-in panels to the registry; call only from render entry points.
 * Design notes: docs/frontend/components/dock/attachBuiltinPanelComponents.md
 */
import { createElement, lazy } from "react";
import type { DockPanelProps } from "../../features/dock/panelRegistry";

import { setPanelComponent } from "../../features/dock/panelRegistry";
import { FileBrowserPanel } from "../layout/FileBrowserPanel";
import { UndoHistoryPanel } from "../layout/UndoHistoryPanel";

/*
 * 记事本**必须**懒加载：TipTap + ProseMirror + Turndown 加起来几百 KB，
 * 静态 import 会全部进首屏主包（`App.tsx` 也是为此才用 `lazy`）。
 * 注册中心与渲染侧都支持 lazy 组件，因此这里保持同样的策略。
 */
const NotebookPanel = lazy(() =>
    import("../layout/notebook/NotebookPanel").then((module) => ({
        default: module.NotebookPanel,
    })),
);
import {
    PANEL_FILE_BROWSER,
    PANEL_MIDI_EDITOR,
    PANEL_NOTEBOOK,
    PANEL_PARAM_EDITOR,
    PANEL_UNDO_HISTORY,
} from "./registerBuiltinPanels";

const PianoRollPanel = lazy(() =>
    import("../layout/PianoRollPanel").then((module) => ({ default: module.PianoRollPanel })),
);
const MidiEditorPanel = lazy(() =>
    import("../layout/midiEditor/MidiEditorPanel").then((module) => ({
        default: module.MidiEditorPanel,
    })),
);
function DetachedMidiEditorPanel({ formId, props }: DockPanelProps) {
    return createElement(MidiEditorPanel, { dockFormId: formId, panelProps: props });
}

/** 卫星窗口里的参数编辑器：只接 formId，与主窗口的 renderer 保持同一组件。 */
function DetachedPianoRollPanel({ formId }: { formId: string }) {
    return createElement(PianoRollPanel, { dockFormId: formId });
}

let attached = false;

/** 幂等：重复调用只生效一次（两个入口都可能调到）。 */
export function attachBuiltinPanelComponents(): void {
    if (attached) return;
    attached = true;
    setPanelComponent(PANEL_FILE_BROWSER, FileBrowserPanel);
    setPanelComponent(PANEL_PARAM_EDITOR, DetachedPianoRollPanel);
    setPanelComponent(PANEL_MIDI_EDITOR, DetachedMidiEditorPanel);
    setPanelComponent(PANEL_NOTEBOOK, NotebookPanel);
    setPanelComponent(PANEL_UNDO_HISTORY, UndoHistoryPanel);
}

/** 仅供测试：重置幂等标记。 */
export function resetBuiltinPanelComponentsForTests(): void {
    attached = false;
}
