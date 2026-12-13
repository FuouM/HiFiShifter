/**
 * Control density declared by the container and read by controls (`form` / `compact` / `touch`).
 * `touch` raises everything to 44px; `compact` and `form` both resolve to `touch` under touch input.
 * Design notes: docs/frontend/ui/density.md
 */
import { createContext, useContext } from "react";

import { surfaceProfile } from "../services/surfaceProfileStore";

export type AppDensity = "form" | "compact" | "touch";

const DensityContext = createContext<AppDensity>("form");

/** 供容器组件下发密度。 */
export const AppDensityProvider = DensityContext.Provider;

/**
 * 当前输入通道是不是触摸。
 *
 * 【为什么读剖面而不是读 `<html data-input>`】两者同源（都由 `mount.tsx` 写入），
 * 但剖面在**模块加载期**就已就位，而 DOM 属性要等挂载后才写。密度在首帧就要用，
 * 读剖面才拿得到。jsdom 测试里剖面是桌面后备值，因此既有测试的行为不变。
 */
function isTouchInput(): boolean {
    return surfaceProfile().input.primary === "touch";
}

/**
 * 读取当前密度。
 *
 * @param override 显式覆盖 —— 给**不是工具条**的紧凑表面用
 *   （例如快速搜索的排序行、轨道头里的算法下拉）。
 */
export function useDensity(override?: AppDensity): AppDensity {
    const inherited = useContext(DensityContext);
    const declared = override ?? inherited;
    // 触摸形态把 `compact` / `form` 一起抬到 `touch`（见文件头的说明）。
    if (isTouchInput()) return "touch";
    return declared;
}

/** 密度 → Radix `size` 属性（'1' = 24px，'2' = 32px，'3' = 40px）。 */
export function radixSizeFor(density: AppDensity): "1" | "2" | "3" {
    if (density === "touch") return "3";
    return density === "compact" ? "1" : "2";
}
