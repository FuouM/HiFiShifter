/**
 * Placement of a menu opened from an anchor (button dropdown or menu bar).
 */
import { EDGE_GAP, clampAxisPosition } from "../components/appTooltipPosition";

const ANCHORED_MENU_GAP_PX = 4;

/** Measures `el` and `anchor`, writes the height limit on `el`, and returns where the menu goes. */
export function placeAnchoredMenu(
    el: HTMLElement,
    anchor: HTMLElement,
    { align, pinBelow }: { align: "start" | "end"; pinBelow: boolean },
): { left: number; top: number; backdropTop: number } {
    const anchorRect = anchor.getBoundingClientRect();
    /*
     * 顶部菜单：锚点住在菜单栏里，下缘要取**整条菜单栏的底边**（菜单栏
     * 换行时会比当前触发器更低），下拉绝不能压住它。
     */
    const bar = pinBelow ? anchor.closest<HTMLElement>("[data-hs-menu-bar]") : null;
    const barBottom = bar ? bar.getBoundingClientRect().bottom : anchorRect.bottom;
    const desiredTop = Math.max(anchorRect.bottom, barBottom) + ANCHORED_MENU_GAP_PX;
    const nextBackdropTop = pinBelow ? Math.max(0, Math.round(barBottom)) : 0;

    if (pinBelow) {
        el.style.maxHeight = `${Math.max(0, window.innerHeight - desiredTop - EDGE_GAP)}px`;
    } else {
        // 不能沿用上一次（resize / 锚点变化时 stayBelowAnchor 可能为假）。
        el.style.maxHeight = "";
    }
    const rect = el.getBoundingClientRect();
    const desiredLeft = align === "end" ? anchorRect.right - rect.width : anchorRect.left;
    return {
        backdropTop: nextBackdropTop,
        left: clampAxisPosition(desiredLeft, rect.width, window.innerWidth, 0, EDGE_GAP),
        top: pinBelow
            ? desiredTop
            : clampAxisPosition(desiredTop, rect.height, window.innerHeight, 0, EDGE_GAP),
    };
}
