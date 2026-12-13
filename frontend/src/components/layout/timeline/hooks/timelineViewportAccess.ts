/**
 * TimelineViewportAccess: one interface for viewport reads / scroll writes, backed by `ScrollKernel` as ground truth.
 * Rule: `setScrollLeft` returns the value that actually took effect; this module never clamps (ScrollKernel clamps once).
 * Design notes: docs/frontend/components/layout/timeline/hooks/timelineViewportAccess.md
 */
import type React from "react";

import type { TimelineKernelHost } from "../kernel/host/timelineKernelHost";
import { applyNativeScrollLeft } from "../runtime/nativeScrollApply";

/** 模式无关的时间轴视口访问器。 */
export interface TimelineViewportAccess {
    /**
     * 当前是否由渲染内核承载视口。
     *
     * 特殊说明：只有「缩放落地」这一件事需要区分模式——旧模式的缩放必须先提交
     * React state（内容按新 pxPerSec 重排后，浏览器才会接受新的 scrollLeft），
     * 内核模式则可以一次原子提交。其余操作两种模式语义相同。
     */
    isKernel(): boolean;
    /**
     * 视口矩形（client 坐标），用于 clientX/clientY → 工程坐标换算。
     *
     * 特殊说明：会触发布局读取，只允许在低频事件（拖放 / 右键）中调用。
     *
     * @returns 容器矩形；容器不可用时为 null。
     */
    getRect(): DOMRect | null;
    /** 当前横向滚动位置（CSS px）。 */
    getScrollLeft(): number;
    /** 当前纵向滚动位置（CSS px）。 */
    getScrollTop(): number;
    /** 视口宽度（CSS px）；内核模式取缓存量测值，不触发布局。 */
    getViewportWidth(): number;
    /**
     * 当前横向缩放（px/s）。
     *
     * 【为什么需要它】"把某个工程区间带进视野"要判断区间装不装得下，而那需要知道
     * 当前缩放（见 `useCaptureReveal`）。旧实现只能靠调用方自己持有 `pxPerSecRef`，
     * 于是同一个读数有了两个来源。
     *
     * @returns 当前缩放；内核宿主不存在时返回 0（未知，调用方据此不要动视口）。
     */
    getPxPerSec(): number;
    /** 视口高度（CSS px）；内核模式取缓存量测值，不触发布局。 */
    getViewportHeight(): number;
    /**
     * 写入横向滚动位置。
     *
     * @param px 目标位置（可越界，由载体自行钳制）。
     * @returns 实际生效值（回读）。
     */
    setScrollLeft(px: number): number;
    /**
     * 写入纵向滚动位置。
     *
     * 用途：`Alt + ↑/↓` 切换轨道后把目标行带回视野。旧实现直接写原生滚动容器的
     * `scrollTop`，内核自绘滚动后必须走宿主入口——原写法依赖"轨道头滚动 → 镜像
     * 回声 → 内核跟随"的间接链路，多一层时序耦合。
     *
     * @param px 目标位置（可越界，由载体自行钳制）。
     * @returns 实际生效值（回读）。
     */
    setScrollTop(px: number): number;
    /**
     * 原子地设置缩放与横向滚动位置（**仅内核模式**）。
     *
     * 特殊说明：旧模式不支持——它的缩放必须经 React state 重排内容宽度后再落
     * scrollLeft（见 `useTimelineEventHandlers` 的旧分支）。调用方必须先判断
     * `isKernel()`。
     *
     * @param pxPerSec 目标缩放。
     * @param scrollLeft 目标横向滚动位置。
     * @returns 实际生效的真值。
     */
    setZoomAndScroll(
        pxPerSec: number,
        scrollLeft: number,
    ): { pxPerSec: number; scrollLeft: number };
}

/**
 * 创建视口访问器。
 *
 * 流程：两个 ref 都只被**延迟读取**（每次方法调用现读），因此实例可以在内核宿主
 * 创建之前构造，无需随挂载状态重建——调用方只需保证引用稳定。
 *
 * @param args.scrollRef 旧实现的原生滚动容器引用。
 * @param args.kernelHostRef 渲染内核宿主句柄引用。
 * @returns 模式无关的视口访问器。
 */
export function createTimelineViewportAccess(args: {
    scrollRef: React.MutableRefObject<HTMLDivElement | null>;
    kernelHostRef: React.MutableRefObject<TimelineKernelHost | null>;
}): TimelineViewportAccess {
    const { scrollRef, kernelHostRef } = args;

    return {
        isKernel() {
            return kernelHostRef.current !== null;
        },

        getRect() {
            const host = kernelHostRef.current;
            if (host !== null) return host.getContainerRect();
            return scrollRef.current?.getBoundingClientRect() ?? null;
        },

        getScrollLeft() {
            const host = kernelHostRef.current;
            if (host !== null) return host.getViewport().scrollLeft;
            return scrollRef.current?.scrollLeft ?? 0;
        },

        getScrollTop() {
            const host = kernelHostRef.current;
            if (host !== null) return host.getViewport().scrollTop;
            return scrollRef.current?.scrollTop ?? 0;
        },

        getViewportWidth() {
            const host = kernelHostRef.current;
            if (host !== null) return host.getViewport().viewportWidth;
            return scrollRef.current?.clientWidth ?? 0;
        },

        getPxPerSec() {
            const host = kernelHostRef.current;
            if (host !== null) return host.getViewport().pxPerSec;
            return 0;
        },

        getViewportHeight() {
            const host = kernelHostRef.current;
            if (host !== null) return host.getViewport().viewportHeight;
            return scrollRef.current?.clientHeight ?? 0;
        },

        setScrollLeft(px: number) {
            const host = kernelHostRef.current;
            if (host !== null) {
                host.setScrollLeft(px);
                return host.getViewport().scrollLeft;
            }
            const scroller = scrollRef.current;
            if (scroller === null) return px;
            return applyNativeScrollLeft(scroller, px);
        },

        setScrollTop(px: number) {
            const host = kernelHostRef.current;
            if (host !== null) {
                host.setScrollTop(px);
                return host.getViewport().scrollTop;
            }
            const scroller = scrollRef.current;
            if (scroller === null) return px;
            // 旧模式：浏览器自己会把越界值夹回合法范围，写入后回读即为真值。
            scroller.scrollTop = px;
            return scroller.scrollTop;
        },

        setZoomAndScroll(pxPerSec: number, scrollLeft: number) {
            const host = kernelHostRef.current;
            if (host === null) {
                // 旧模式不支持：返回当前真值，调用方必须先判断 isKernel()。
                const scroller = scrollRef.current;
                return {
                    pxPerSec,
                    scrollLeft: scroller?.scrollLeft ?? scrollLeft,
                };
            }
            return host.setViewport({ pxPerSec, scrollLeft });
        },
    };
}
