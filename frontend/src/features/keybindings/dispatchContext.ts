// Action dispatch context: **who** is dispatching this action.
// Defaults to keyboard; only synthetic dispatches opt out of hold-repeat.
// Design notes: docs/frontend/features/keybindings/dispatchContext.md

/** 谁发起的这次动作。 */
export type ActionDispatchSource =
    "keyboard" | "menu" | "mobile" | "plugin" | "shortcut" | "commandPalette";

export interface ActionDispatchContext {
    /** 发起方。只用于诊断与规则判定，不参与动作本身的路由。 */
    source: ActionDispatchSource;
    /**
     * 是否允许布防长按重复。
     *
     * **只有真键盘为 true**：长按重复的终止依赖 `keyup`，而合成派发永远不会
     * 有 `keyup`。
     */
    repeat: boolean;
}

/** 真键盘：允许长按重复。 */
export const KEYBOARD_DISPATCH: ActionDispatchContext = { source: "keyboard", repeat: true };

/**
 * 合成派发（菜单 / 抽屉 / 快捷面板 / 独立窗口转发）：**永不**布防长按重复。
 *
 * 一次点击就是一次动作。
 */
export const SYNTHETIC_DISPATCH: ActionDispatchContext = { source: "menu", repeat: false };

/** 移动端抽屉 / 工具栏按钮。 */
export const MOBILE_DISPATCH: ActionDispatchContext = { source: "mobile", repeat: false };

/** 缺省上下文（老调用点不传时用）：与改动前逐字节相同。 */
export const DEFAULT_DISPATCH: ActionDispatchContext = KEYBOARD_DISPATCH;

/** 判断某次派发是否应当布防长按重复（缺省上下文 = 键盘 = 布防）。 */
export function shouldArmHoldRepeat(ctx: ActionDispatchContext | undefined): boolean {
    return (ctx ?? DEFAULT_DISPATCH).repeat === true;
}
