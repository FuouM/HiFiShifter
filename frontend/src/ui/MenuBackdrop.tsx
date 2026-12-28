/**
 * Modal backdrop shared by the menu surfaces.
 */
import { createPortal } from "react-dom";

import { handleMenuDismissPointerDown } from "./menuDismissStack";
import { menuPortalContainer } from "./portalContainer";

/**
 * 菜单模态背板：透明、可命中，阻断背景画布的 pointermove / click。
 * 每个打开的表面各挂一层；嵌套时全部同层，最晚挂载的一层在最上面，
 * 但无论点哪一层，`handleMenuDismissPointerDown` 都会关闭所有更深的层。
 *
 * 【`topInset`】顶部菜单专用：背板不盖住菜单栏那一条（顶到菜单栏下缘）。
 * 否则即使下拉本身没挡住菜单栏，这层全屏背板也会替它挡住 —— 指针滑过别的
 * 菜单标题时事件落在背板上（而不是触发器上），"菜单栏直接切菜单"就永远
 * 触发不了，用户仍然得先关掉当前菜单。
 */
export function MenuBackdrop({ topInset = 0 }: { topInset?: number }) {
    const inset = Math.max(0, Math.round(topInset));
    return createPortal(
        <div
            data-hs-menu-backdrop
            aria-hidden
            className="fixed left-0 top-0 h-full w-full"
            style={{
                zIndex: "calc(var(--qt-z-menu) - 1)",
                ...(inset > 0 ? { top: inset, bottom: 0, height: "auto" } : {}),
            }}
            onPointerDown={(event) => {
                event.preventDefault();
                event.stopPropagation();
                handleMenuDismissPointerDown(event.target as Node);
            }}
            onPointerMove={(event) => event.stopPropagation()}
            onWheel={(event) => event.stopPropagation()}
            onContextMenu={(event) => event.preventDefault()}
        />,
        menuPortalContainer(),
    );
}
