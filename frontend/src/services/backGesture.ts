/**
 * Android back key / back gesture: the web page decides (Radix overlays → registered handlers → exit).
 * Design notes: docs/frontend/services/backGesture.md
 */

/** 自绘浮层注册的返回键处理器；返回 `true` 表示"我处理掉了"。 */
type BackHandler = () => boolean;

const handlers: BackHandler[] = [];

/**
 * 注册一个返回键处理器（后注册的优先）。
 *
 * 【为什么是栈而不是单个回调】抽屉、未来的全屏面板、编辑模式……都可能有自己的
 * 一层；单回调会让最后挂载的那个独占返回键，而先挂载的那个再也关不掉。
 */
export function registerBackHandler(handler: BackHandler): () => void {
    handlers.push(handler);
    return () => {
        const index = handlers.lastIndexOf(handler);
        if (index >= 0) handlers.splice(index, 1);
    };
}

/**
 * 需要"先关掉"的 Radix 浮层。
 *
 * `role="menu"` 覆盖下拉菜单与上下文菜单；`data-radix-popper-content-wrapper`
 * 覆盖没有 role 的浮层（Select 的弹层等）。它们都是 `position: fixed` 且挂在
 * `body` 下，只有打开时才存在。
 */
const OVERLAY_SELECTOR = [
    '[role="dialog"]',
    '[role="alertdialog"]',
    '[role="menu"]',
    '[role="listbox"]',
    "[data-radix-popper-content-wrapper]",
].join(", ");

/** 给最上层浮层发一次 Escape；没有浮层时返回 `false`。 */
function closeTopmostOverlay(): boolean {
    if (typeof document === "undefined") return false;
    const overlay = document.querySelector(OVERLAY_SELECTOR);
    if (!overlay) return false;
    /*
     * 在 `document` 上派发而不是在浮层元素上：Radix 的 `DismissableLayer`
     * 把 `keydown` 监听挂在 `ownerDocument` 上（portal 的宿主文档），
     * 派发到元素上需要它恰好在冒泡路径里；派发到 `document` 两种情况都覆盖。
     */
    document.dispatchEvent(
        new KeyboardEvent("keydown", {
            key: "Escape",
            code: "Escape",
            bubbles: true,
            cancelable: true,
        }),
    );
    return true;
}

/**
 * 装上返回键处理器。
 *
 * 【为什么挂在 `window` 上而不是模块内变量】原生侧通过
 * `evaluateJavascript` 执行 `window.__HFS_HANDLE_BACK__()` —— 只能看见全局。
 */
export function installBackGesture(): void {
    if (typeof window === "undefined") return;
    (window as unknown as { __HFS_HANDLE_BACK__?: () => string }).__HFS_HANDLE_BACK__ = () => {
        if (closeTopmostOverlay()) return "handled";
        for (let index = handlers.length - 1; index >= 0; index -= 1) {
            if (handlers[index]()) return "handled";
        }
        return "exit";
    };
}
