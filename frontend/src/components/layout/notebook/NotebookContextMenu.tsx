/*
 * The notebook context-menu surface: portals the menu to `document.body`.
 * The shell is delegated to `AppContextMenu`; contents come from `notebookMenu.ts`.
 * Design notes: docs/frontend/components/layout/notebook/NotebookContextMenu.md
 */

import { createPortal } from "react-dom";

import { AppContextMenu, type AppMenuItemSpec } from "../../../ui";

export type { AppMenuItemSpec };

export interface NotebookContextMenuProps {
    x: number;
    y: number;
    items: AppMenuItemSpec[];
    onClose: () => void;
    /** 无障碍名称：菜单是弹出表面，需要有可读名称。 */
    ariaLabel?: string;
}

/**
 * 记事本的右键菜单。
 *
 * 【为什么总是 `autoFocus`】触发面（富文本正文 / 源码 textarea）**本身就是可编辑
 * 元素**，焦点天然在它身上。而菜单原语的方向键守卫是"焦点元素吞方向键就让路"
 * （为菜单内的内联输入框而设），于是不收焦点时方向键全被判给编辑器 —— 键盘用户
 * 用 `ContextMenu` 键打开菜单后一格都动不了（实测：`menuActive` 始终为 null，
 * 光标却在动）。收焦点之后方向键归菜单，关闭时原语再把焦点还给编辑器。
 *
 * 代价是编辑器会收到一次 `blur`；`useNotebookEditor` 的失焦处理已按
 * `relatedTarget` 识别"焦点是进了菜单"并跳过收尾（见那里的注释）。
 */
export function NotebookContextMenu({ x, y, items, onClose, ariaLabel }: NotebookContextMenuProps) {
    return createPortal(
        <AppContextMenu
            x={x}
            y={y}
            items={items}
            onClose={onClose}
            ariaLabel={ariaLabel}
            autoFocus
        />,
        document.body,
    );
}
