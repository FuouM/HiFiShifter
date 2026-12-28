/**
 * Default bindings and metadata of the command palette actions (part of `defaultKeybindings.ts`).
 */
import type { ActionId, ActionMeta, KeybindingMap } from "./types";

type CommandPaletteActionId = Extract<ActionId, `commandPalette.${string}`>;

export const COMMAND_PALETTE_KEYBINDINGS: Pick<KeybindingMap, CommandPaletteActionId> = {
    // 命令带（命令带自己的局部键盘模型读取这些绑定；全局层硬排除）
    /*
     * 命令带：`Ctrl+K`。
     *
     * 【为什么是它】`Ctrl+K` 在这个应用里此前**没有绑定**（唯一带 k 的是裸 `k`
     * = 节拍器），而它是"命令 / 搜索"这个动作在桌面软件里最通用的键位。
     * macOS 由平台层把 Ctrl 换成 ⌘（与其余绑定同一条路径）。
     */
    "commandPalette.open": [{ key: "k", ctrl: true }],
    "commandPalette.next": [{ key: "arrowdown" }],
    "commandPalette.previous": [{ key: "arrowup" }],
    "commandPalette.pageNext": [{ key: "pagedown" }],
    "commandPalette.pagePrevious": [{ key: "pageup" }],
    "commandPalette.accept": [{ key: "enter" }],
    "commandPalette.close": [{ key: "escape" }],
};

export const COMMAND_PALETTE_ACTION_META: Record<CommandPaletteActionId, ActionMeta> = {
    "commandPalette.open": {
        labelKey: "kb_command_palette_open",
        group: "commandPalette",
    },
    "commandPalette.next": {
        labelKey: "kb_command_palette_next",
        group: "commandPalette",
        scopedContext: "commandPalette",
    },
    "commandPalette.previous": {
        labelKey: "kb_command_palette_previous",
        group: "commandPalette",
        scopedContext: "commandPalette",
    },
    "commandPalette.pageNext": {
        labelKey: "kb_command_palette_page_next",
        group: "commandPalette",
        scopedContext: "commandPalette",
    },
    "commandPalette.pagePrevious": {
        labelKey: "kb_command_palette_page_previous",
        group: "commandPalette",
        scopedContext: "commandPalette",
    },
    "commandPalette.accept": {
        labelKey: "kb_command_palette_accept",
        group: "commandPalette",
        scopedContext: "commandPalette",
    },
    "commandPalette.close": {
        labelKey: "kb_command_palette_close",
        group: "commandPalette",
        scopedContext: "commandPalette",
    },
};
