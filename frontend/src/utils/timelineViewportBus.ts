/**
 * Timeline viewport event bus: synchronous dispatch so sticky layers commit in the same frame as native content.
 * Layers register with `register(layer, order)`; `subscribe()` / `getSnapshot()` are a legacy compatibility layer.
 * Design notes: docs/frontend/utils/timelineViewportBus.md
 */

import {
    LAYER_ORDER,
    type TimelineLayer,
} from "../components/layout/timeline/runtime/timelineFrameCommitter.js";
import {
    createTimelineAxis,
    type TimelineAxis,
} from "../components/layout/renderKernel/timelineAxis.js";
import { createViewportBus } from "../components/layout/timeline/runtime/viewportBus.js";

/** 旧式监听器的参数签名（尚未迁移到 TimelineAxis 的订阅方使用）。 */
type ViewportListener = (
    scrollLeft: number,
    pxPerSec: number,
    viewportWidth: number,
    scrollTopPx: number,
    rowHeight: number,
) => void;

const bus = createViewportBus(createTimelineAxis({ pxPerSec: 150, viewportWidthPx: 1 }));

/** 不属于投影、但仍需透传给旧订阅方的上下文。 */
let rowHeight = 80;
let revision = 0;

function advance(next: {
    scrollLeft: number;
    pxPerSec: number;
    viewportWidth: number;
    scrollTopPx?: number;
    rowHeight?: number;
}): void {
    /*
     * 【rowHeight 必须**先**写】bus.patch() 是**同步**派发的：监听器在 patch
     * 返回之前就已经收到这一帧的全部参数。把赋值放在 patch 之后，监听器读到的
     * 就是**上一次**的行高 —— 一次 emit 里"行高变了"的那一帧会用旧行高绘制。
     * 默认顺序下模块初值恰好是 80，所以这个错误在单独跑本文件时看不见；
     * 一旦前面的用例把行高改成别的值（shuffle 换种子就会），它就立刻显形。
     */
    if (next.rowHeight != null) rowHeight = next.rowHeight;
    bus.patch({
        scrollLeftPx: next.scrollLeft,
        pxPerSec: next.pxPerSec,
        viewportWidthPx: next.viewportWidth,
        scrollTopPx: next.scrollTopPx,
    });
    revision += 1;
}

export const timelineViewportBus = {
    /**
     * 提交视口更新（同步派发，见文件头注释）。
     * 由 useTimelineState.syncScrollLeft() / syncScrollTop() 在每次滚动/缩放时调用。
     * scrollTopPx / rowHeight 可省略：沿用上一个值，便于只更新单一轴。
     */

    /**
     * 强制所有已注册图层按**当前投影**重绘一次（投影不变也重画）。
     *
     * 【跨工程契约的强制点】总线投影**跨工程保留**（见下方契约说明）：面板不随
     * 工程切换卸载，DOM 滚动容器才是权威，新工程内容变化引发的浏览器钳制滚动
     * 会自然触发 emit。本方法供"工程会话切换"时机调用（面板 keyed on
     * project.path）：晚挂载/带几何缓存的图层据此被显式要求"按当前工程内容 +
     * 当前投影重画一次"，杜绝任何按上个工程内容缓存的画面残留。
     */
    invalidate(): void {
        bus.invalidate();
    },

    emit(
        scrollLeft: number,
        pxPerSec: number,
        viewportWidth: number,
        scrollTopPx?: number,
        rowHeight?: number,
    ): void {
        advance({ scrollLeft, pxPerSec, viewportWidth, scrollTopPx, rowHeight });
    },

    /** 当前投影。新挂载的图层应优先用它做首次对齐。 */
    getAxis(): TimelineAxis {
        return bus.getAxis();
    },

    /** 当前快照（旧字段形态，仅供未迁移的调用方使用）。 */
    getSnapshot(): {
        scrollLeft: number;
        pxPerSec: number;
        viewportWidth: number;
        scrollTopPx: number;
        rowHeight: number;
        revision: number;
    } {
        const axis = bus.getAxis();
        return {
            scrollLeft: axis.scrollLeftPx,
            pxPerSec: axis.pxPerSec,
            viewportWidth: axis.viewportWidthPx,
            scrollTopPx: axis.scrollTopPx,
            rowHeight,
            revision,
        };
    },

    /**
     * 注册一个参与统一帧提交的图层（推荐的新接入方式）。
     *
     * @param layer 图层实现，`paint(axis)` 必须同步完成。
     * @param order 绘制顺序，取 `LAYER_ORDER` 中的值。
     * @returns 注销函数。
     */
    register(layer: TimelineLayer, order: number): () => void {
        return bus.register(layer, order);
    },

    /** 直接提交一份完整投影（绕过逐字段 patch）。 */
    commit(axis: TimelineAxis): void {
        revision += 1;
        bus.commit(axis);
    },

    /**
     * 订阅视口更新（兼容层，新代码请用 `register`）。
     *
     * 说明：旧式监听器统一排在 LAYER_ORDER.legacy，即在所有已迁移图层之后
     * 执行，以保证主图层（网格/clip/波形）的顺序稳定。
     *
     * @returns 取消订阅函数
     */
    subscribe(fn: ViewportListener, order: number = LAYER_ORDER.legacy): () => void {
        return bus.register(
            {
                name: "legacy-listener",
                paint: (axis) =>
                    fn(
                        axis.scrollLeftPx,
                        axis.pxPerSec,
                        axis.viewportWidthPx,
                        axis.scrollTopPx,
                        rowHeight,
                    ),
            },
            order,
        );
    },
};
