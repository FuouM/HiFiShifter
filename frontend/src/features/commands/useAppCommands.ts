/**
 * React wiring of the app command table: builds the command context from
 * App-shell callbacks, registers keyboard shortcuts, accepts shortcuts relayed
 * by detached windows, and exposes the mobile-drawer entry point.
 */
import { useCallback, useEffect, useRef } from "react";
import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { store } from "../../app/store";
import type { HostKeyStroke } from "../../services/hostKeyRelay";
import type { ProcessorParamDescriptor } from "../../types/api";
import { KEYBINDING_ACTION_EVENT } from "../dock/windowEventBridge";
import {
    DEFAULT_DISPATCH,
    MOBILE_DISPATCH,
    type ActionDispatchContext,
} from "../keybindings/dispatchContext";
import type { ActionId } from "../keybindings/types";
import { useKeybindings } from "../keybindings/useKeybindings";
import type { DrawToolMode, ToolMode } from "../session/sessionTypes";
import type { EditSurfaceId } from "../uiFocus/focusSurface";
import { runAppCommand, type AppCommandUi } from "./appCommands";
import { selectDrawToolMode, selectToolMode } from "../session/selectors/editorPrefs";

/**
 * 移动外壳派发动作时用的**合成按键**。
 *
 * 【为什么需要一个假的 stroke】动作的派发器（`handleKeybindingAction`）签名要求一个
 * 按键，因为它需要知道"用户按的是哪个键"来决定要不要把这次操作让给宿主
 * （见 `hostKeyRelay`）。移动端没有按键 —— 而这个入口**永远不需要让路**：插件形态
 * 不可能跑在移动端（插件由 DAW 加载，DAW 只在桌面）。
 *
 * 用一个显式的 `"__mobile__"` 而不是随便造一个 `"Space"`：万一将来有按 code 分支的
 * 逻辑，它读到的会是一个一眼能看出"这不是键盘"的值，而不是一个会被误当成空格键的
 * 字符串。
 */
const MOBILE_ACTION_STROKE: HostKeyStroke = {
    code: "__mobile__",
    ctrl: false,
    shift: false,
    alt: false,
    meta: false,
};

/** App-shell callbacks the commands call back into. */
export type AppCommandCallbacks = Pick<
    AppCommandUi,
    | "showNotice"
    | "t"
    | "newProject"
    | "openProject"
    | "importMidi"
    | "importProject"
    | "openQuickSearch"
    | "openCommandPalette"
>;

export type KeybindingActionDispatcher = (
    actionId: ActionId,
    stroke: HostKeyStroke,
    surfaceOverride?: EditSurfaceId | null,
    dispatchContext?: ActionDispatchContext,
) => false | undefined;

export function useAppCommands({
    showNotice,
    t,
    newProject,
    openProject,
    importMidi,
    importProject,
    openQuickSearch,
    openCommandPalette,
}: AppCommandCallbacks): {
    handleKeybindingAction: KeybindingActionDispatcher;
    handleMobileAction: (actionId: ActionId) => false | undefined;
} {
    const dispatch = useAppDispatch();
    const toolMode = useAppSelector(selectToolMode);
    const drawToolMode = useAppSelector(selectDrawToolMode);
    const toolModesRef = useRef<{ toolMode: ToolMode; drawToolMode: DrawToolMode }>({
        toolMode: "draw",
        drawToolMode: "draw",
    });
    useEffect(() => {
        toolModesRef.current = { toolMode, drawToolMode };
    }, [toolMode, drawToolMode]);

    // 参数线上移/下移的长按重复：上一拍尚未完成（后端请求仍在途中）时
    // 跳过本拍，避免 50ms 节奏下 IPC 与历史检查点堆积。
    const paramShiftBusyRef = useRef(false);
    const processorParamCacheRef = useRef(new Map<string, ProcessorParamDescriptor[]>());

    // 统一快捷键处理（通过 keybindings 模块管理，用户可自定义）
    const handleKeybindingAction = useCallback<KeybindingActionDispatcher>(
        (actionId, stroke, surfaceOverride, dispatchContext = DEFAULT_DISPATCH) =>
            runAppCommand(
                {
                    dispatch,
                    getState: store.getState,
                    ui: {
                        showNotice,
                        t,
                        newProject,
                        openProject,
                        importMidi,
                        importProject,
                        openQuickSearch,
                        openCommandPalette,
                        getToolModes: () => toolModesRef.current,
                        paramShiftBusy: paramShiftBusyRef,
                        processorParamCache: processorParamCacheRef.current,
                    },
                },
                actionId,
                stroke,
                surfaceOverride,
                dispatchContext,
            ),
        [
            dispatch,
            newProject,
            openProject,
            importMidi,
            importProject,
            openQuickSearch,
            openCommandPalette,
            // 被拒快捷键的说明要写进状态栏提示位（见 runAppCommand）。`showNotice` 本身是
            // 空依赖的 useCallback，引用恒定，放进依赖不会引起额外重渲染。
            showNotice,
            // 「把键盘交给宿主」失败时要说一句；`t` 只在切换语言时换引用。
            t,
        ],
    );

    useKeybindings(handleKeybindingAction);

    // 独立窗口的全局快捷键没有在主窗口按下的焦点，卫星只负责识别，执行交回这里。
    // 事件 detail 带 sourceWindow/surface，保证编辑目标仍按卫星窗口的实际焦点裁决。
    useEffect(() => {
        const onDetachedShortcut = (event: Event) => {
            const detail = (
                event as CustomEvent<{
                    actionId?: ActionId;
                    stroke?: HostKeyStroke;
                    surface?: EditSurfaceId | null;
                }>
            ).detail;
            if (!detail?.actionId || !detail.stroke) return;
            // 独立窗口转发：**不布防长按重复**。`holdRepeat` 的终止靠主窗口的
            // `keyup`，而用户是在**那个**窗口按的键 —— 松手事件永远到不了这里，
            // 布防就等于一次点击变无限重复（与移动端抽屉同一类缺陷）。
            handleKeybindingAction(detail.actionId, detail.stroke, detail.surface ?? null, {
                source: "shortcut",
                repeat: false,
            });
        };
        window.addEventListener(KEYBINDING_ACTION_EVENT, onDetachedShortcut as EventListener);
        return () =>
            window.removeEventListener(
                KEYBINDING_ACTION_EVENT,
                onDetachedShortcut as EventListener,
            );
    }, [handleKeybindingAction]);

    /**
     * 移动外壳派发一条动作。
     *
     * 【为什么复用 `handleKeybindingAction`】它是全仓**唯一**的动作派发器：
     * 快捷键、独立窗口的转发、以及现在的移动抽屉，走的都是同一条路径。
     * 另写一个"执行动作"的 switch 会让移动端与桌面端在某些动作上分叉 ——
     * 而那类分叉只会表现为"这个功能在手机上行为不一样"，很难被注意到。
     */
    const handleMobileAction = useCallback(
        // 移动端抽屉 / 顶栏按钮：合成派发，**永不**布防长按重复。
        // 这正是用户报的「点一下撤销，它自己一直撤」的直接成因：抽屉走的是
        // 同一条派发器，而 `beginHoldRepeat` 只由 `keyup`/`blur` 终止 ——
        // 触摸屏上没有 `keyup`。
        (actionId: ActionId) =>
            handleKeybindingAction(actionId, MOBILE_ACTION_STROKE, null, MOBILE_DISPATCH),
        [handleKeybindingAction],
    );

    return { handleKeybindingAction, handleMobileAction };
}
