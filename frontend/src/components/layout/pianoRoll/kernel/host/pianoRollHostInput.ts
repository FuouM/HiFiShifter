/**
 * Piano-roll kernel host: input and environment listeners.
 * Viewport observers (resize / visibility / dock reattach / DPR) and the self-drawn
 * scrollbar (thumb drag, track paging) plus vertical keyboard scrolling.
 */

import { PANEL_REATTACHED_EVENT } from "../../../../dock/useDockSlot";
import { subscribeDevicePixelRatio } from "../../../../../hooks/useDevicePixelRatio";
import { isStylusLike } from "../../../../../utils/penInput";
import { resolveKeyboardScrollTarget } from "../../../renderKernel/keyboardScroll";
import { scrollTargetFromTrackClick } from "../../../renderKernel/scrollbars";
import { applyThumbDrag, commitUserGesture, scrollbarGeometries } from "./pianoRollHostScrollbars";
import { measureViewport, registerListener, type PianoRollHostContext } from "./pianoRollHostState";

/**
 * 登记尺寸 / 可见性 / 停靠搬回 / DPR 变化的订阅（全部走完整失效）。
 *
 * @param ctx 宿主上下文。
 */
export function installViewportObservers(ctx: PianoRollHostContext): void {
    const { container } = ctx.args;
    const { scroll } = ctx;
    const s = ctx.state;
    // 【为什么还需要 IntersectionObserver】坑位里的非活动标签页常常用 `display: none`
    // 隐藏。此时布局尺寸从 N 变成 0、再变回 N，ResizeObserver **应该**触发，但浏览器
    // 也可能在元素不可见期间直接丢弃画布的 backing store：尺寸回来时它已经是一张空白
    // 画布，而"尺寸没变"意味着没有任何一次重绘被排上。
    //
    // 交集从 0 变回正数是一个**独立于尺寸变化**的信号，正好覆盖这种情形。
    // 它只在真正不可见→可见时触发，正常滚动/缩放不会让它变红，因此不会引入额外重绘。
    const intersectionCtor = (globalThis as { IntersectionObserver?: typeof IntersectionObserver })
        .IntersectionObserver;
    if (typeof intersectionCtor === "function") {
        let wasVisible = false;
        const observer = new intersectionCtor((entries) => {
            const entry = entries[entries.length - 1];
            if (!entry) return;
            const visible = entry.isIntersecting && entry.intersectionRatio > 0;
            if (visible && !wasVisible) {
                // 刚回到可见：重新量一次尺寸并整帧重绘，不依赖"尺寸一定变了"。
                measureViewport(s, container);
                scroll.reclamp();
                ctx.invalidateFull();
            }
            wasVisible = visible;
        });
        observer.observe(container);
        s.teardown.push(() => observer.disconnect());
    }

    // 面板宿主被停靠层搬回来时整帧重绘（见 `useDockSlot` 的广播注释）。
    // 尺寸没变、可见性没变、数据也没变 —— 只有"刚被搬回来"这一件事能作为重绘依据。
    // 【为什么守卫 window】本模块的既定契约是"无 jsdom 的 node 环境可测"（见测试
    // 文件头注释）：浏览器/WebView 恒有 window，node 测试环境没有——那里的记录型桩
    // 不会触发停靠搬移，跳过该监听不影响被测语义（与下方 ResizeObserver 同款守卫）。
    const reattachTarget: Window | null = typeof window !== "undefined" ? window : null;
    if (reattachTarget !== null) {
        const onPanelReattached = () => {
            measureViewport(s, container);
            scroll.reclamp();
            ctx.invalidateFull();
        };
        reattachTarget.addEventListener(PANEL_REATTACHED_EVENT, onPanelReattached);
        s.teardown.push(() =>
            reattachTarget.removeEventListener(PANEL_REATTACHED_EVENT, onPanelReattached),
        );
    }

    const resizeObserverCtor = (globalThis as { ResizeObserver?: typeof ResizeObserver })
        .ResizeObserver;
    if (typeof resizeObserverCtor === "function") {
        const observer = new resizeObserverCtor(() => {
            measureViewport(s, container);
            // 尺寸变化会改变横向上限（视口宽影响滚动条几何）与竖向上限的组成项，
            // 必须按新边界重新钳制，否则已提交位置可能越界。
            scroll.reclamp();
            ctx.invalidateFull();
        });
        observer.observe(container);
        s.teardown.push(() => observer.disconnect());
    }

    // DPR 变化（浏览器缩放 / 换显示器）不会触发 ResizeObserver（它观察 CSS 布局盒，
    // 纯 dpr 变化不改 CSS 尺寸），但 GL backing store、网格半像素取向与字形图集全部
    // 依赖 dpr。这里只负责标脏：下一帧重新光栅化，并按 `glyphAtlasDpr` 重建字形图集。
    s.teardown.push(
        subscribeDevicePixelRatio(() => {
            ctx.invalidateFull();
        }),
    );
}

/**
 * 登记自绘滚动条（拖 thumb / 点轨道翻页）与竖向键盘滚动的监听。
 *
 * @param ctx 宿主上下文。
 */
export function installScrollbarInput(ctx: PianoRollHostContext): void {
    const { container, hScrollbarThumb, vScrollbarThumb, hScrollbarTrack, vScrollbarTrack } =
        ctx.args;
    const { scroll } = ctx;
    const s = ctx.state;
    // ── 输入：自绘滚动条（拖 thumb / 点轨道翻页）──────────────────────
    //
    // 【为什么必须在阶段 1 就做】内核模式隐藏了原生滚动条（否则与自绘条重复显示）。
    // 隐藏后「拖滚动条」这个动作就没有载体了——不补上就是**功能退化**，而不是
    // 视觉差异。轨道点击同理（旧实现由浏览器翻页）。滚轮 / 键盘 / 中键在阶段 1
    // 仍走面板既有路径（Task 7 迁移），故此处只做这两种指针交互。

    /**
     * 造一个 thumb 拖拽的按下处理器。
     *
     * 流程：记录起点（指针位置 + 当时的滚动位置）→ 指针移动时按位移比例换算增量。
     *
     * 特殊说明：位移换算走 `scrollDeltaFromThumbDrag`（thumb 行程 → 内容滚动空间的
     * 比例放大），与时间轴内核同一函数，保证两个面板拖拽手感一致。起点记录滚动值
     * 而不是每帧累加，避免换算误差累积导致「拖远了松开还在漂」。
     *
     * @param axis 轴别。
     * @returns 事件处理器。
     */
    function makeThumbPointerDown(axis: "x" | "y") {
        return (event: PointerEvent) => {
            // 数位笔 / 触摸不拖 thumb：8px 窄命中，画线起止误触即劫持滚动。
            if (isStylusLike(event)) return;
            event.preventDefault();
            // 阻止冒泡：轨道处理器据此判定「到达轨道的按下必然不在 thumb 上」，
            // 无需二次命中判定（与时间轴内核同一约定）。
            event.stopPropagation();
            s.dragAxis = axis;
            s.dragPointerId = event.pointerId;
            s.dragStartPointer = axis === "x" ? event.clientX : event.clientY;
            s.dragStartScroll = axis === "x" ? scroll.get().scrollLeft : scroll.get().scrollTop;
            (event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId);
        };
    }

    const onThumbPointerMove = (event: PointerEvent): void => {
        if (s.dragAxis === null) return;
        if (event.pointerId !== s.dragPointerId) return;
        applyThumbDrag(
            ctx,
            (s.dragAxis === "x" ? event.clientX : event.clientY) - s.dragStartPointer,
        );
    };
    const onThumbPointerUp = (event: PointerEvent): void => {
        if (s.dragAxis === null) return;
        if (event.pointerId !== s.dragPointerId) return;
        s.dragAxis = null;
        s.dragPointerId = null;
    };

    registerListener(s, hScrollbarThumb, "pointerdown", makeThumbPointerDown("x") as EventListener);
    registerListener(s, vScrollbarThumb, "pointerdown", makeThumbPointerDown("y") as EventListener);
    // 拖拽的移动 / 抬起挂在 **window** 上：指针移出 thumb（甚至移出窗口）后
    // 仍要跟随，只挂 thumb 会在移出瞬间丢掉拖拽。
    //
    // 特殊说明：`window` 经 `globalThis` 安全解析而不是裸引用——本模块要在无 DOM 的
    // node 环境单测（见同目录 `.test.ts`），裸引用会让导入期就抛 ReferenceError。
    const windowTarget = (globalThis as { window?: Window }).window;
    if (windowTarget !== undefined) {
        registerListener(s, windowTarget, "pointermove", onThumbPointerMove as EventListener);
        registerListener(s, windowTarget, "pointerup", onThumbPointerUp as EventListener);
        registerListener(s, windowTarget, "pointercancel", onThumbPointerUp as EventListener);
    }

    /**
     * 造一个「点击轨道翻页」的按下处理器。
     *
     * 语义与原生滚动条一致：点在 thumb **之前** 向该方向翻一页，**之后** 向后翻一页。
     * 翻页量 = 该轴视口尺寸（浏览器的轨道翻页按整屏走）。目标值可能越界，交给
     * `ScrollKernel` 钳制（与所有写入路径同一约定）。
     *
     * 特殊说明：几何与当前位置都必须是**原生坐标**口径（与 `scrollbarGeometries`
     * 同源），否则同步模式下判定用的 thumb 区间会整体偏移一个 offset，表现为
     * 「点轨道有时候没反应」。
     *
     * @param axis 轴别。
     * @returns 事件处理器。
     */
    function makeTrackPointerDown(axis: "x" | "y") {
        return (event: PointerEvent) => {
            // 数位笔 / 触摸不触发轨道翻页（与 thumb 同一防误触约定）。
            if (isStylusLike(event)) return;
            const track = event.currentTarget as HTMLElement;
            const trackRect = track.getBoundingClientRect();
            const view = scroll.get();
            const geometries = scrollbarGeometries(ctx);
            // 先算目标再决定是否吞事件：不可滚动（几何 scrollable=false）时
            // `scrollTargetFromTrackClick` 返回 null —— 此时**不能** preventDefault /
            // stopPropagation，否则轨道（透明、恒挂载）会在无可滚内容时依旧
            // 劫持贴边内容的按下事件（竖向缩到最小、thumb 隐藏后尤其实际）。
            if (axis === "x") {
                const target = scrollTargetFromTrackClick(
                    event.clientX - trackRect.left,
                    geometries.horizontal,
                    view.scrollLeft,
                    s.viewportWidthPx,
                );
                if (target === null) return;
                event.preventDefault();
                event.stopPropagation();
                scroll.setScrollLeft(target);
                // 用户手势：点轨道翻页同样需要同步共享视口 + 同任务提交。
                commitUserGesture(ctx, "x");
                return;
            }
            const target = scrollTargetFromTrackClick(
                event.clientY - trackRect.top,
                geometries.vertical,
                view.scrollTop,
                s.viewportHeightPx,
            );
            if (target === null) return;
            event.preventDefault();
            event.stopPropagation();
            scroll.setScrollTop(target);
            commitUserGesture(ctx, "y");
        };
    }

    if (hScrollbarTrack !== undefined) {
        registerListener(
            s,
            hScrollbarTrack,
            "pointerdown",
            makeTrackPointerDown("x") as EventListener,
        );
    }
    if (vScrollbarTrack !== undefined) {
        registerListener(
            s,
            vScrollbarTrack,
            "pointerdown",
            makeTrackPointerDown("y") as EventListener,
        );
    }

    // ── 输入：竖向键盘滚动 ───────────────────────────────────────────
    //
    // 【为什么必须收进内核】旧实现里 PageUp / PageDown / Home / End 是靠**浏览器
    // 的原生滚动**生效的。内核模式下原生 scroller 只是被动镜像，其 `scroll` 事件
    // 会被当作回声忽略（原生 scroller 只是镜像）——原生那次变化就没人采纳了，四个
    // 键会**彻底失效**。时间轴内核早已把键盘滚动收进宿主（见
    // `timelineKernelHost.onKeyDown`），本面板此前漏了这一条。
    //
    // 【为什么只处理竖向】横向的四个键在既有实现里本来就不生效（旧实现实测：
    // PageDown/End/Home 均不改变 `scrollLeft`，只有竖向变化），迁移不得顺手改变
    // 行为。横向键盘滚动是独立议题，不在本次范围。
    //
    // 特殊说明：监听挂在**容器**上而不是 window。容器带 `tabIndex`，是键盘焦点
    // 的宿主；挂 window 会把按键从其它面板抢过来。
    function onKeyDown(event: KeyboardEvent): void {
        const target = resolveKeyboardScrollTarget({
            key: event.key,
            scrollTopPx: scroll.get().scrollTop,
            viewportHeightPx: s.viewportHeightPx,
            maxScrollTopPx: scroll.maxScrollTop(),
        });
        if (target === null) return;
        // 只有确实归本面板处理时才阻止默认：否则会连带吞掉浏览器的其它行为。
        event.preventDefault();
        scroll.setScrollTop(target);
    }
    registerListener(s, container, "keydown", onKeyDown as EventListener);
}
