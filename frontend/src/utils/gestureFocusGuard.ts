/**
 * Global "cancel gestures on focus loss" registry: each gesture registers its `finish()` via `registerDragAbort`.
 * Lazily mounts window blur / visibilitychange listeners; finishers are idempotent and exception-isolated.
 * Design notes: docs/frontend/utils/gestureFocusGuard.md
 */

/** 最小事件目标接口：浏览器 window/document 与 node 测试桩都满足。 */
type FocusTarget = {
    addEventListener(type: "blur" | "visibilitychange", listener: () => void): void;
    removeEventListener(type: "blur" | "visibilitychange", listener: () => void): void;
    visibilityState?: string;
};

const activeAborts = new Set<() => void>();

let listenersAttached = false;

function targetWindow(): FocusTarget | null {
    const g = globalThis as { window?: FocusTarget };
    return g.window ?? null;
}

function targetDocument(): FocusTarget | null {
    const g = globalThis as { document?: FocusTarget };
    return g.document ?? null;
}

function fireAll(): void {
    if (activeAborts.size === 0) return;
    // 先快照再遍历：finish() 每次执行都会注销自己，Set 在遍历中删除安全，
    // 但快照更稳妥（避免"注销又注册"的极端情形跳过本轮）。
    for (const abort of [...activeAborts]) {
        try {
            abort();
        } catch {
            // 单个手势收尾失败不影响其他手势与后续收尾。
        }
    }
}

function ensureListeners(): void {
    if (listenersAttached) return;
    // 通过 globalThis 解析（而非直接引用 window/document）：node 测试环境
    // 没有全局 window，本模块仍可注册、由测试桩驱动触发。
    // 【为什么目标缺失时不能置位】纯 node 首调（window/document 都还没有）时
    // 若把 listenersAttached 写死为 true，之后即使进入浏览器也不会补挂
    // blur / visibilitychange —— 手势失焦收尾永久失效。留到下次调用重试。
    const win = targetWindow();
    const doc = targetDocument();
    if (win === null || doc === null) return;
    listenersAttached = true;
    win.addEventListener("blur", fireAll);
    doc.addEventListener("visibilitychange", () => {
        // Alt+Tab 通常只触发 blur；最小化/遮挡到不可见才触发 visibilitychange。
        if (targetDocument()?.visibilityState !== "visible") {
            fireAll();
        }
    });
}

/**
 * 注册一个手势的事件无关收尾（finish）。
 *
 * @param abort 幂等的收尾函数：内部必须自守卫（状态为空即返回），
 *              并且第一步注销自己（与 pointerup 路径共用同一 finish 时
 *              防止双触发）。
 * @returns 注销函数（finish 内部也应调用它）。
 */
export function registerDragAbort(abort: () => void): () => void {
    if (!listenersAttached) {
        ensureListeners();
    }
    activeAborts.add(abort);
    let removed = false;
    return () => {
        if (removed) return;
        removed = true;
        activeAborts.delete(abort);
    };
}
