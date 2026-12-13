/**
 * Debounced callback that flushes the last call on unmount, for handlers that dispatch synchronous Tauri commands.
 * Complements `useFrameCommit` (same-frame coalescing) for cross-frame operations.
 * Design notes: docs/frontend/utils/useDebouncedCallback.md
 */
import { useCallback, useEffect, useRef } from "react";

export interface DebouncedCallback<A extends unknown[]> {
    /** 记下本次参数并重置计时；只有停止调用 `delayMs` 后才真正执行一次。 */
    call: (...args: A) => void;
    /** 立即执行挂起的那次（若有）。 */
    flush: () => void;
    /** 丢弃挂起的那次，不执行。 */
    cancel: () => void;
}

export function useDebouncedCallback<A extends unknown[]>(
    callback: (...args: A) => void,
    delayMs: number,
): DebouncedCallback<A> {
    const callbackRef = useRef(callback);
    useEffect(() => {
        callbackRef.current = callback;
    });

    const pendingRef = useRef<{ args: A } | null>(null);
    const handleRef = useRef<ReturnType<typeof setTimeout> | null>(null);

    const run = useCallback(() => {
        if (handleRef.current !== null) {
            clearTimeout(handleRef.current);
            handleRef.current = null;
        }
        const pending = pendingRef.current;
        pendingRef.current = null;
        if (pending !== null) callbackRef.current(...pending.args);
    }, []);

    const call = useCallback(
        (...args: A) => {
            pendingRef.current = { args };
            if (handleRef.current !== null) clearTimeout(handleRef.current);
            handleRef.current = setTimeout(run, delayMs);
        },
        [run, delayMs],
    );

    const cancel = useCallback(() => {
        if (handleRef.current !== null) {
            clearTimeout(handleRef.current);
            handleRef.current = null;
        }
        pendingRef.current = null;
    }, []);

    /*
     * 卸载时补发：用户"改完就关窗"是常见操作，丢掉最后一次改动等于改了不生效。
     * 补发发生在 cleanup 里，此时父组件仍可接收 dispatch。
     */
    useEffect(() => run, [run]);

    return { call, flush: run, cancel };
}
