/**
 * Generic renderer of the menu bar: turns a list of menu definitions into
 * `AppMenuBarItem` triggers and keeps at most one dropdown open at a time.
 */
import { useEffect, useState, type ReactNode } from "react";
import { Flex } from "@radix-ui/themes";
import { AppMenuBarItem, type AppMenuItemSpec } from "../../../ui";
import { installMenuKeyboardModeGuards } from "../../../ui/menuKeyboardMode";

export interface MenuBarMenuDef {
    id: string;
    /** Trigger text; also the accessible name. */
    label: string;
    items: AppMenuItemSpec[];
    /** Custom trigger content (defaults to the label). */
    trigger?: ReactNode;
}

export interface MenuBarMenusProps {
    menus: MenuBarMenuDef[];
    /** Menus pinned to the right end (opened right-aligned). */
    endMenus?: MenuBarMenuDef[];
}

export function MenuBarMenus({ menus, endMenus = [] }: MenuBarMenusProps) {
    /** 当前展开的菜单栏下拉。同一时刻只有一个 —— 见 `ui/AppMenuBarItem` 的说明。 */
    const [openMenu, setOpenMenu] = useState<string | null>(null);
    // Alt 点按进入菜单键盘模式；焦点离开菜单或指针落下时自动退出。监听只在
    // 一个 MenuBar 实例上安装（App 的菜单栏节点在桌面/移动间复用同一实例）。
    useEffect(() => installMenuKeyboardModeGuards(), []);
    const renderMenu = (menu: MenuBarMenuDef, align?: "end") => (
        <AppMenuBarItem
            key={menu.id}
            open={openMenu === menu.id}
            onOpenChange={(open) => setOpenMenu(open ? menu.id : null)}
            items={menu.items}
            ariaLabel={menu.label}
            align={align}
            peerMenuOpen={openMenu !== null}
        >
            {menu.trigger ?? <span>{menu.label}</span>}
        </AppMenuBarItem>
    );
    return (
        <>
            {menus.map((menu) => renderMenu(menu))}
            {endMenus.length > 0 ? (
                <Flex ml="auto" gap="2" align="center" className="shrink-0" wrap="wrap">
                    {/* 菜单栏最右端：右对齐展开才不会横跨整条菜单栏。 */}
                    {endMenus.map((menu) => renderMenu(menu, "end"))}
                </Flex>
            ) : null}
        </>
    );
}
