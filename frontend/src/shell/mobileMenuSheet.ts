/**
 * Close criterion of the mobile "menu" sheet: after tapping an item, should the whole layer close (decided from DOM semantics).
 * Design notes: docs/frontend/shell/mobileMenuSheet.md
 */

/** 菜单条目的 ARIA 角色（Radix 的三种 item 形态）。 */
const MENU_ITEM_SELECTOR = '[role="menuitem"], [role="menuitemradio"], [role="menuitemcheckbox"]';

/**
 * 这次点击是否意味着"菜单用完了，可以收起"。
 *
 * @param target 事件目标（\`event.target\`）。非元素（文本节点等）一律返回 \`false\`。
 */
export function menuSelectionClosesSheet(target: EventTarget | null): boolean {
    if (target === null || typeof target !== "object") return false;
    const element = target as Element;
    if (typeof element.closest !== "function") return false;
    const item = element.closest(MENU_ITEM_SELECTOR);
    if (item === null) return false;
    // 子菜单触发器：还要继续选下一级。
    if (item.getAttribute("aria-haspopup") === "menu") return false;
    // 禁用项：没有结果可看，别把菜单收走。
    if (item.hasAttribute("data-disabled")) return false;
    if (item.getAttribute("aria-disabled") === "true") return false;
    return true;
}
