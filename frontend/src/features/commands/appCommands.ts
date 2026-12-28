/**
 * The app command table: the single dispatcher for keyboard shortcuts, menu
 * relays, detached-window relays and the mobile drawer. `runAppCommand` applies
 * plugin capability gating and edit-op routing, then looks the handler up in
 * `APP_COMMANDS` (command id → function of an `AppCommandContext`).
 */
import { isMidiEditCommand } from "../../components/layout/midiEditor/midiMenuModel";
import { capabilityDeniedText, pluginAllowsAction } from "../../services/hostCapabilities";
import {
    classifyHostKeyRelay,
    hostKeyRelayEnv,
    relayHostKey,
    type HostKeyStroke,
} from "../../services/hostKeyRelay";
import { DEFAULT_DISPATCH, type ActionDispatchContext } from "../keybindings/dispatchContext";
import {
    ACTION_TO_EDIT_OP,
    PARAM_BLOCK_ACTION_TO_OP,
    resolveParamBlockEditChannel,
} from "../keybindings/focusRouting";
import type { ActionId } from "../keybindings/types";
import { runSaveAsFormatAction } from "../session/saveProjectCommands";
import { getActiveSurface, type EditSurfaceId } from "../uiFocus/focusSurface";
import { emitWindowCommand, type AppCommand, type AppCommandDeps } from "./commandContext";
import { selectCommandPaletteRecent, selectToolModes } from "../session/selectors/editorPrefs";
import { recordCommandPaletteRecent } from "../session/slices/appPrefsSlice";
import { persistUiSettings } from "../session/thunks/runtimeThunks";
import { commandIdForActionId } from "../commandPalette/actionCommands";
import { EDIT_COMMANDS, routeEditOp } from "./editCommands";
import { PARAM_SHIFT_COMMANDS } from "./paramShiftCommands";
import { PLAYBACK_COMMANDS } from "./playbackCommands";
import { TRACK_COMMANDS } from "./trackCommands";
import { WORKSPACE_COMMANDS } from "./workspaceCommands";

export type { AppCommand, AppCommandContext, AppCommandDeps, AppCommandUi } from "./commandContext";

/** Command id → handler. Ids absent here are no-ops (or routed earlier, see below). */
export const APP_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    ...PLAYBACK_COMMANDS,
    ...EDIT_COMMANDS,
    ...WORKSPACE_COMMANDS,
    ...TRACK_COMMANDS,
    ...PARAM_SHIFT_COMMANDS,
};

/**
 * Runs one action. Returns `false` when the plugin host denied it (the
 * keybinding layer then knows nothing happened), otherwise `undefined`.
 */
export function runAppCommand(
    deps: AppCommandDeps,
    actionId: ActionId,
    stroke: HostKeyStroke,
    surfaceOverride?: EditSurfaceId | null,
    dispatchContext: ActionDispatchContext = DEFAULT_DISPATCH,
): false | undefined {
    // 【长按重复只属于真键盘】合成派发（菜单 / 抽屉 / 快捷面板 / 独立窗口）
    // 没有 `keyup` 可等，一旦布防就永不停止 —— 用户「点一下撤销」会变成
    // 「每 50ms 撤一次」。判据集中在 dispatchContext，不散在 8 个调用点。
    const allowHoldRepeat = dispatchContext.repeat;
    // 独立窗口交回的快捷键带 sourceSurface：不能再用主窗口自己的 getActiveSurface，
    // 否则会把卫星参数编辑器的操作误路由到主窗口时间轴。
    const activeSurface = surfaceOverride ?? getActiveSurface();
    const { showNotice } = deps.ui;
    if (!pluginAllowsAction(actionId, activeSurface)) {
        if (dispatchContext.source === "commandPalette") {
            const deniedText = capabilityDeniedText(actionId, activeSurface);
            if (deniedText) showNotice(deniedText, 4000, "warning");
            return false;
        }
        // 【为什么不再静默】快捷键被拒此前是彻底的 no-op：菜单项上有 tooltip 说明，
        // 键盘却没有任何可以挂说明的表面 —— 用户按了没反应，只能当成 bug。
        // 状态栏是现成的短时效提示位（渲染缓存统计 / 自动声道折叠都在用它），
        // 因此这里只补一句"为什么"，不引入新的 UI 表面。
        //
        // 【但"为什么"要分两类】插件用不上的键里有一类，用户的本意压根不是让插件
        // 去做 —— 典型是不支持 ARA 的宿主里按 Space：他想让**宿主**播放。对这类键
        // 说"当前宿主没有提供这个接口"是把他往死路上指。所以先问让路判定：
        // 能还的就还给宿主，还成了就什么都不说。
        const relay = classifyHostKeyRelay(actionId, activeSurface, stroke, hostKeyRelayEnv());
        if (relay) {
            void relayHostKey(relay).then((outcome) => {
                // 只有"连让都没让成"（键不在让路键表里）才回落旧文案；
                // 其余情况按设计保持沉默 —— 让路成没成的证据在 `[relay]`
                // 诊断日志与诊断包读数里（提示事件已随 17d6f2cf 删除）。
                if (outcome !== "unsupported") return;
                const text = capabilityDeniedText(actionId, activeSurface);
                if (text) showNotice(text, 4000, "warning");
            });
            return false;
        }
        const deniedText = capabilityDeniedText(actionId, activeSurface);
        if (deniedText) showNotice(deniedText, 4000, "warning");
        return false;
    }
    if (dispatchContext.source !== "commandPalette") {
        const recentCommandId = commandIdForActionId(actionId, activeSurface);
        if (recentCommandId && selectCommandPaletteRecent(deps.getState())[0] !== recentCommandId) {
            deps.dispatch(recordCommandPaletteRecent(recentCommandId));
            void deps.dispatch(persistUiSettings());
        }
    }
    // ── 参数块动作通道 ──
    // 块动作拥有独立的 ActionId 与 paramEditorBlock 作用域；这里只负责
    // 在正确的活动表面/工具下派发，具体编辑由面板消费。
    const blockOp = PARAM_BLOCK_ACTION_TO_OP[actionId];
    if (blockOp) {
        const channel = resolveParamBlockEditChannel(
            activeSurface,
            selectToolModes(deps.getState()),
        );
        if (channel) {
            emitWindowCommand(channel, { op: blockOp, stroke });
        }
        return;
    }
    const ctx = { ...deps, actionId, stroke, activeSurface, allowHoldRepeat };
    // 注：clip.* / pianoRoll.copy|cut|paste / edit.selectAll 等
    // 编辑操作在这里按活动编辑表面统一路由（focusRouting）。
    const editOp = ACTION_TO_EDIT_OP[actionId];
    if (editOp) {
        routeEditOp(ctx, editOp);
        return;
    }
    /*
     * MIDI 音符编辑器命令。
     *
     * 【为什么在这里而不是面板自己的 keydown】面板内的监听与全局分发器会
     * **同时**响应同一个按键（旧实现就是这样：在 MIDI 编辑器里按 Delete
     * 连片段一起删掉）。走全局系统之后，键位可改、菜单能显示快捷键、
     * 焦点裁决只有一处。
     *
     * 【为什么先判前缀再看类型】ActionId 的字符串前缀就是通道归属；
     * 后缀由 `isMidiEditCommand` 收窄，未知后缀被显式丢弃而不是强转。
     */
    if (actionId.startsWith("midiEditor.")) {
        const command = actionId.slice("midiEditor.".length);
        if (isMidiEditCommand(command)) {
            /*
             * 【Shift 是"重复"的第二个落点】键位表里 `Ctrl+D` 与
             * `Ctrl+Shift+D` 映射到同一个动作；把修饰键翻译成载荷之后，
             * 命令层仍然只有一条"重复"。
             */
            const payload = command === "duplicate" && stroke.shift ? "span" : undefined;
            emitWindowCommand(
                "hifi:midiEditOp",
                payload == null ? { op: command } : { op: command, payload },
            );
        }
        return;
    }
    // 三种「另存为指定格式」由同一张表驱动（与文件菜单子项共用映射）。
    if (runSaveAsFormatAction(deps.dispatch, actionId)) return;
    APP_COMMANDS[actionId]?.(ctx);
}
