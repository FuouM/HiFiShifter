/**
 * Timeline kernel host · scrolling and zooming: self-drawn scrollbars (thumb drag, track
 * click), wheel scroll/zoom, vertical-zoom settle, drag edge auto-scroll, middle-button pan.
 */
import type { Keybinding } from "../../../../../features/keybindings/types";
import {
    MAX_PX_PER_SEC,
    MAX_ROW_HEIGHT,
    MIN_PX_PER_SEC,
    MIN_ROW_HEIGHT,
    NEW_TRACK_SENTINEL,
    TRACK_ADD_ROW_HEIGHT,
    WHEEL_ZOOM_IN_FACTOR,
    WHEEL_ZOOM_OUT_FACTOR,
} from "../../constants";
import { SCROLLBAR_SIZE_PX, VERTICAL_ZOOM_SETTLE_TIMEOUT_MS, clampNumber } from "./hostShared";
import { type ScrollbarZone, getTimelineWheelAction } from "../../../wheelGesture";
import { WHEEL_LINE_HEIGHT_PX } from "../../../../../utils/pinchGesture";
import {
    computeScrollbar,
    scrollDeltaFromThumbDrag,
    scrollTargetFromTrackClick,
    scrollbarContentSizePx,
} from "../../../renderKernel/scrollbars";
import { createVerticalZoomFlight, shouldSettleVerticalZoom } from "../input/verticalZoomSettle";
// 拖拽边缘自动滚屏：内核自绘滚动没有浏览器兜底，缺了它 clip 拖到视口边缘就再也
// 无法继续右移（设计文档早已承诺、此前未实现）。
import { dragAutoScrollAxesForGesture, resolveDragEdgeScroll2D } from "../input/dragAutoScroll";
import {
    isModifierActive,
    isNoneBinding,
} from "../../../../../features/keybindings/keybindingsSlice";
import { isStylusLike } from "../../../../../utils/penInput";
import { normalizeWheelDelta } from "../input/normalizeWheel";
import { resolveHorizontalWheelZoom } from "../../runtime/timelineScrollRange";
import { resolveTimelineMinPxPerSec } from "../../runtime/timelineZoomBounds";
import {
    resolveVerticalZoomScrollTop,
    resolveVerticalZoomStep,
} from "../input/verticalZoomRequest";
// 缩放方向判定：**不能只看 deltaY 的符号**（`deltaY = 0` 会被判成缩小、变号噪声会
// 逐事件翻转方向 → Windows 上表现为剧烈抖动）。见该模块文件头与回归测试。
import { resolveWheelZoomStep } from "../input/wheelZoomIntent";
import { shouldWrite } from "./timelineDomWriteGuards";
import type { TimelineHostContext } from "./hostContext";

/** Scroll / zoom operations (scrollbars, wheel, auto-scroll, pan). */
export interface ScrollZoomOps {
    hasNewTrackSentinelPreview(): boolean;
    verticalContentSizePx(): number;
    updateScrollbars(): void;
    mirrorTrackListScrollTop(): void;
    settleVerticalZoom(): void;
    scrollbarZoneAt(clientX: number, clientY: number, rect: DOMRect): ScrollbarZone | null;
    onWheel(event: WheelEvent): void;
    applyHorizontalWheelZoom(factor: number, anchorScreenX: number): void;
    stopDragAutoScroll(): void;
    tickDragAutoScroll(): void;
    noteDragAutoScrollPointer(event: PointerEvent): void;
    startMiddlePan(event: PointerEvent): void;
    onPanPointerMove(event: PointerEvent): void;
    endPan(event?: PointerEvent): void;
    makeThumbPointerDown(axis: "x" | "y"): (event: PointerEvent) => void;
    applyThumbDrag(pointerDeltaPx: number): void;
    onPointerMove(event: PointerEvent): void;
    endThumbDrag(): void;
    onPointerUp(event: PointerEvent): void;
    makeTrackPointerDown(axis: "x" | "y"): (event: PointerEvent) => void;
}

/**
 * Create the scroll / zoom operations bound to one host instance.
 *
 * @param h Host context (state, wiring, and the other modules' operations).
 * @returns The bound operations.
 */
export function createScrollZoomOps(h: TimelineHostContext): ScrollZoomOps {
    const {
        container,
        data,
        hScrollbarThumb,
        hScrollbarTrack,
        onRowHeightChange,
        onZoomChange,
        onZoomRequest,
        scroll,
        state,
        sync,
        vScrollbarThumb,
        vScrollbarTrack,
        wheelZoomAccumulator,
    } = h;

    /**
     * 当前是否有 clip 落在「新建轨道」哨兵上（= 幽灵行正在显示）。
     *
     * 由面板把哨兵轨写进乐观位置来实现（`moveClipTrack(NEW_TRACK_SENTINEL)`）；
     * 内核据此把幽灵行计入竖直内容高（见 `extraContentHeightPx`）。
     *
     * @returns 有哨兵 clip 时为 true。
     */
    function hasNewTrackSentinelPreview(): boolean {
        return data().clips.some((clip) => clip.trackId === NEW_TRACK_SENTINEL);
    }

    /**
     * 自绘滚动条的**竖直内容尺寸**（CSS px）。
     *
     * 【为什么单独成函数】`ScrollKernel` 的竖直上限用的是「轨道行高之和 + 添加轨道行」
     * （见创建处 `extraContentHeightPx`）。滚动条的 thumb 长度 / 翻页量都由内容尺寸
     * 推出，若这里只算行高之和，thumb 长度与滚动范围就会**互相矛盾**：滚到底时
     * thumb 没到轨道末端、点轨道翻页的目标值也与实际上限不符（表现为末段"跳一下"）。
     *
     * 特殊说明：**几何类的轨道内容边界不要用它**——网格线与行分界线的下边界就是
     * 轨道行底部（添加轨道行不画网格），那两处仍按 `tracks × rowHeight`。
     *
     * @returns 竖直内容高度（CSS px）。
     */
    function verticalContentSizePx(): number {
        const view = scroll.get();
        return data().tracks.length * view.rowHeight + TRACK_ADD_ROW_HEIGHT;
    }

    /** 更新自绘滚动条 thumb 的几何（每帧一次，值变化才写 DOM）。 */
    function updateScrollbars(): void {
        const view = scroll.get();
        const horizontal = computeScrollbar({
            contentSizePx: scrollbarContentSizePx(scroll.maxScrollLeft(), state.viewportWidthPx),
            viewportSizePx: state.viewportWidthPx,
            scrollPx: view.scrollLeft,
            maxScrollPx: scroll.maxScrollLeft(),
        });
        const horizontalKey = `${horizontal.scrollable ? 1 : 0}|${Math.round(
            horizontal.thumbLengthPx,
        )}|${Math.round(horizontal.thumbStartPx)}`;
        if (horizontalKey !== state.lastHorizontalThumbKey) {
            state.lastHorizontalThumbKey = horizontalKey;
            hScrollbarThumb.style.width = `${Math.max(0, horizontal.thumbLengthPx)}px`;
            hScrollbarThumb.style.transform = `translateX(${Math.max(0, horizontal.thumbStartPx)}px)`;
            hScrollbarThumb.style.display = horizontal.scrollable ? "block" : "none";
            // 轨道交互随可滚动性启停：不可滚动时轨道是透明的"幽灵条"，却仍会
            // 拦截下方内容的指针事件（缩放到内容装得下时，底缘 8px 的 clip /
            // 背景全部点不到）。可滚动时轨道承载"点空白翻页"。
            if (hScrollbarTrack) {
                hScrollbarTrack.style.pointerEvents = horizontal.scrollable ? "auto" : "none";
            }
        }

        const vertical = computeScrollbar({
            contentSizePx: verticalContentSizePx(),
            viewportSizePx: state.viewportHeightPx,
            scrollPx: view.scrollTop,
            maxScrollPx: scroll.maxScrollTop(),
        });
        const verticalKey = `${vertical.scrollable ? 1 : 0}|${Math.round(
            vertical.thumbLengthPx,
        )}|${Math.round(vertical.thumbStartPx)}`;
        if (verticalKey !== state.lastVerticalThumbKey) {
            state.lastVerticalThumbKey = verticalKey;
            vScrollbarThumb.style.height = `${Math.max(0, vertical.thumbLengthPx)}px`;
            vScrollbarThumb.style.transform = `translateY(${Math.max(0, vertical.thumbStartPx)}px)`;
            vScrollbarThumb.style.display = vertical.scrollable ? "block" : "none";
            // 同水平条：不可滚动时轨道放行指针事件（见上）。
            if (vScrollbarTrack) {
                vScrollbarTrack.style.pointerEvents = vertical.scrollable ? "auto" : "none";
            }
        }
    }

    /**
     * 把轨道头容器的滚动位置**立即**镜像到内核当前位置。
     *
     * 【为什么不能只在绘制阶段镜像——"纵向缩放像在纵向滚动"的第二半根因】
     * 绘制阶段的 `syncDom` 也会写 `trackList.scrollTop`，但它只在 rAF 绘制里执行。
     * 而滚轮/键盘/拖动等输入是**同步**写滚动内核的；输入后内核只经订阅把绘制
     * `invalidate`（排到下一帧），于是从"内核已改"到"轨道头跟上"之间隔着整整一帧。
     * 实测（指针 x=1000，连续三次 ctrl+滚轮放大）：
     *   kST=3.8 而 domST=0    → 画布行顶 108.2 vs 轨道头行顶 112（错位 3.8px）
     *   kST=8.07 而 domST=4   → 103.93 vs 108（错位 4.07px）
     *   kST=12.82 而 domST=8  → 99.18 vs 104（错位 4.82px）
     * 每步缩放都错位一次，用户看到的就是"缩放时纵向滚动了一下"。
     *
     * 因此把镜像提前到**订阅回调**里：它与内核提交同一次同步调用栈，写入立即生效，
     * 画布与轨道头在同一次合成里取到同一位置。绘制阶段的 `syncDom` 保留——它还要
     * 处理横向平移、吸附层与 ghost 层，且其 `shouldWrite` 去重会让这里已写过的值
     * 不再重复写。
     *
     * 特殊说明：容差与 `syncDom` 一致（0.5px），避免"内核 → DOM → 内核"回声循环
     * （见 `timeline/scrollEcho` 与 `getMirroredTrackListScrollTop`）。
     */
    function mirrorTrackListScrollTop(): void {
        // 竖直缩放在途：此刻轨道头 DOM 还是旧行高，写入会被钳制（见
        // `verticalZoomInFlight`）。跳过，等行高落地后由 `settleVerticalZoom` 补写。
        if (state.verticalZoomInFlight != null) return;
        const trackList = sync?.trackListScroller?.() ?? null;
        if (trackList == null) return;
        const view = scroll.get();
        if (
            trackList !== state.lastTrackListEl ||
            shouldWrite(view.scrollTop, state.lastTrackListScrollTop, 0.5)
        ) {
            trackList.scrollTop = view.scrollTop;
            // 记录**读回值**而非请求值：浏览器可能在内容高未及时更新时钳制写入
            // （轨道头 DOM 的内容高由 React 行渲染决定，未必与内核上限逐像素相等）。
            // 以读回值为回声基准，这次钳制就不会被误判成用户输入而把内核拽回 ——
            // 这是"防拽回"的最后一道防线（见 `timeline/scrollEcho`）。
            // 元素身份同样参与去重：容器被重建后 scrollTop 归零，值没变也要补写。
            state.lastTrackListEl = trackList;
            state.lastTrackListScrollTop = trackList.scrollTop;
        }
    }

    /**
     * 结算在途的竖直缩放：React 行高落地（或兜底超时）后补写一次轨道头位置。
     *
     * 由 `ensureScene` 在检测到 React 行高变化时调用（每帧一处，且行高一变就立即结算）。
     * 见 `verticalZoomInFlight` 的完整机制说明。
     */
    function settleVerticalZoom(): void {
        const flight = state.verticalZoomInFlight;
        if (flight == null) return;
        if (
            !shouldSettleVerticalZoom({
                flight,
                landedRowHeight: data().rowHeight,
                nowMs: performance.now(),
                timeoutMs: VERTICAL_ZOOM_SETTLE_TIMEOUT_MS,
            })
        ) {
            return;
        }
        // 先清标志再补写：`mirrorTrackListScrollTop` 依赖它为 null 才会真正写入。
        state.verticalZoomInFlight = null;
        mirrorTrackListScrollTop();
    }

    /**
     * 判断指针是否悬停在自绘滚动条上。
     *
     * 规则：竖直条占右侧 `SCROLLBAR_SIZE_PX` 宽，水平条占底部同样高；右下角
     * 交叠处归竖直（与既有 `nativeScrollbarZoneAt` 的判定顺序一致）。
     *
     * 特殊说明：**该轴必须真的可以滚动**才认作悬停区。旧实现的
     * `nativeScrollbarZoneAt` 判的是「原生滚动条是否占位」（`offsetWidth − clientWidth > 0`）
     * ——不可滚动时压根没有滚动条，那块区域也就不该抢滚轮。内核原先无条件按右侧 /
     * 底部 8px 判定，于是内容装得下时右边缘的滚轮会变成"什么也不做"（被吞掉），
     * 而那里本该是正常的平移 / 缩放。
     *
     * @param clientX 指针视口坐标 X。
     * @param clientY 指针视口坐标 Y。
     * @param rect 宿主容器的视口矩形。
     * @returns 命中的滚动条轴；未命中为 null。
     */
    function scrollbarZoneAt(
        clientX: number,
        clientY: number,
        rect: DOMRect,
    ): ScrollbarZone | null {
        if (
            clientX < rect.left ||
            clientX > rect.right ||
            clientY < rect.top ||
            clientY > rect.bottom
        ) {
            return null;
        }
        if (clientX > rect.right - SCROLLBAR_SIZE_PX && scroll.maxScrollTop() > 0) {
            return "vertical";
        }
        if (clientY > rect.bottom - SCROLLBAR_SIZE_PX && scroll.maxScrollLeft() > 0) {
            return "horizontal";
        }
        return null;
    }

    /**
     * 解析并执行滚轮手势。
     *
     * 流程（与 `TimelineScrollArea` 的旧实现逐条对齐）：
     * 1. 悬停滚动条 → 滚轮只归属该轴（无修饰键 = 该轴滚动，`scrollbarZoom` = 该轴缩放），
     *    优先于一切全局绑定；
     * 2. 否则按 keybinding 判定四类请求（none-binding 在**无修饰键**时命中）；
     * 3. `getTimelineWheelAction` 把请求 + delta 主轴映射为具体动作；
     * 4. 滚动类动作直接改视口；缩放类动作走 `resolveHorizontalWheelZoom`
     *    （含播放头锚点与上下限）或行高缩放（锚点 = 指针下的行位置不变）。
     *
     * @param event 原生 wheel 事件。
     * @returns 无返回值。
     */
    function onWheel(event: WheelEvent): void {
        const rect = container.getBoundingClientRect();
        const d = data();
        const kb = d.keybindings;
        const noModifierPressed =
            !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey;
        const isWheelBindingRequested = (binding: Keybinding | null): boolean => {
            // 未提供绑定的动作 = 未请求；none-binding 表示"无修饰键滚轮"。
            if (binding == null) return false;
            if (isNoneBinding(binding)) return noModifierPressed;
            return isModifierActive(binding, event);
        };

        const scrollbarZone = scrollbarZoneAt(event.clientX, event.clientY, rect);
        const scrollbarZoomRequested =
            scrollbarZone != null &&
            kb.scrollbarZoom != null &&
            !isNoneBinding(kb.scrollbarZoom) &&
            isModifierActive(kb.scrollbarZoom, event);

        const horizontalScrollRequested =
            scrollbarZone === "horizontal" && !scrollbarZoomRequested
                ? true
                : scrollbarZone == null && isWheelBindingRequested(kb.scrollHorizontal);
        const verticalScrollRequested =
            scrollbarZone === "vertical" && !scrollbarZoomRequested
                ? true
                : scrollbarZone == null && isWheelBindingRequested(kb.scrollVertical);
        const horizontalZoomRequested =
            scrollbarZone == null
                ? isWheelBindingRequested(kb.horizontalZoom)
                : scrollbarZone === "horizontal" && scrollbarZoomRequested;
        const verticalZoomRequested =
            scrollbarZone == null
                ? isWheelBindingRequested(kb.verticalZoom)
                : scrollbarZone === "vertical" && scrollbarZoomRequested;

        const action = getTimelineWheelAction({
            deltaX: event.deltaX,
            deltaY: event.deltaY,
            horizontalScrollRequested,
            verticalScrollRequested,
            verticalZoomRequested,
            horizontalZoomRequested,
        });

        const ctx = { lineHeightPx: WHEEL_LINE_HEIGHT_PX, pageHeightPx: Math.max(1, rect.height) };
        const deltaY = normalizeWheelDelta(event.deltaY, event.deltaMode, ctx);
        const deltaX = normalizeWheelDelta(event.deltaX, event.deltaMode, ctx);
        const view = scroll.get();

        if (action === "free-scroll") {
            event.preventDefault();
            scroll.setScrollLeft(view.scrollLeft + deltaX);
            scroll.setScrollTop(view.scrollTop + deltaY);
            return;
        }

        if (action === "horizontal-scroll") {
            event.preventDefault();
            // 触摸板横向双指用 deltaX；鼠标滚轮只有 deltaY，回退到它。
            const horizontalDelta = Math.abs(event.deltaX) > 0.5 ? deltaX : deltaY;
            scroll.setScrollLeft(view.scrollLeft + horizontalDelta);
            return;
        }

        if (action === "vertical-scroll") {
            event.preventDefault();
            scroll.setScrollTop(view.scrollTop + deltaY);
            return;
        }

        if (action === "native") {
            // 内核没有原生滚动容器，"native" 等价于双轴自由滚动。
            event.preventDefault();
            scroll.setScrollLeft(view.scrollLeft + deltaX);
            scroll.setScrollTop(view.scrollTop + deltaY);
            return;
        }

        event.preventDefault();
        // 缩放方向：**不能**用 `deltaY < 0 ? 1.1 : 0.9`。该写法把 `deltaY = 0`
        // （纯横向手势 / 纵向噪声归零）判成缩小，且对 precision touchpad 的
        // 变号小幅增量逐事件翻转方向 —— 两者都表现为"ctrl+滚轮剧烈抖动"（Windows
        // 实测行高在同一位置 88 → 80 → 88 → 80 往复）。改走带死区的累积判定：
        // 小幅对称噪声完全不触发，真实滚轮一格恰好一步。
        const zoomStep = resolveWheelZoomStep({
            accumulator: wheelZoomAccumulator,
            // 用**归一化后**的增量：deltaMode=1/2 的浏览器（Firefox）原始值量纲不同，
            // 直接与死区比较会让同一物理手势在不同浏览器下触发次数不同。
            deltaX,
            deltaY,
        });
        wheelZoomAccumulator.pending = zoomStep.accumulator.pending;
        if (zoomStep.direction === 0) return;
        const factor = zoomStep.direction < 0 ? WHEEL_ZOOM_IN_FACTOR : WHEEL_ZOOM_OUT_FACTOR;

        if (action === "vertical-zoom") {
            const pointerY = clampNumber(event.clientY - rect.top, 0, Math.max(1, rect.height));
            // 解析成一条**请求**（目标行高 + 锚点不变式），纯计算见 `verticalZoomRequest`。
            //
            // 【为什么不在内核侧立即生效——这是"竖直缩放抽动"的架构根因】
            // 行高的真值源在 React（左侧轨道头、波形行几何、标尺派生量都按它布局）。
            // 内核先行改行高时，镜像要等下一次提交才落地，于是必然存在一帧"内核已是
            // 新行高、而 React 侧还是旧行高"的窗口；更糟的是几何的脏判据若与几何的
            // 构建来源不同源，那一帧还会**按旧行高绘制**（见 `sceneRebuildPolicy`）。
            // 水平缩放早就按同一理由改成请求式（见 `applyHorizontalWheelZoom`：标尺是
            // DOM、用 React 的 pxPerSec 布局，不同帧切缩放就会抽动），轨道头路径同理
            // （`TrackList` 的 `pendingVerticalZoomRef` + 行高落地后的 layout effect）。
            // 这里收编到同一条契约：**内核只提出请求，React 落地，落地的那次提交里
            // 由 `applyPendingVerticalZoom` 原子应用行高与锚点位置**。
            const request = resolveVerticalZoomStep({
                factor,
                kernelRowHeight: Math.max(1, view.rowHeight),
                scrollTop: view.scrollTop,
                pointerY,
                // 累积基准：未落地的请求优先（连续滚轮不丢中间步进，同 `pendingZoom`）。
                baseRowHeight: state.pendingVerticalZoom?.rowHeight ?? Math.max(1, view.rowHeight),
                minRowHeight: MIN_ROW_HEIGHT,
                maxRowHeight: MAX_ROW_HEIGHT,
            });
            if (request === null) return;

            if (onRowHeightChange !== undefined) {
                state.pendingVerticalZoom = request;
                // 只把**行高**交给 React；位置等行高落地时按不变式反算（见上）。
                onRowHeightChange(request.rowHeight);
                return;
            }

            // 兜底：没有 React 落地通道（老调用方 / 未接线宿主）。退回"内核立即生效
            // + 在途窗口"，与 `applyHorizontalWheelZoom` 的兜底分支同一形状，功能不缺失。
            state.verticalZoomInFlight = createVerticalZoomFlight(
                request.rowHeight,
                performance.now(),
            );
            scroll.setRowHeightAndScrollTop(
                request.rowHeight,
                resolveVerticalZoomScrollTop(request, request.rowHeight),
            );
            return;
        }

        applyHorizontalWheelZoom(factor, event.clientX - rect.left);
    }

    /**
     * 按滚轮因子做**水平缩放**（锚点、上下限、`pendingZoom` 累计基准都在这里）。
     *
     * 【为什么单独成函数】除了画布滚轮，**标尺**上的滚轮也要走同一条路径（标尺是
     * 内核容器之外的 DOM 条，见 `TimeRuler.onRulerWheel`）。把它抽出来，面板只调用
     * 一个入口，缩放口径不会分叉。
     *
     * @param factor 缩放因子（>1 放大、<1 缩小）。
     * @param anchorScreenX 锚点相对容器左缘的视口 x（标尺与容器同一水平坐标系）。
     */
    function applyHorizontalWheelZoom(factor: number, anchorScreenX: number): void {
        const d = data();
        const totalSec = Math.max(0, d.projectSec);
        const minPxPerSec = resolveTimelineMinPxPerSec({
            baseMinPxPerSec: MIN_PX_PER_SEC,
            projectSec: totalSec,
            viewportWidthPx: state.viewportWidthPx,
        });
        // 累计基准：如果有尚未被 React 落地的缩放请求，就从**它**继续算下一步
        // （否则连续滚轮每一步都从内核的旧缩放重算，中间步进会被丢掉）。
        if (
            state.pendingZoom !== null &&
            Math.abs(scroll.get().pxPerSec - state.pendingZoom.pxPerSec) < 1e-9
        ) {
            // React 已把上一次请求落地 → 待定基准完成使命。
            state.pendingZoom = null;
        }
        const base = scroll.get();
        const zoomBase = state.pendingZoom ?? {
            pxPerSec: base.pxPerSec,
            scrollLeft: base.scrollLeft,
        };
        const zoom = resolveHorizontalWheelZoom({
            factor,
            basePxPerSec: zoomBase.pxPerSec,
            baseScrollLeft: zoomBase.scrollLeft,
            totalSec,
            viewportWidth: state.viewportWidthPx,
            playheadZoomEnabled: d.playheadZoomEnabled,
            // 与 syncDom / draw 同一实时读取口径：镜像会滞后一次提交，用它当
            // 缩放锚点会让"以播放头为锚"的缩放在播放时锚在旧位置上。
            playheadSec: h.readPlayheadSec(),
            anchorScreenX,
            minPxPerSec,
            maxPxPerSec: MAX_PX_PER_SEC,
        });
        if (zoom === null) return;
        // 缩放**不在内核侧立即生效**：标尺是 DOM、由 React 用 `pxPerSec` 布局，而
        // 轨道区归内核；两者若不同帧切缩放，缩放过程中就会整整差一个滚轮步
        // （约 10% 缩放，视口宽 1000px 时末端差上百像素）——即用户报告的
        // 「标尺抽动 / 网格与标尺没对齐」。
        //
        // 旧实现天然一致（缩放只有 React state 一个真值源，画布也在 React 提交后
        // 才画）。这里照旧：把**目标**交给 React，由它在同一次提交的 layout effect 里
        // 应用到内核——于是 DOM 重排与内核缩放落在同一帧的绘制里，任何一层都不会
        // 领先或落后另一层。
        //
        // 累计基准取 `pendingZoom`：React 落地之前连续滚轮时，若仍以内核（旧缩放）为
        // 基准，每一步都会从同一个起点重算而丢掉中间步进。
        const target = { pxPerSec: zoom.nextPxPerSec, scrollLeft: zoom.nextScrollLeft };
        state.pendingZoom = target;
        if (onZoomRequest === undefined) {
            // 没有 React 落地通道（老调用方）：退回内核立即生效，功能不缺失。
            const appliedPxPerSec = scroll.setZoom(target.pxPerSec, anchorScreenX);
            scroll.setScrollLeft(target.scrollLeft);
            onZoomChange?.(appliedPxPerSec);
            return;
        }
        onZoomRequest(target);
    }

    // ── 拖拽边缘自动滚屏 ─────────────────────────────────────────────

    /**
     * 停止拖拽边缘自动滚屏（幂等）。
     *
     * 手势结束 / 取消 / 卸载都必须调用：不停会让视口在手势结束后继续滑动。
     */
    function stopDragAutoScroll(): void {
        if (state.dragAutoScrollFrame !== null) {
            cancelAnimationFrame(state.dragAutoScrollFrame);
            state.dragAutoScrollFrame = null;
        }
        state.dragAutoScrollLastTs = 0;
        state.dragAutoScrollEvent = null;
    }

    /**
     * 推进一帧自动滚屏。
     *
     * 流程：手势已结束 → 停止 → 否则按指针位置与容器边界算本帧步长 →
     * 有位移则 `scroll.setScrollLeft`（钳制在 ScrollKernel 内）→ 用同一指针位置
     * 重放预览（让被拖对象跟上新内容坐标）→ 继续调度下一帧。
     *
     * 特殊说明：**只推进水平轴**。竖直方向的拖拽换轨由命中逻辑处理（拖到别的行），
     * 与"想移动到更远的时间位置"不是同一意图；同时滚两轴会让跨轨拖拽变得难以控制。
     */
    function tickDragAutoScroll(): void {
        state.dragAutoScrollFrame = null;
        const axes = dragAutoScrollAxesForGesture(state.gesture.kind);
        if (!axes.x && !axes.y) {
            stopDragAutoScroll();
            return;
        }
        const now = performance.now();
        const frameMs =
            state.dragAutoScrollLastTs > 0 ? now - state.dragAutoScrollLastTs : 1000 / 60;
        state.dragAutoScrollLastTs = now;
        const event = state.dragAutoScrollEvent;
        if (event === null) {
            stopDragAutoScroll();
            return;
        }
        const rect = container.getBoundingClientRect();
        const { dx, dy } = resolveDragEdgeScroll2D({
            clientX: event.clientX,
            clientY: event.clientY,
            leftPx: rect.left,
            rightPx: rect.right,
            topPx: rect.top,
            bottomPx: rect.bottom,
            frameMs,
        });
        let moved = false;
        const view = scroll.get();
        if (axes.x && Math.abs(dx) > 0.01) {
            scroll.setScrollLeft(view.scrollLeft + dx);
            moved = true;
        }
        if (axes.y && Math.abs(dy) > 0.01 && scroll.maxScrollTop() > 0) {
            scroll.setScrollTop(view.scrollTop + dy);
            moved = true;
        }
        if (moved) h.replayGesturePreviewAtLastPointer();
        state.dragAutoScrollFrame = requestAnimationFrame(tickDragAutoScroll);
    }

    /**
     * 记录指针位置并确保自动滚屏循环在跑（拖拽手势期间每次 pointermove 调用）。
     *
     * @param event 指针事件。
     */
    function noteDragAutoScrollPointer(event: PointerEvent): void {
        // 先无条件记录：滚轮改变视口后要按"最后一次指针位置"重放预览（见
        // `replayGesturePreviewAtLastPointer`），因此**每个**手势都需要它，
        // 而不只是需要自动滚屏的那些。
        state.dragAutoScrollEvent = event;
        const axes = dragAutoScrollAxesForGesture(state.gesture.kind);
        if (!axes.x && !axes.y) return;
        if (state.dragAutoScrollFrame !== null) return;
        state.dragAutoScrollLastTs = 0;
        state.dragAutoScrollFrame = requestAnimationFrame(tickDragAutoScroll);
    }

    // ── 输入：中键平移 ───────────────────────────────────────────────
    // 与旧实现一致：仅鼠标中键（pointerType === "mouse"）、按下期间抓取指针，
    // 位移按 1:1 反向映射到滚动位置（抓取内容而不是"推视口"的手感）。

    /** 中键平移的按下处理（抓取式：记录起点与当时的滚动位置）。 */
    function startMiddlePan(event: PointerEvent): void {
        event.preventDefault();
        const view = scroll.get();
        state.panPointerId = event.pointerId;
        state.panStartX = event.clientX;
        state.panStartY = event.clientY;
        state.panStartScrollLeft = view.scrollLeft;
        state.panStartScrollTop = view.scrollTop;
        document.body.style.cursor = "grabbing";
        document.body.style.userSelect = "none";
        try {
            container.setPointerCapture(event.pointerId);
        } catch {
            // 指针捕获失败不影响手势（window 上的 move 监听仍会收到事件）。
        }
    }

    function onPanPointerMove(event: PointerEvent): void {
        if (state.panPointerId === null || event.pointerId !== state.panPointerId) return;
        scroll.setScrollLeft(state.panStartScrollLeft - (event.clientX - state.panStartX));
        scroll.setScrollTop(state.panStartScrollTop - (event.clientY - state.panStartY));
    }

    function endPan(event?: PointerEvent): void {
        if (state.panPointerId === null) return;
        if (event !== undefined && event.pointerId !== state.panPointerId) return;
        try {
            container.releasePointerCapture(state.panPointerId);
        } catch {
            // 已释放 / 未捕获：忽略。
        }
        state.panPointerId = null;
        document.body.style.cursor = "";
        document.body.style.userSelect = "";
    }

    // ── 输入：滚动条拖拽 ─────────────────────────────────────────────

    /** 造一个 thumb 拖拽的按下处理器。 */
    function makeThumbPointerDown(axis: "x" | "y"): (event: PointerEvent) => void {
        return (event: PointerEvent) => {
            // 数位笔 / 触摸不拖 thumb：8px 窄命中 + 无按钮校验，悬停划过或
            // 起笔误触即劫持滚动；滚动保留给鼠标 / 滚轮 / 触控板。
            if (isStylusLike(event)) return;
            event.preventDefault();
            event.stopPropagation();
            state.dragAxis = axis;
            state.dragPointerId = event.pointerId;
            state.dragStartPointer = axis === "x" ? event.clientX : event.clientY;
            state.dragStartScroll = axis === "x" ? scroll.get().scrollLeft : scroll.get().scrollTop;
            (event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId);
        };
    }

    /** 把拖拽位移换算为滚动位置增量并提交。 */
    function applyThumbDrag(pointerDeltaPx: number): void {
        if (state.dragAxis === "x") {
            const geometry = computeScrollbar({
                contentSizePx: scrollbarContentSizePx(
                    scroll.maxScrollLeft(),
                    state.viewportWidthPx,
                ),
                viewportSizePx: state.viewportWidthPx,
                scrollPx: state.dragStartScroll,
                maxScrollPx: scroll.maxScrollLeft(),
            });
            scroll.setScrollLeft(
                state.dragStartScroll +
                    scrollDeltaFromThumbDrag(pointerDeltaPx, geometry, scroll.maxScrollLeft()),
            );
            return;
        }
        const geometry = computeScrollbar({
            contentSizePx: verticalContentSizePx(),
            viewportSizePx: state.viewportHeightPx,
            scrollPx: state.dragStartScroll,
            maxScrollPx: scroll.maxScrollTop(),
        });
        scroll.setScrollTop(
            state.dragStartScroll +
                scrollDeltaFromThumbDrag(pointerDeltaPx, geometry, scroll.maxScrollTop()),
        );
    }

    function onPointerMove(event: PointerEvent): void {
        if (state.dragAxis === null || event.pointerId !== state.dragPointerId) return;
        applyThumbDrag(
            (state.dragAxis === "x" ? event.clientX : event.clientY) - state.dragStartPointer,
        );
    }

    function endThumbDrag(): void {
        state.dragAxis = null;
        state.dragPointerId = null;
    }

    function onPointerUp(event: PointerEvent): void {
        // 只收起手的那枚指针：另一根手指 / 另一支笔的 pointercancel 不能把
        // 正在拖滚动条的这本手势半路取消（与 pointerup 同一份判据）。
        if (event.pointerId !== state.dragPointerId) return;
        endThumbDrag();
    }

    /**
     * 造一个「点击轨道翻页」的按下处理器。
     *
     * 语义与原生滚动条一致：点在 thumb **之前** 向该方向翻一页，**之后** 向后翻一页。
     * 翻页量 = 该轴视口尺寸（与键盘 PageUp/PageDown 的 0.9 倍略有不同：浏览器的
     * 轨道翻页按整屏走）。
     *
     * 特殊说明：thumb 的处理器已 `stopPropagation`，所以能到达这里的按下必然不在
     * thumb 上——不需要再查一次 `hitTestScrollbarThumb`（那会引入第二份命中判据）。
     * 目标值可能越界，交给 `ScrollKernel` 钳制（与所有写入路径同一约定）。
     *
     * @param axis 轴别。
     * @returns 事件处理器。
     */
    function makeTrackPointerDown(axis: "x" | "y"): (event: PointerEvent) => void {
        return (event: PointerEvent) => {
            // 数位笔 / 触摸不触发轨道翻页（与 thumb 同一防误触约定）。
            if (isStylusLike(event)) return;
            event.preventDefault();
            event.stopPropagation();
            const track = event.currentTarget as HTMLElement;
            const trackRect = track.getBoundingClientRect();
            const view = scroll.get();
            if (axis === "x") {
                const geometry = computeScrollbar({
                    contentSizePx: scrollbarContentSizePx(
                        scroll.maxScrollLeft(),
                        state.viewportWidthPx,
                    ),
                    viewportSizePx: state.viewportWidthPx,
                    scrollPx: view.scrollLeft,
                    maxScrollPx: scroll.maxScrollLeft(),
                });
                const target = scrollTargetFromTrackClick(
                    event.clientX - trackRect.left,
                    geometry,
                    view.scrollLeft,
                    state.viewportWidthPx,
                );
                if (target !== null) scroll.setScrollLeft(target);
                return;
            }
            const geometry = computeScrollbar({
                contentSizePx: verticalContentSizePx(),
                viewportSizePx: state.viewportHeightPx,
                scrollPx: view.scrollTop,
                maxScrollPx: scroll.maxScrollTop(),
            });
            const target = scrollTargetFromTrackClick(
                event.clientY - trackRect.top,
                geometry,
                view.scrollTop,
                state.viewportHeightPx,
            );
            if (target !== null) scroll.setScrollTop(target);
        };
    }

    return {
        hasNewTrackSentinelPreview,
        verticalContentSizePx,
        updateScrollbars,
        mirrorTrackListScrollTop,
        settleVerticalZoom,
        scrollbarZoneAt,
        onWheel,
        applyHorizontalWheelZoom,
        stopDragAutoScroll,
        tickDragAutoScroll,
        noteDragAutoScrollPointer,
        startMiddlePan,
        onPanPointerMove,
        endPan,
        makeThumbPointerDown,
        applyThumbDrag,
        onPointerMove,
        endThumbDrag,
        onPointerUp,
        makeTrackPointerDown,
    };
}
