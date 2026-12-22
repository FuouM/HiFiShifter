/**
 * Parameter-editor kernel: builds selection-block rect instances in viewport coordinates (pure).
 * Drawn in the GL scene layer before curves so selection stays below them.
 * Design notes: docs/frontend/components/layout/pianoRoll/kernel/scene/selectionBandInstances.md
 */

import { secToViewportPx, type TimelineAxis } from "../../../renderKernel/timelineAxis";
import type { Rgba } from "../../../renderKernel/instanceTypes";
import type { GridInstance } from "./gridInstances";

/** 选区块边框厚度（CSS px）。与迁移前的 `strokeRect` 线宽一致。 */
const BORDER_PX = 1;

/** 构建参数。 */
export interface SelectionBandArgs {
    /** 当前投影（唯一横向投影来源）。 */
    readonly axis: TimelineAxis;
    /** 视口高度（CSS px）——选区块是整高的。 */
    readonly viewportHeightPx: number;
    /** 选区时间段（秒）；起止颠倒时自动归一，零宽段跳过。 */
    readonly spansSec: readonly { readonly startSec: number; readonly endSec: number }[];
    /** 填充色。 */
    readonly fillRgba: Rgba;
    /** 边框色。 */
    readonly borderRgba: Rgba;
}

/**
 * 把选区时间段投影为矩形实例序列（填充在前、边框在后）。
 *
 * 流程：逐段归一化起止 → 投影为视口 x → 产出填充矩形 → 在可见区产出四条边框。
 *
 * 特殊说明 1：**完全落在视口外**的段整体跳过（它的填充与边框都不会被看到），
 * 避免为长工程的大选区产生无用几何。
 *
 * 特殊说明 2：段的宽度小于两倍边框时（极窄选区）仍然照发——边框会重叠成一条实心
 * 竖条，这与 Canvas2D 的 `strokeRect(…, max(0, w-1), …)` 观感一致（那里也是重叠）。
 *
 * @param args 构建参数。
 * @returns 矩形实例序列；无可见选区时为空数组。
 */
export function buildSelectionBandInstances(args: SelectionBandArgs): GridInstance[] {
    const { axis, viewportHeightPx, spansSec, fillRgba, borderRgba } = args;
    const height = Number.isFinite(viewportHeightPx) ? Math.max(0, viewportHeightPx) : 0;
    if (height <= 0) return [];

    const items: GridInstance[] = [];
    for (const span of spansSec) {
        const startSec = Math.min(span.startSec, span.endSec);
        const endSec = Math.max(span.startSec, span.endSec);
        if (!Number.isFinite(startSec) || !Number.isFinite(endSec)) continue;

        const x0 = secToViewportPx(axis, startSec);
        const x1 = secToViewportPx(axis, endSec);
        const width = x1 - x0;
        if (!(width > 0)) continue;
        // 整段在视口右侧或左侧：不可见，跳过。
        if (x1 <= 0 || x0 >= axis.viewportWidthPx) continue;

        // 填充：整高。`value` 用负数占位——本层不是网格线，负值避免与"值为 0 的
        // 网格线"混淆（沿用 `GridInstance.value` 的负数约定）。
        items.push({
            x: x0,
            y: 0,
            w: width,
            h: height,
            rgba: fillRgba,
            value: -1,
        });

        // 边框：上 / 下（横向整宽）、左 / 右（纵向整高）。
        const borders: { x: number; y: number; w: number; h: number }[] = [
            { x: x0, y: 0, w: width, h: BORDER_PX },
            { x: x0, y: height - BORDER_PX, w: width, h: BORDER_PX },
            { x: x0, y: 0, w: BORDER_PX, h: height },
            { x: x1 - BORDER_PX, y: 0, w: BORDER_PX, h: height },
        ];
        for (const border of borders) {
            items.push({
                x: border.x,
                y: border.y,
                w: border.w,
                h: border.h,
                rgba: borderRgba,
                value: -1,
            });
        }
    }
    return items;
}
