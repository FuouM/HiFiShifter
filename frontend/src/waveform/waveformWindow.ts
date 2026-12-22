/**
 * Waveform geometry window and render origin (pure functions). Core invariant: the origin must lie on the device-pixel grid.
 * Design notes: docs/frontend/waveform/waveformWindow.md
 */

import { snapToDevicePx } from "../utils/devicePixelLine";

/**
 * 水平余量的下限（CSS px 的**意图值**）。
 *
 * 余量的作用是让平移在窗口内完成、不必重建几何。下限保证一次快速平移不会立刻
 * 越界；上限防止窗口过大而白白多建几何。
 */
export const WAVEFORM_MARGIN_MIN_PX = 128;
/** 水平余量的上限（CSS px 的意图值）。 */
export const WAVEFORM_MARGIN_MAX_PX = 512;
/** 余量占视口宽的比例（在上下限之间取值）。 */
const WAVEFORM_MARGIN_RATIO = 0.25;

export interface WaveformWindowArgs {
    /** 视口水平滚动位置（内容坐标，绘制坐标口径）。 */
    readonly scrollLeftPx: number;
    /** 视口竖直滚动位置（内容坐标）。 */
    readonly scrollTopPx: number;
    /** 画布宽（CSS px，已按设备像素吸附）。 */
    readonly widthPx: number;
    /** 画布高（CSS px）。 */
    readonly heightPx: number;
    /** 设备像素比。 */
    readonly dpr: number;
    /**
     * 是否给水平方向留余量。
     *
     * WebGL 路径留（平移只需更新 uniform，加宽窗口零额外成本）；Canvas2D 回退
     * 不留（它没有顶点缓冲，平移要重放 path，加宽窗口纯属浪费）。
     */
    readonly horizontalOverscan: boolean;
    /** 行数据里最小的行顶（内容坐标）；无行时为 `+Infinity`。 */
    readonly firstRowTopPx: number;
    /** 几何实际覆盖的底端（内容坐标）；无行时为 `-Infinity`。 */
    readonly geometryBottomPx: number;
}

/** 几何窗口（内容坐标）与渲染原点（窗口局部坐标）。 */
export interface WaveformWindow {
    readonly windowStartPx: number;
    readonly windowEndPx: number;
    readonly windowTopPx: number;
    readonly windowBottomPx: number;
    /** 渲染原点 x = 视口左缘在窗口局部坐标中的位置。**恒为整数个物理像素。** */
    readonly originXPx: number;
    /** 渲染原点 y = 视口上缘在窗口局部坐标中的位置。**恒为整数个物理像素。** */
    readonly originYPx: number;
}

/**
 * 把水平余量取为**整数个物理像素**。
 *
 * 先在设备像素空间做上下限钳制再换回 CSS px —— 若先按 CSS 取整再钳制到整数
 * 边界（128 / 512），分数 dpr 下会重新变成非设备对齐的值，残差随之回归。
 *
 * 注意 dpr = 1 时结果与旧的 `round(width × 0.25)` 钳制**逐值相同**，行为不变。
 */
function deviceAlignedMarginPx(widthPx: number, dpr: number): number {
    const intentPx = Math.min(
        WAVEFORM_MARGIN_MAX_PX,
        Math.max(WAVEFORM_MARGIN_MIN_PX, Math.round(widthPx * WAVEFORM_MARGIN_RATIO)),
    );
    const minDevicePx = Math.round(WAVEFORM_MARGIN_MIN_PX * dpr);
    const maxDevicePx = Math.round(WAVEFORM_MARGIN_MAX_PX * dpr);
    const devicePx = Math.min(maxDevicePx, Math.max(minDevicePx, Math.round(intentPx * dpr)));
    return devicePx / dpr;
}

/**
 * 计算几何窗口与渲染原点。
 *
 * @param args 见 `WaveformWindowArgs`。
 * @returns 窗口（内容坐标）与原点（窗口局部坐标，设备像素对齐）。
 */
export function computeWaveformWindow(args: WaveformWindowArgs): WaveformWindow {
    const dpr = Number.isFinite(args.dpr) && args.dpr > 0 ? args.dpr : 1;

    const marginPx = args.horizontalOverscan ? deviceAlignedMarginPx(args.widthPx, dpr) : 0;
    const windowStartPx = args.scrollLeftPx - marginPx;
    const windowEndPx = args.scrollLeftPx + args.widthPx + marginPx;

    // 竖直：先吸附「滚动位置 − 首行 top」得到原点，再由原点反推窗口起点，
    // 使 `windowTopPx` 与 `originYPx` 严格满足 `originYPx = scrollTop − windowTop`。
    const rawWindowTopPx = Number.isFinite(args.firstRowTopPx)
        ? args.firstRowTopPx
        : args.scrollTopPx;
    const originYPx = snapToDevicePx(args.scrollTopPx - rawWindowTopPx, dpr);
    const windowTopPx = args.scrollTopPx - originYPx;

    // 竖直窗口 = 行数据实际覆盖的内容范围。**不能**用 `heightPx` 推：它是画布
    // 高度，与行数据覆盖无关（上游轨道窗口化自带 overscan）。无行时才退回视口高。
    const windowBottomPx = Number.isFinite(args.geometryBottomPx)
        ? args.geometryBottomPx
        : args.scrollTopPx + args.heightPx;

    return {
        windowStartPx,
        windowEndPx,
        windowTopPx,
        windowBottomPx,
        originXPx: marginPx,
        originYPx,
    };
}
