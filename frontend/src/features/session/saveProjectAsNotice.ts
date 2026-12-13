/**
 * Notice channel for "Save As" failures.
 * Publishes an error code only; the wording stays in `App`.
 * Design notes: docs/frontend/features/session/saveProjectAsNotice.md
 */

/** 失败码（后端错误码原样透传，例如 `format_extension_mismatch`）。 */
export type SaveProjectAsFailureCode = string;

type Listener = (code: SaveProjectAsFailureCode) => void;

const listeners = new Set<Listener>();

/**
 * 发布一次失败。
 *
 * 没有订阅者时静默丢弃：单元测试里的纯 thunk 调用就属于这种情况，不该因为它
 * 没有挂状态栏而抛错。
 */
export function publishSaveProjectAsFailure(code: SaveProjectAsFailureCode): void {
    for (const listener of listeners) {
        try {
            listener(code);
        } catch {
            // 单个订阅者异常不影响其余订阅者（与其它总线同策略）。
        }
    }
}

/** 订阅失败；返回退订函数。 */
export function subscribeSaveProjectAsFailure(listener: Listener): () => void {
    listeners.add(listener);
    return () => {
        listeners.delete(listener);
    };
}

/** 仅测试用：清空订阅者，避免用例之间互相污染。 */
export function resetSaveProjectAsFailureForTests(): void {
    listeners.clear();
}
