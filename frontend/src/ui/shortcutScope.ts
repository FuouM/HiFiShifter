/**
 * Modal scope for suppressing global shortcuts: reference-counted acquire/release on a single body attribute.
 * `AppDialog` joins automatically, so new dialogs are correct by default.
 * Design notes: docs/frontend/ui/shortcutScope.md
 */

import { useEffect } from "react";

const suppressedScopes = new Set<symbol>();

/** 单一 body 属性，取代此前的三个。 */
export const SHORTCUT_SUPPRESSION_ATTR = "data-hs-shortcuts-suppressed";

/** 旧属性名，保留读取以兼容尚未迁移的调用点。 */
const LEGACY_ATTRS = [
    "data-keybindings-dialog-open",
    "data-quick-search-open",
    "data-silence-dialog-open",
] as const;

function syncAttribute(): void {
    if (typeof document === "undefined") return;
    if (suppressedScopes.size > 0) {
        document.body.setAttribute(SHORTCUT_SUPPRESSION_ATTR, String(suppressedScopes.size));
    } else {
        document.body.removeAttribute(SHORTCUT_SUPPRESSION_ATTR);
    }
}

/**
 * 声明"当前有模态表面打开，请抑制全局快捷键"。
 *
 * @returns 释放令牌，必须在卸载/关闭时调用一次以配对。
 */
export function acquireShortcutSuppression(): symbol {
    const token = Symbol("shortcut-scope");
    suppressedScopes.add(token);
    syncAttribute();
    return token;
}

/** 释放一个作用域。重复释放是安全的（幂等）。 */
export function releaseShortcutSuppression(token: symbol): void {
    if (!suppressedScopes.delete(token)) return;
    syncAttribute();
}

/**
 * 当前是否应抑制全局快捷键。
 *
 * `useKeybindings` 的按键入口读这一个函数即可，不必再枚举属性名。
 */
export function isShortcutSuppressed(): boolean {
    if (suppressedScopes.size > 0) return true;
    if (typeof document === "undefined") return false;
    return LEGACY_ATTRS.some((attr) => document.body.hasAttribute(attr));
}

/** 仅供测试：清空所有作用域。 */
export function resetShortcutScopesForTests(): void {
    suppressedScopes.clear();
    syncAttribute();
}

/**
 * 非 `AppDialog` 的模态表面（命令面板、浮层选择器等）用这个钩子接入。
 *
 * 调用点此前各自 `setAttribute` / `removeAttribute`，且属性名互不相同；
 * 换成钩子后，接入成本从"知道存在一个魔法属性"降到一行。
 */
export function useShortcutSuppression(enabled: boolean): void {
    useEffect(() => {
        if (!enabled) return;
        const token = acquireShortcutSuppression();
        return () => releaseShortcutSuppression(token);
    }, [enabled]);
}
