/**
 * Non-passive wheel listener hook, returning a callback ref; handlers receive the native `WheelEvent`.
 * React 17+ registers `wheel` as passive, so `preventDefault()` in synthetic events is a no-op.
 * Design notes: docs/frontend/utils/useNonPassiveWheel.md
 */

import { useEffect, useRef, useState } from "react";

/** 回调 ref 语义的挂载器：既可作为 `ref` 直接使用，也可显式 `dispose()`。 */
export interface WheelAttacher<E extends HTMLElement> {
    (element: E | null): void;
    /** 摘除当前监听器（组件卸载兜底）。幂等。 */
    dispose(): void;
}

/**
 * 创建挂载器（与 React 解耦的纯逻辑）。
 *
 * @param handler 事件处理器，收到的是原生 `WheelEvent`；由调用方保证它总是转发到最新的闭包。
 */
export function createWheelAttacher<E extends HTMLElement>(
    handler: (event: WheelEvent) => void,
): WheelAttacher<E> {
    let cleanup: (() => void) | null = null;
    const attach = ((element: E | null) => {
        // 幂等：React 替换元素时会先用 null 调用一次；这里先摘旧的再决定挂不挂。
        cleanup?.();
        cleanup = null;
        if (element === null) return;
        const listener = (event: WheelEvent) => {
            handler(event);
        };
        element.addEventListener("wheel", listener, { passive: false });
        cleanup = () => element.removeEventListener("wheel", listener);
    }) as WheelAttacher<E>;
    attach.dispose = () => {
        cleanup?.();
        cleanup = null;
    };
    return attach;
}

/**
 * 非被动滚轮监听 hook。
 *
 * 【元素为什么存在 state 里而不是 ref 里】本仓库启用了 React Compiler 的引用
 * 规则：渲染期读写 `ref.current` 都会被判为违规，**惰性初始化函数（渲染期执行）
 * 里出现 `ref.current` 同样如此**。回调 ref + `useState` 是仓库既有写法
 * （见 `DockTabBar` 的 `setBarElement`）：既让"元素出现"成为 effect 的依赖，
 * 又不触碰引用规则。
 *
 * @returns 回调 ref（`setElement` 身份稳定，可直接传给 `ref=`）。
 */
export function useNonPassiveWheel<E extends HTMLElement>(
    handler: (event: WheelEvent) => void,
): (element: E | null) => void {
    const [element, setElement] = useState<E | null>(null);

    // handler 经 ref 转发：调用方每次渲染都会重建闭包，直接依赖它会让监听器
    // 反复摘挂。写入发生在 effect 里（不是渲染期），符合引用规则。
    const handlerRef = useRef(handler);
    useEffect(() => {
        handlerRef.current = handler;
    });

    // 元素出现（或换成另一个）时挂监听、移除时摘掉 —— 与元素何时出现无关。
    useEffect(() => {
        if (element === null) return;
        const attacher = createWheelAttacher<E>((event) => handlerRef.current(event));
        attacher(element);
        return () => attacher.dispose();
    }, [element]);

    return setElement;
}
