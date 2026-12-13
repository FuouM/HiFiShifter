/**
 * One menu-bar dropdown: trigger plus the anchored-menu trio (anchor ref / menu ref / open state).
 * `open` is controlled so only one dropdown is expanded at a time.
 * Design notes: docs/frontend/ui/AppMenuBarItem.md
 */
import { useRef } from "react";
import type { ReactNode } from "react";

import { cx } from "./cx";
import { AppAnchoredMenu, type AppMenuItemSpec } from "./Menu";

export interface AppMenuBarItemProps {
    /** 触发器上显示的内容（图标 + 文本）。 */
    children: ReactNode;
    /** 菜单的无障碍名称（省略则用触发器的可读文本）。 */
    ariaLabel?: string;
    /** 是否展开（受控）。 */
    open: boolean;
    onOpenChange: (open: boolean) => void;
    /** 声明式条目；与 `menuChildren` 二选一。 */
    items?: AppMenuItemSpec[];
    /** 手写内容（需要内联控件 / 非条目结构的菜单）；与 `items` 二选一。 */
    menuChildren?: ReactNode;
    /** 触发器追加类。默认值就是菜单栏触发器的既有外观。 */
    triggerClassName?: string;
    /** 菜单内容层的追加类。 */
    contentClassName?: string;
    /** 与触发器的水平对齐。菜单栏右端的下拉应当右对齐。 */
    align?: "start" | "end";
}

/** 菜单栏触发器的默认外观（与统一前逐字一致，只是元素从 `<span>` 换成了真按钮）。 */
// SoulWindow 菜单栏按钮（`.daw-menu-btn`）：透明底、悬停与展开时出现按钮底色和焦点边框，
// 方角。展开态由 `daw-menu-btn--open` 表达，与悬停同款。
const TRIGGER_CLASS = "daw-menu-btn shrink-0";

export function AppMenuBarItem({
    children,
    ariaLabel,
    open,
    onOpenChange,
    items,
    menuChildren,
    triggerClassName,
    contentClassName,
    align = "start",
}: AppMenuBarItemProps) {
    const anchorRef = useRef<HTMLButtonElement | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);
    /**
     * 本次展开是不是**键盘**发起的。
     *
     * 【为什么要区分】鼠标点开时焦点留在触发器上（与 VS Code / Windows 菜单栏
     * 一致）；键盘打开时焦点必须进菜单，否则方向键无处可去 —— 那是 `AppAnchoredMenu`
     * 的方向键监听（按 `document.activeElement` 判归属）之外的一整套问题。
     * 这个值在 `onOpenChange(true)` **之前**写，因此展开后的第一次渲染就读得到。
     */
    const keyboardOpenRef = useRef(false);

    const openWith = (byKeyboard: boolean) => {
        keyboardOpenRef.current = byKeyboard;
        onOpenChange(true);
    };

    return (
        <>
            <button
                ref={anchorRef}
                type="button"
                // 【必须是真按钮 + aria-haspopup】触摸形态用
                // `[aria-haspopup="menu"]` 把菜单栏触发器抬到 44px（见 index.css）；
                // 声明 `aria-expanded` 之后读屏才知道这一项是展开着的。
                aria-haspopup="menu"
                aria-expanded={open}
                className={cx(TRIGGER_CLASS, open && "daw-menu-btn--open", triggerClassName)}
                onClick={() => {
                    // 鼠标路径：清掉上一次"键盘打开"留下的标记，否则用鼠标打开
                    // 也会把焦点搬进菜单（与 VS Code / Windows 菜单栏的手感不符）。
                    keyboardOpenRef.current = false;
                    onOpenChange(!open);
                }}
                onKeyDown={(event) => {
                    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                        event.preventDefault();
                        openWith(true);
                        return;
                    }
                    // Enter / 空格在原生 `<button>` 上会产生 click，click 会走到
                    // 上面的 toggle —— 但那条路径把焦点留在触发器上。菜单栏的约定是
                    // "键盘打开 ⇒ 焦点进菜单"，所以这里显式接管。
                    if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        openWith(true);
                    }
                }}
            >
                {children}
            </button>
            <AppAnchoredMenu
                open={open}
                anchorRef={anchorRef}
                menuRef={menuRef}
                onClose={() => onOpenChange(false)}
                align={align}
                autoFocus={keyboardOpenRef.current}
                ariaLabel={ariaLabel}
                contentClassName={contentClassName}
                items={items}
            >
                {menuChildren}
            </AppAnchoredMenu>
        </>
    );
}
