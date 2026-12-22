/*
 * Admission checks for WebView native selection / drag (selectstart, pointerdown/mouseup, dragstart guards).
 * Targets are normalised to elements first, because `selectstart`'s target is a text node.
 * Design notes: docs/frontend/utils/nativeSelectionGuards.md
 */

/** 把事件目标归一成元素：文本节点（含注释等）取其父元素。 */
export function elementFromEventTarget(target: EventTarget | null): Element | null {
    if (!target) return null;
    if (target instanceof Element) return target;
    const parent = (target as Node).parentElement;
    return parent ?? null;
}

/** 目标是否位于可编辑控件内（input / textarea / select / contenteditable）。 */
export function isEditableTarget(target: EventTarget | null): boolean {
    const el = elementFromEventTarget(target);
    if (!el) return false;
    const tag = (el.tagName ?? "").toLowerCase();
    if (tag === "input" || tag === "textarea" || tag === "select") return true;
    // `isContentEditable` 只声明在 HTMLElement 上（SVG 元素没有）。
    if ((el as HTMLElement).isContentEditable) return true;
    return el.closest?.('input,textarea,select,[contenteditable="true"]') != null;
}

/** 计算样式里的 user-select（含 WebKit 前缀），读不到时返回空串。 */
function userSelectOf(element: Element): string {
    try {
        const style = window.getComputedStyle(element) as CSSStyleDeclaration & {
            webkitUserSelect?: string;
        };
        return style.userSelect || style.webkitUserSelect || "";
    } catch {
        return "";
    }
}

/**
 * 是否允许 WebView 的原生文本选择。
 *
 * 放行条件（任一）：
 * - 目标在可编辑控件内；
 * - 目标自身或任一祖先显式声明 `data-hs-selectable="true"`；
 * - 目标自身或任一祖先的计算 `user-select` 是 `text` / `all`。
 *
 * 命中 `user-select: none` 的祖先即判为不可选中（这是 index.css 的
 * "整页不可选中"基线所用的信号）。
 */
export function allowsNativeTextSelection(target: EventTarget | null): boolean {
    if (isEditableTarget(target)) return true;

    let node: Element | null = elementFromEventTarget(target);
    while (node) {
        if (node.getAttribute?.("data-hs-selectable") === "true") return true;
        const userSelect = userSelectOf(node);
        if (userSelect === "text" || userSelect === "all") return true;
        if (userSelect === "none") return false;
        node = node.parentElement;
    }
    return false;
}
