/**
 * Layout, project, view, tool-mode and quick-search commands of the app command
 * table (`appCommands.ts`).
 */
import {
    addEmptyPanel,
    cycleFocus,
    dissolvePanelCommand,
    maximizeActive,
    toggleFloatActive,
} from "../dock/dockApi";
import type { ActionId } from "../keybindings/types";
import {
    openReaperFromDialog,
    openVocalShifterFromDialog,
    saveProjectRemote,
} from "../session/thunks/projectThunks";
import { persistUiSettings } from "../session/thunks/runtimeThunks";
import * as toolModeThunks from "../session/thunks/toolModeThunks";
import { toggleAutoScroll } from "../session/slices/timelinePrefsSlice";
import { emitWindowCommand, type AppCommand } from "./commandContext";

// 布局：全部走 dockApi，与「布局」菜单共用同一份行为实现。
const LAYOUT_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    "layout.toggleFloat": (ctx) => toggleFloatActive(ctx.dispatch, ctx.getState),
    "layout.focusNext": (ctx) => cycleFocus(ctx.dispatch, ctx.getState, 1),
    "layout.focusPrev": (ctx) => cycleFocus(ctx.dispatch, ctx.getState, -1),
    "layout.maximize": (ctx) => maximizeActive(ctx.dispatch),
    "layout.newPanel": (ctx) => addEmptyPanel(ctx.dispatch),
    "layout.dissolvePanel": (ctx) => dissolvePanelCommand(ctx.dispatch, ctx.getState),
};

const PROJECT_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    "project.new": (ctx) => ctx.ui.newProject(),
    "project.open": (ctx) => ctx.ui.openProject(),
    "project.save": (ctx) => {
        void ctx.dispatch(saveProjectRemote());
    },
    "project.saveAs": (ctx) => {
        void ctx.dispatch(saveProjectRemote({ saveAs: true }));
    },
    "project.export": () => emitWindowCommand("hifi:openEditDialog", { dialog: "exportAudio" }),
    // 多文件/多音轨选择等交互由 MenuBar 的流程处理（与菜单项一致）。
    "project.importMedia": () => emitWindowCommand("hifi:importMediaFromMenu"),
    "project.importMidi": (ctx) => ctx.ui.importMidi(),
    "project.importHifishifter": (ctx) => {
        void ctx.ui.importProject();
    },
    "project.importReaper": (ctx) => {
        void ctx.dispatch(openReaperFromDialog());
    },
    "project.importVocalShifter": (ctx) => {
        void ctx.dispatch(openVocalShifterFromDialog());
    },
};

const VIEW_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    /*
     * 自动滚屏的统一入口。
     *
     * 【为什么需要一条快捷键】它是一个"开着就一直生效"的视图状态，
     * 而此前只有工具栏上那枚按钮能改它 —— 键盘用户没有任何入口。
     * 与按钮同一条路径（同一个 action、同一次落盘），
     * 因此两处不可能分叉成"按钮开了、快捷键关了"。
     */
    "view.toggleAutoScroll": (ctx) => {
        ctx.dispatch(toggleAutoScroll());
        void ctx.dispatch(persistUiSettings());
    },
};

const MODE_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    "mode.toggle": (ctx) => {
        // 工具族切换：选择族 ↔ 上次的绘制族成员。选择族子模式
        // （range / block）留在 `selectToolMode` 里，由 Alt+1 回来时恢复。
        const { toolMode: cur, drawToolMode } = ctx.ui.getToolModes();
        const next = cur === "select" ? drawToolMode : "select";
        void ctx.dispatch(toolModeThunks.setToolModePersistent(next));
    },
    // Alt+2 是参数线选择的直达键：不只是进入选择族，还要强制 range。
    "mode.selectTool": (ctx) => {
        void ctx.dispatch(toolModeThunks.setSelectToolModePersistent("range"));
    },
    // Alt+3 只管理选择族子模式；从绘制族进入时直达 block。
    "mode.toggleBlockSelection": (ctx) => {
        void ctx.dispatch(toolModeThunks.toggleSelectToolModePersistent());
    },
    "mode.drawTool": (ctx) => {
        void ctx.dispatch(toolModeThunks.setToolModePersistent("draw"));
    },
    "mode.lineTool": (ctx) => {
        void ctx.dispatch(toolModeThunks.setToolModePersistent("line"));
    },
    "mode.vibratoTool": (ctx) => {
        void ctx.dispatch(toolModeThunks.setToolModePersistent("vibrato"));
    },
    "quickSearch.open": (ctx) => ctx.ui.openQuickSearch(),
    "commandPalette.open": (ctx) => ctx.ui.openCommandPalette(),
};

export const WORKSPACE_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    ...LAYOUT_COMMANDS,
    ...PROJECT_COMMANDS,
    ...VIEW_COMMANDS,
    ...MODE_COMMANDS,
};
