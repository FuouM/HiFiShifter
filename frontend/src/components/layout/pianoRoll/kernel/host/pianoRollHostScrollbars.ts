/**
 * Piano-roll kernel host: scrollbar geometry and user-gesture commits.
 * Single source of scrollbar geometry (drawing + hit tests), thumb-drag position math,
 * and the "user gesture → notify + same-task paint" commit path.
 */

import { scrollDeltaFromThumbDrag } from "../../../renderKernel/scrollbars";
import {
    resolvePianoRollScrollbarGeometries,
    type PianoRollScrollbarGeometries,
} from "../scroll/scrollbarSpec";
import { horizontalOffsetPx, type PianoRollHostContext } from "./pianoRollHostState";

/**
 * 通知面板：水平位置由**用户手势**改变（绘制坐标）。
 *
 * 特殊说明：只在拖 thumb / 点轨道翻页这类宿主亲自解析的手势后调用，绝不在
 * 镜像回写或面板命令式写入后调用——详见 `onUserScrollLeft` 的说明。
 */
export function notifyUserScrollLeft(ctx: PianoRollHostContext): void {
    ctx.args.onUserScrollLeft?.(ctx.scroll.get().scrollLeft - horizontalOffsetPx(ctx.args));
}

/**
 * 用户手势的视口提交：上报来源 + **同任务**绘制。
 *
 * 【为什么手势必须同任务绘制】面板的权威写入点（缩放落地、共享视口应用、值域
 * 平移/缩放）以及原生滚动事件路径都已改为同步提交（见 `paintNow`）。宿主自己解析
 * 的手势（拖 thumb、点轨道翻页）若仍走 `invalidate()` 的 rAF 合并，就只剩它在
 * 下一帧才动：同一屏里"内容 / 曲线 / 播放头"比指针慢一帧，而其他路径已经不慢。
 * 统一成本方法后，所有用户手势都是"写内核 → 同任务提交"。
 *
 * 特殊说明：程序化写入（面板的数据驱动 re-clamp、镜像回写、共享视口应用）不走
 * 这里——那些路径的绘制仍由 rAF 合并，避免把连续的数据更新变成逐次绘制。
 *
 * @param axis 手势作用的轴（"x" 还会上报共享视口的用户来源）。
 */
export function commitUserGesture(ctx: PianoRollHostContext, axis: "x" | "y"): void {
    if (axis === "x") notifyUserScrollLeft(ctx);
    ctx.flush();
}

/**
 * 计算两条滚动条的几何（**绘制与命中的唯一几何来源**）。
 *
 * 【为什么必须是唯一来源】宿主有三处需要几何：每帧写 thumb 样式、thumb 拖拽的
 * 位移换算、轨道点击的翻页判定。若各自算一遍，口径（内容尺寸是否含偏移、位置用
 * 原生还是绘制坐标）迟早分叉，表现就是「画出来的 thumb 和能拖的范围不一致」。
 *
 * 口径（与旧实现的原生滚动条逐值对齐，见 `scrollbarSpec` 的入参说明）：
 * - 内容尺寸 = 滚动上限 + 视口尺寸（水平即原生 `scrollWidth` = 内容宽 + 视口宽）；
 * - 位置、上限都用**原生坐标**。`computeScrollbar` 的 thumb 起点是
 *   `位置 / 上限`，两者必须同域；上限是原生域（内容宽，不含偏移），位置若减去
 *   偏移就会让 thumb 在同步模式下永远走不到轨道末端（拖拽本身用的是增量，两域
 *   相减抵消，因此只有起点会错——正是"能拖到但画不对"这类难查的不一致）。
 *
 * @returns 两条轴的几何；不可滚动时 `scrollable` 为 false。
 */
export function scrollbarGeometries(ctx: PianoRollHostContext): PianoRollScrollbarGeometries {
    const s = ctx.state;
    const view = ctx.scroll.get();
    // 竖向值域：thumb 长度按「可见 span / 值域全长」的比例伸缩（原生滚动条
    // 同构），缩放到最小（span 覆盖全长）时几何报告不可滚动 → 宿主隐藏
    // thumb。滚动手感（scrollTop ↔ center 映射、滚轮步进）不受影响。
    const domain = ctx.data().valueDomain;
    return resolvePianoRollScrollbarGeometries({
        viewportWidthPx: s.viewportWidthPx,
        viewportHeightPx: s.viewportHeightPx,
        scrollLeftPx: view.scrollLeft,
        scrollTopPx: view.scrollTop,
        maxScrollLeftPx: ctx.scroll.maxScrollLeft(),
        maxScrollTopPx: ctx.scroll.maxScrollTop(),
        verticalValueDomain: domain,
    });
}

/**
 * 把 thumb 拖拽位移换算为滚动位置并提交。
 *
 * 特殊说明：水平轴的起点是**原生坐标**，因此拖拽增量直接加在原生位置上——
 * 偏移在两侧同时存在、相减抵消，无需在此换算。
 *
 * @param pointerDeltaPx 指针相对按下点的位移（CSS px）。
 */
export function applyThumbDrag(ctx: PianoRollHostContext, pointerDeltaPx: number): void {
    const s = ctx.state;
    const geometries = scrollbarGeometries(ctx);
    if (s.dragAxis === "x") {
        ctx.scroll.setScrollLeft(
            s.dragStartScroll +
                scrollDeltaFromThumbDrag(
                    pointerDeltaPx,
                    geometries.horizontal,
                    ctx.scroll.maxScrollLeft(),
                ),
        );
        // 用户手势：拖 horizontal thumb 是真实意图，需通知面板同步共享视口；
        // 同时同任务提交（内容 / 曲线 / 播放头与指针同帧）。
        commitUserGesture(ctx, "x");
        return;
    }
    ctx.scroll.setScrollTop(
        s.dragStartScroll +
            scrollDeltaFromThumbDrag(
                pointerDeltaPx,
                geometries.vertical,
                ctx.scroll.maxScrollTop(),
            ),
    );
    commitUserGesture(ctx, "y");
}
