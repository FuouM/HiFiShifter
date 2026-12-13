/*
 * Wheel zoom (Ctrl/⌘ + wheel) of the notebook editor font size.
 * Direction comes from the kernel's `resolveWheelZoomStep`; this module only maps it to one `stepPolicy` pixel step.
 * Design notes: docs/frontend/components/layout/notebook/notebookFontZoom.md
 */

import { stepValue } from "../../../ui/stepPolicy";
import type { WheelZoomDirection } from "../timeline/kernel/input/wheelZoomIntent";
import { NOTEBOOK_FONT_SIZE_MAX, NOTEBOOK_FONT_SIZE_MIN } from "./notebookSettings";

/**
 * `deltaMode = 1`（行）换算成像素时的一行高度。
 *
 * 与内核滚轮输入层用的值一致（`timelineKernelHost` 的 `lineHeightPx: 16`）：
 * 这不是"字号"，而是把"滚了 3 行"折成像素去和死区比较的换算系数，因此取浏览器
 * 常规行高 16px，而不是当前字号 —— 字号小的时候一格滚轮会显得更"重"。
 */
export const NOTEBOOK_ZOOM_LINE_HEIGHT_PX = 16;

/**
 * 从 `current` 出发按一步缩放后的字号；本次不缩放或已到界时返回 `null`。
 *
 * 【方向约定】内核用 `-1 = 放大`、`1 = 缩小`、`0 = 本次不缩放`（与滚轮向上
 * 放大一致）；`stepPolicy` 用 `+1 = 加一格`。两个约定在这里换算一次，别处不必知道。
 *
 * 【为什么返回 null 而不是原值】调用方据此决定"不写设置、不落盘"。若返回原值，
 * 用户滚到 24 之后继续滚，每一格都会照样 dispatch 一次相同值并触发一次去抖落盘
 * —— 手势结束时那次保存纯属白费。
 */
export function nextFontSizeForZoomStep(
    current: number,
    direction: WheelZoomDirection,
): number | null {
    if (direction === 0) return null;
    const next = stepValue({
        value: current,
        // 内核的"放大"是 -1，而 stepPolicy 的"向上"是 +1。
        direction: direction < 0 ? 1 : -1,
        unit: "pixels",
        // 字号没有"精细一档"：`pixels` 的粗/精都是 1，所以这里恒为 false。
        fine: false,
        min: NOTEBOOK_FONT_SIZE_MIN,
        max: NOTEBOOK_FONT_SIZE_MAX,
    });
    return next === current ? null : next;
}
