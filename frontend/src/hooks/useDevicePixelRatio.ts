/**
 * Device pixel ratio (DPR) subscription: imperative `subscribeDevicePixelRatio` and React `useDevicePixelRatio`; re-subscribes after every change.
 * Design notes: docs/frontend/hooks/useDevicePixelRatio.md
 */

import React from "react";

import { readDevicePixelRatio } from "../utils/devicePixelLine";

/**
 * 订阅设备像素比变化。
 *
 * 回调收到**新的** dpr（已由 `readDevicePixelRatio` 归一化）。返回退订函数，
 * 可安全重复调用。
 *
 * 环境不支持 `matchMedia`（SSR / 测试替身）时返回空退订函数，不抛错。
 */
export function subscribeDevicePixelRatio(onChange: (dpr: number) => void): () => void {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
        return () => undefined;
    }

    let disposed = false;
    let unbind: (() => void) | null = null;

    const bind = (): void => {
        if (disposed) return;
        const mql = window.matchMedia(`(resolution: ${readDevicePixelRatio()}dppx)`);
        const handleChange = (): void => {
            if (disposed) return;
            // 旧 query 已与新 dpr 失配，先解绑再用新 dpr 重新订阅。
            unbind?.();
            unbind = null;
            onChange(readDevicePixelRatio());
            bind();
        };
        // 【必须兼容 addListener】旧 WebKit（Safari < 14 / 老 WebKitGTK）只有已废弃的
        // `addListener`，没有 `addEventListener`。本 hook 用在波形面、时间轴内核、
        // 参数编辑器与颤音画布上，直接调用 `addEventListener` 会抛 TypeError 并把
        // 整个面板带崩 —— 而环境不支持新 API 时功能本身完全可用。
        if (typeof mql.addEventListener === "function") {
            mql.addEventListener("change", handleChange);
            unbind = () => mql.removeEventListener("change", handleChange);
        } else {
            mql.addListener(handleChange);
            unbind = () => mql.removeListener(handleChange);
        }
    };

    bind();

    return () => {
        disposed = true;
        unbind?.();
        unbind = null;
    };
}

/**
 * React 形态：返回当前 dpr，并在其变化时触发重渲染。
 *
 * 用于把 dpr 参与**渲染输出**（内联样式里的物理像素线宽等）的组件。纯命令式绘制
 * （每帧现读 dpr）不需要它，用 `subscribeDevicePixelRatio` 只做"标脏"即可。
 */
export function useDevicePixelRatio(): number {
    const [dpr, setDpr] = React.useState(() => readDevicePixelRatio());
    React.useEffect(() => subscribeDevicePixelRatio(setDpr), []);
    return dpr;
}
