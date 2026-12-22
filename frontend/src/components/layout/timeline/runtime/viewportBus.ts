/**
 * Viewport bus factory: packages a "projection + frame committer" into a bus.
 * Rule: commits are synchronous (scroll events fire before paint); identical projections skip the whole redraw.
 * Design notes: docs/frontend/components/layout/timeline/runtime/viewportBus.md
 */

import {
    createTimelineFrameCommitter,
    type TimelineFrameCommitter,
    type TimelineLayer,
} from "./timelineFrameCommitter.js";
import { withAxis, type TimelineAxis } from "../../renderKernel/timelineAxis.js";

/** 视口总线。 */
export interface ViewportBus {
    /** 当前投影（新挂载的图层可用它做首次对齐，不会读到别的面板的残留值）。 */
    getAxis(): TimelineAxis;
    /** 注册一个参与统一帧提交的图层，返回注销函数。 */
    register(layer: TimelineLayer, order: number): () => void;
    /** 直接提交一份新投影。 */
    commit(axis: TimelineAxis): void;
    /**
     * 强制重绘所有已注册图层（**投影不变也重画**）。
     *
     * 【为什么需要】`commit` / `patch` 会因投影相同而被帧提交器去重，这只覆盖
     * "视口变了"一类变化。还有一类变化与投影无关 —— 例如绘制中的参数曲线只
     * 写在 ref 上（不触发 React 渲染），而波形面是 memo 组件 + 几何缓存，
     * 收不到通知，必须被显式告知"内容变了，按同一投影重画一次"。
     */
    invalidate(): void;
    /** 在现有投影上打补丁后提交（未给出的字段沿用旧值）。 */
    patch(next: Partial<TimelineAxis>): void;
    /** 已注册图层数，供测试与诊断使用。 */
    layerCount(): number;
}

/**
 * 创建视口总线。
 *
 * @param initial 初始投影。
 * @returns 总线实例；内部持有独立的帧提交器，因此两个面板的总线互不干扰。
 */
export function createViewportBus(initial: TimelineAxis): ViewportBus {
    let axis = initial;
    const committer: TimelineFrameCommitter = createTimelineFrameCommitter(initial);

    return {
        getAxis() {
            return axis;
        },

        register(layer, order) {
            return committer.register(layer, order);
        },

        commit(next) {
            axis = next;
            committer.commit(axis);
        },

        invalidate() {
            // force：绕过 axisEquals 去重，让图层按当前投影重新绘制。
            committer.commit(axis, { force: true });
        },

        patch(next) {
            axis = withAxis(axis, next);
            committer.commit(axis);
        },

        layerCount() {
            return committer.layerCount();
        },
    };
}
