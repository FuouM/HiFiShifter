/**
 * Timeline render kernel · imperative host: WebGL2 + ScrollKernel + rAF loop, pure TS (no React).
 * Rule: `invalidateScene()` rebuilds all GPU geometry; the playhead must only use `invalidatePlayhead()`.
 * Design notes: docs/frontend/components/layout/timeline/kernel/host/timelineKernelHost.md
 */

import { PANEL_REATTACHED_EVENT } from "../../../../dock/useDockSlot";
import { createElementValueWriter } from "./timelineDomWriteGuards";
import type { TimelineAxis } from "../../../renderKernel/timelineAxis";
import { createPlayheadElementWriter } from "../../../renderKernel/playheadElements";
import { subscribeDevicePixelRatio } from "../../../../../hooks/useDevicePixelRatio";
import { resolveTimelineMinPxPerSec } from "../../runtime/timelineZoomBounds";
import {
    DEFAULT_PX_PER_SEC,
    DEFAULT_ROW_HEIGHT,
    MAX_PX_PER_SEC,
    MIN_PX_PER_SEC,
    TRACK_ADD_ROW_HEIGHT,
} from "../../constants";
import { createGlCanvas } from "../../../renderKernel/gl/glContext";
import { createSdfBoxProgram } from "../../../renderKernel/gl/sdfBoxProgram";
import { createWheelZoomAccumulator, type WheelZoomAccumulator } from "../input/wheelZoomIntent";
import { createRenderLoop } from "../../../renderKernel/renderLoop";
import { createClipInstanceBuilder } from "../scene/clipInstances";
import { createScrollKernel } from "../../../renderKernel/scrollKernel";

import { clampNumber } from "./hostShared";
import type { TimelineKernelHost, TimelineKernelHostArgs } from "./hostTypes";
import { createTimelineHostState } from "./hostState";
import type { TimelineHostContext } from "./hostContext";
import { createSceneOps } from "./scene";
import { createHitIndexOps } from "./hitIndex";
import { createScrollZoomOps } from "./scrollZoom";
import { createFrameOps } from "./frame";
import { createInputOps } from "./input";
import { createTimelineKernelHostHandle } from "./hostApi";
import { createBoxSelectGestureOps } from "./gestures/boxSelect";
import { createCrossfadeGripGestureOps } from "./gestures/crossfade";
import { createFadeGestureOps } from "./gestures/fade";
import { createGainGestureOps } from "./gestures/gain";
import { createMoveGestureOps } from "./gestures/move";
import { createGesturePointerOps } from "./gestures/pointer";
import { createPressGestureOps } from "./gestures/press";
import { createSnapOffsetGestureOps } from "./gestures/snapOffset";
import { createTrimGestureOps } from "./gestures/trim";

export type {
    KernelDragModifiers,
    TimelineKernelData,
    TimelineKernelDomSync,
    TimelineKernelHost,
    TimelineKernelHostArgs,
} from "./hostTypes";
export type { TimelineKernelInteractions } from "./hostInteractions";

/**
 * 创建内核宿主。
 *
 * 流程：
 * 1. 建 GL 上下文与 program（失败抛错，由 React 外壳展示回退提示）；
 * 2. 建滚动内核（内容尺寸 / 轨道数 / 视口高从数据镜像与尺寸现读）；
 * 3. 建渲染循环并订阅滚动变更；
 * 4. 绑定输入（wheel / 滚动条 / 键盘 / 尺寸变化）；
 * 5. 首次标脏。
 *
 * @param args 宿主参数。
 * @returns 宿主句柄；调用方须在卸载时 `dispose()`。
 */
export function createTimelineKernelHost(args: TimelineKernelHostArgs): TimelineKernelHost {
    const {
        container,
        canvas,
        hScrollbarThumb,
        vScrollbarThumb,
        hScrollbarTrack,
        vScrollbarTrack,
        data,
        sync,
    } = args;
    const {
        onRowHeightChange,
        onZoomChange,
        onZoomRequest,
        onVisibleRowsChange,
        onScrollLeftCommit,
        onScrollLeftFrame,
        onViewportWidthChange,
        onViewportSizeChange,
        interactions,
    } = args;

    const glCanvas = createGlCanvas(canvas);
    if (!glCanvas) throw new Error("WebGL2 unavailable");
    const gl = glCanvas.gl;

    const readDpr = () => window.devicePixelRatio || 1;
    const clipBuilder = createClipInstanceBuilder();

    // ── 细节层（Canvas2D 覆盖层）─────────────────────────────────────
    // clip 细节（增益旋钮 / 徽标 / 名称与数值标签 / 淡变曲线 / 吸附三角）是逐 clip
    // 的路径与文字绘制：放 GL 需要自建字形图集与曲线三角化，收益与风险不成比例。
    // 这里保留既有 Canvas2D 渲染器（`drawTimelineCanvas`，传空 GL sink 即只画细节），
    // 并把它放在「内容坐标 + 窗口平移」的画布上——滚动在窗口余量内**只更新画布
    // 位置、不重绘**，与 GL 层共用同一套「滚动零重绘」策略。
    const detailCanvas = document.createElement("canvas");
    // Purely visual detail layer (clip labels, fades, badges); TimelineA11yLayer carries the
    // semantics.
    detailCanvas.setAttribute("aria-hidden", "true");
    detailCanvas.style.position = "absolute";
    detailCanvas.style.left = "0px";
    detailCanvas.style.top = "0px";
    detailCanvas.style.pointerEvents = "none";
    // 层序：GL 块面（画布 0）→ 波形（独立画布，由 React 挂载）→ 细节（2）→ 播放头（20）。
    detailCanvas.style.zIndex = "2";
    container.appendChild(detailCanvas);
    const detailCtx = detailCanvas.getContext("2d");

    // ── Clip header 内容层（视口坐标）────────────────────────────────
    //
    // 【为什么单开一层】header 的控件 / 名称 / 标签要随**视点**走：clip 左缘滚出
    // 画面后内容锚定在可见左缘（sticky），可用宽度也改成可见部分的宽度。锚点是
    // `scrollLeft` 的函数，细节层（内容坐标 + 窗口平移、滚动零重绘）做不了这件事，
    // 因此 header 内容单独一层、视口大小，每帧按当前视口重画。
    // 层序与细节层同为 z=2，但 DOM 在后 → 压在细节层之上；snap 高亮等 z-3 层
    // 仍在它之上（与细节层既有的相对次序一致）。
    const headerCanvas = document.createElement("canvas");
    headerCanvas.setAttribute("aria-hidden", "true");
    headerCanvas.style.position = "absolute";
    headerCanvas.style.left = "0px";
    headerCanvas.style.top = "0px";
    headerCanvas.style.pointerEvents = "none";
    headerCanvas.style.zIndex = "2";
    container.appendChild(headerCanvas);
    const headerCtx = headerCanvas.getContext("2d");

    // ── 框选矩形（DOM 虚线框）──────────────────────────────────────
    // 用 DOM 而不是 canvas 绘制：虚线框是瞬态 chrome，DOM 的 border-dashed 与主题
    // 变量天然一致；它只在拖拽期间可见，且位置每帧只写 4 个属性。
    const boxSelectEl = document.createElement("div");
    boxSelectEl.className = "hs-marquee-box";
    boxSelectEl.style.display = "none";
    boxSelectEl.dataset.mode = "normal";
    const boxSelectBadge = document.createElement("div");
    boxSelectBadge.className = "hs-marquee-box__badge";
    boxSelectEl.appendChild(boxSelectBadge);
    container.appendChild(boxSelectEl);

    // ── 淡变浮标：把内核容器本身注册为 AppTooltip 的载体 ──────────────
    //
    // 【为什么用容器而不是新建锚点元素】AppTooltipProvider 按**指针下的 DOM 元素**
    // 维护浮标（`closest("[data-tooltip], [data-hs-rich-tooltip]")` + 元素→内容的
    // 注册表）。内核的淡变控件是自绘的、没有对应 DOM，若新建一个跟随指针的 1px
    // 锚点，它必须 `pointer-events: auto` 才能成为事件目标——那会**吞掉所有指针
    // 事件**（淡变拖拽、拖拽移动全部失效）。
    //
    // 容器本身已经是事件目标（内核的全部指针事件都落在它上面），因此让它同时充当
    // 浮标载体：面板按命中结果把内容发布到容器上，指针不在淡变控件上时发布 `null`
    // （空内容 → AppTooltip 不显示）。这样浮标的显示 / 钉住 / 随指针跟随 / 菜单
    // 打开时收起等语义**整体复用**，而不是在内核里再写一套。
    //
    // 特殊说明：标记必须在**创建时**就写好，不能等首次发布内容时才由
    // `publishFadeRichTooltip` 补上。AppTooltip 先按 `closest("[data-tooltip],
    // [data-hs-rich-tooltip]")` 解析"指针下的元素"，再查注册表——若首次悬停时
    // 标记还不存在，`currentElement` 会是 null，随后的内容注册因"元素不等于当前
    // 元素"而不刷新浮标，于是**第一次悬停永远不显示**（移开再回来才正常）。
    //
    // `data-tooltip` 置空串即可：空文案本身不显示（`isRenderable("")` 为 false），
    // 但让元素可被 `closest` 命中，也让 AppTooltip 的"按下钉住"（`onPointerDown`
    // 只查 `data-tooltip`）对淡变拖拽生效——与旧实现发 `data-tooltip` 的语义一致。
    container.setAttribute("data-tooltip", "");
    container.setAttribute("data-hs-fade-tooltip-anchor", "1");

    // 尺寸镜像：由 ResizeObserver 维护，供滚动内核与光栅化读取（O(1)，不触发布局）。
    //
    // 【唯一量测来源】一律用 `getBoundingClientRect()`（分数，信息量最大），与下方
    // ResizeObserver 的 `contentRect` 同口径。旧实现此处用 `clientWidth`（整数）、
    // 回调用 `contentRect`（分数），同一个容器量出两个数：GL 画布与波形层据此算出的
    // 物理尺寸可能相差一个设备像素，叠加后互相错位。
    //
    // 宿主的全部可变状态（原闭包 `let` 变量）集中在 `state`，见 `hostState.ts`。
    const state = createTimelineHostState({
        sdfBox: createSdfBoxProgram(gl),
        viewportWidthPx: Math.max(1, container.getBoundingClientRect().width),
        viewportHeightPx: Math.max(1, container.getBoundingClientRect().height),
        darkMode: data().darkMode,
    });

    const scroll = createScrollKernel({
        // 初始缩放取 React 侧恢复的持久化值（旧实现从 localStorage 恢复，
        // 内核直接用固定值会让用户每次启动都回到默认缩放）。
        pxPerSec:
            clampNumber(data().initialPxPerSec, MIN_PX_PER_SEC, MAX_PX_PER_SEC) ||
            DEFAULT_PX_PER_SEC,
        // 行高与左侧轨道头同源（data().rowHeight），否则左右两列行错位。
        rowHeight: Math.max(1, data().rowHeight || DEFAULT_ROW_HEIGHT),
        projectSec: () => Math.max(0, data().projectSec),
        trackCount: () => data().tracks.length,
        // 竖直内容高度 = 轨道行高之和 + 轨道列表底部的「添加轨道」行
        //                + 拖到下方新建轨道时的**幽灵行**。
        //
        // 【为什么必须加「添加轨道」行】左侧轨道头按 `contentHeight`（= 行高之和 +
        // 该行）滚动，而内核原先只算行高之和 → 竖直上限比轨道头少 32px。滚到底后
        // **轨道头还能继续滚、时间轴已停住**，两侧行错位；用户拖拽末段会感觉
        // 「卡住 / 吸附」。旧实现的原生滚动容器内容层用的就是含该行的
        // `contentHeight`，两者必须同源。
        //
        // 【为什么还要加幽灵行】旧实现的 `dropExtraRows` 会把「新建轨道」预览行
        // 也算进内容高，因此拖到轨道区下方时能滚到幽灵行完整可见。内核原先固定
        // 只加 32px → 幽灵行的下沿有约一整行高度够不到。
        extraContentHeightPx: () =>
            TRACK_ADD_ROW_HEIGHT +
            (h.hasNewTrackSentinelPreview()
                ? Math.max(1, data().rowHeight || DEFAULT_ROW_HEIGHT)
                : 0),
        viewportHeightPx: () => state.viewportHeightPx,
        // 下限必须与滚轮缩放解析（resolveHorizontalWheelZoom 的 minPxPerSec）
        // **同源且动态**：工程短于视口时解析会允许缩到 0.5，若内核仍按固定常量
        // 钳制，就会出现「标尺能缩得更小而网格缩不动」。
        minPxPerSec: () =>
            resolveTimelineMinPxPerSec({
                baseMinPxPerSec: MIN_PX_PER_SEC,
                projectSec: data().projectSec,
                viewportWidthPx: state.viewportWidthPx,
            }),
        maxPxPerSec: MAX_PX_PER_SEC,
    });

    // ── 外部 DOM 同步（标尺 / 轨道头 / 播放头）─────────────────────────
    // 全部在 rAF 内命令式写入并做去重：一次样式写入的成本与内容规模无关，
    // 但重复写同一个值会白白触发样式重算，因此只在跨过阈值时写。
    // 去重键必须含**元素身份**——这些目标可能被 React 重建（面板停靠重排），
    // 只用值会漏掉"新元素没收到过写入"（见 `createElementValueWriter`）。
    /**
     * 播放头元素（轨道区竖线 / 标尺竖线 / 标尺倒三角）的写入器。
     *
     * 【为什么不是 `lastPlayheadViewportX`】去重键必须是「元素身份 + 位置」：只用位置
     * 会漏掉"元素在播放头静止时被重建"（停靠重排搬动 DOM），新元素停在静态位置不动。
     * 且三个元素各占槽位 —— 一个被去重跳过不会牵连另一个。详见
     * `createPlayheadElementWriter`。
     */
    const playheadWriter = createPlayheadElementWriter();
    /**
     * 四个内容层（吸附高亮 / copy ghost / 拖入预览 / 新建轨道幽灵行）的整层变换
     * 写入器。去重键 = 元素身份 + 变换字符串（同时含两轴，天然规避 NaN 初值问题）
     * —— 只用字符串会漏掉"层被 React 重建而滚动值没变"，新层就停在静态位置。
     */
    const layerTransformWriter = createElementValueWriter<string>();
    /**
     * 独立画布图层（波形等）：内核在视口提交后按 order 调用其 paint。
     *
     * 这些图层自带渲染上下文与几何缓存，只需要一个与内核同源的 axis——把它们
     * 并入内核 GL 上下文等于重写其几何与峰值管线，收益与风险都不成比例。
     */
    const viewportLayers: Array<{
        name: string;
        paint: (axis: TimelineAxis) => void;
        order: number;
    }> = [];

    // `draw` lives in the frame module; the loop never draws before `h` is assembled
    // (`start()` only arms it, the first frame is scheduled by `invalidate()` below).
    const loop = createRenderLoop({ draw: () => h.draw() });
    loop.start();
    // ── 上下文恢复：重建 GL program ─────────────────────────────────
    //
    // 【为什么只 invalidateFull 不够】`webglcontextrestored` 之后规范规定
    // context 等同新建 —— program / VAO / buffer 全部失效，本宿主此前没有注册
    // 恢复回调，连"重绘"都不会发生（画布从此空白，直到卸载重挂）。与
    // WaveformSurface / pianoRoll host 的正确姿势一致：恢复 = dispose 旧
    // program + 重建 + 复位上传标记 + 调度一帧。时间轴宿主只有一层 SDF 块面，
    // 几何数据（`combinedInstances`）在宿主侧持有，重建 program 后走 render
    // 全量重传即可，无需重建场景。
    glCanvas.onRestored(() => {
        state.sdfBox.dispose();
        state.sdfBox = createSdfBoxProgram(gl);
        // 旧缓冲随上下文失效：复位上传标记，下一帧走 render 而不是 repaint
        // （repaint 只更新 uniform，画出的仍是空缓冲）。
        state.sceneUploaded = false;
        // 浏览器不会替我们重新调度一帧。
        loop.invalidate();
    });
    const unsubscribeScroll = scroll.subscribe(() => {
        h.mirrorTrackListScrollTop();
        // 【视口一变就重放拖拽预览】手势的落点是从"视口 + 指针屏幕位置"算出来的；
        // 视口在拖拽期间被改变（滚轮滚动/缩放、键盘滚动、跨面板同步）而指针没动时，
        // 若不重放，被拖对象会停在旧内容坐标上 —— 表现为"对象与光标脱开"，直到用户
        // 再动一下鼠标才归位。放在视口订阅里（而不是各个滚轮分支里）是为了覆盖
        // **所有**改变视口的路径，包括缩放落地这种异步回来的。
        h.replayGesturePreviewAtLastPointer();
        loop.invalidate();
    });

    // ── 输入：wheel（滚动 / 缩放，规则与旧实现同源）──────────────────
    /**
     * 滚轮**缩放**方向的累积状态（跨事件，长生命周期）。
     *
     * 【为什么必须是宿主级状态】方向判定带死区，需要跨事件累积；而 `onWheel`
     * 是逐事件回调，局部变量无法承载它。放在这里（而非模块级单例）是为了让
     * 多个内核实例互不污染。
     *
     * 特殊说明：**只有缩放路径读它**——滚动路径不受死区影响（滚动本身不需要
     * 方向判定，逐事件累加即可），否则会让滚动手感变钝。
     */
    const wheelZoomAccumulator: WheelZoomAccumulator = createWheelZoomAccumulator();

    // ── Host context: state + wiring + every module's operations ───────────────
    // Modules call each other through `h`. The cast is completed by the
    // `Object.assign` calls right below, before any operation can run.
    const h = {
        args,
        container,
        canvas,
        hScrollbarThumb,
        vScrollbarThumb,
        hScrollbarTrack,
        vScrollbarTrack,
        data,
        sync,
        onRowHeightChange,
        onZoomChange,
        onZoomRequest,
        onVisibleRowsChange,
        onScrollLeftCommit,
        onScrollLeftFrame,
        onViewportWidthChange,
        onViewportSizeChange,
        interactions,
        glCanvas,
        gl,
        readDpr,
        clipBuilder,
        detailCanvas,
        detailCtx,
        headerCanvas,
        headerCtx,
        boxSelectEl,
        boxSelectBadge,
        state,
        scroll,
        playheadWriter,
        layerTransformWriter,
        viewportLayers,
        loop,
        wheelZoomAccumulator,
    } as TimelineHostContext;
    Object.assign(
        h,
        createSceneOps(h),
        createHitIndexOps(h),
        createScrollZoomOps(h),
        createFrameOps(h),
        createInputOps(h),
        createPressGestureOps(h),
        createGesturePointerOps(h),
        createMoveGestureOps(h),
        createTrimGestureOps(h),
        createFadeGestureOps(h),
        createCrossfadeGripGestureOps(h),
        createGainGestureOps(h),
        createSnapOffsetGestureOps(h),
        createBoxSelectGestureOps(h),
    );

    container.addEventListener("wheel", h.onWheel, { passive: false });

    // ── 输入：左键手势（选中 / seek）─────────────────────────────────
    // 手势状态机类型见 `gestures/gestureTypes.ts`（状态本身在 `state.gesture`）；
    // 按下 / 分派 / 各手势的起手、预览与收尾见 `gestures/` 下各模块；
    // 容器 / 窗口上的输入处理器见 `input.ts`。
    container.addEventListener("pointerdown", h.onPointerDown);
    container.addEventListener("auxclick", h.onAuxClick);
    container.addEventListener("contextmenu", h.onContextMenu);
    container.addEventListener("pointermove", h.updateHoverCursor);
    container.addEventListener("pointerleave", h.onPointerLeave);
    // 中键平移的监听由 `beginMiddlePan` 自己安装/卸载。
    window.addEventListener("pointermove", h.onGesturePointerMove);
    const onWindowBlurMiddlePan = () => state.middlePanDispose?.();
    window.addEventListener("blur", onWindowBlurMiddlePan);
    window.addEventListener("pointerup", h.onGesturePointerUp);
    window.addEventListener("pointercancel", h.onGesturePointerCancel);
    // 窗口失焦 / 页面隐藏也要中止手势（旧实现 `registerDragAbort` 的等价物）：
    // 在别的窗口松手不会把 pointerup 送回本窗口，手势会永久停在拖拽态。
    window.addEventListener("blur", h.onWindowBlur);
    document.addEventListener("visibilitychange", h.onVisibilityChange);

    const onHDown = h.makeThumbPointerDown("x");
    const onVDown = h.makeThumbPointerDown("y");
    hScrollbarThumb.addEventListener("pointerdown", onHDown);
    vScrollbarThumb.addEventListener("pointerdown", onVDown);
    window.addEventListener("pointermove", h.onPointerMove);
    window.addEventListener("pointerup", h.onPointerUp);
    // pointercancel 与 pointerup 同收尾：数位笔抬笔 / 触摸被打断时若不解除
    // dragAxis，后续**无按键**的指针移动会继续滚动视图（与中键平移、主手势
    // 路径的 cancel 处理同一纪律）。
    window.addEventListener("pointercancel", h.onPointerUp);

    const onHTrackDown = h.makeTrackPointerDown("x");
    const onVTrackDown = h.makeTrackPointerDown("y");
    hScrollbarTrack?.addEventListener("pointerdown", onHTrackDown);
    vScrollbarTrack?.addEventListener("pointerdown", onVTrackDown);

    // ── 输入：键盘滚动（见 `input.ts` 的 `onKeyDown`）──────────────────
    container.addEventListener("keydown", h.onKeyDown);

    // ── 尺寸与 DPR 变化 ──────────────────────────────────────────────
    const resizeObserver = new ResizeObserver((entries) => {
        let widthChanged = false;
        let sizeChanged = false;
        for (const entry of entries) {
            const nextWidth = Math.max(1, entry.contentRect.width);
            const nextHeight = Math.max(1, entry.contentRect.height);
            if (nextWidth !== state.viewportWidthPx) {
                widthChanged = true;
                sizeChanged = true;
            }
            if (nextHeight !== state.viewportHeightPx) sizeChanged = true;
            state.viewportWidthPx = nextWidth;
            state.viewportHeightPx = nextHeight;
        }
        // 宽度变化会改变标尺的刻度窗口（React 侧按它算 ticks）。
        if (widthChanged) onViewportWidthChange?.(state.viewportWidthPx);
        // 完整尺寸广播给各图层（波形 / 吸附高亮等），保证它们与 GL 层同尺寸。
        if (sizeChanged) onViewportSizeChange?.(state.viewportWidthPx, state.viewportHeightPx);
        // 外部边界变化后必须重新钳制（见 ScrollKernel 的约束 1）。
        scroll.reclamp();
        state.sceneDirty = true;
        loop.invalidate();
    });
    resizeObserver.observe(container);
    /*
     * 【为什么还要一个 IntersectionObserver】
     *
     * 非活动的停靠标签页通常保留布局盒（隐藏的是可见性，不是尺寸），于是
     * `ResizeObserver` **不会**触发；而浏览器完全可能在元素不可见期间丢弃画布的
     * backing store。回来时尺寸没变、没人标脏，画布就一直是空白的 —— 直到用户
     * 滚动或缩放才被顺手重绘。这正是"切到时间轴只看到空轨道，动一下才出来"。
     *
     * 交集变化是**独立于尺寸变化**的信号，正好覆盖这一格。它只在真正
     * 不可见→可见时触发，正常滚动/缩放不会让它变红，因此不引入额外重绘。
     */
    const intersectionObserver = new IntersectionObserver(
        (entries) => {
            const entry = entries[entries.length - 1];
            if (!entry) return;
            const visible = entry.isIntersecting && entry.intersectionRatio > 0;
            if (visible && !state.wasVisible) {
                // 刚回到可见：重新量一次尺寸、广播给各图层，并整帧重绘。
                // 【唯一量测来源】与上方初始化、ResizeObserver 同口径
                // （getBoundingClientRect 的分数值）；RO 在 CSS 尺寸未变时不会重发，
                // 这里若用整数的 clientWidth，分数容器会让各图层错一个设备像素。
                state.viewportWidthPx = Math.max(1, container.getBoundingClientRect().width);
                state.viewportHeightPx = Math.max(1, container.getBoundingClientRect().height);
                onViewportWidthChange?.(state.viewportWidthPx);
                onViewportSizeChange?.(state.viewportWidthPx, state.viewportHeightPx);
                scroll.reclamp();
                state.sceneDirty = true;
                loop.invalidate();
            }
            state.wasVisible = visible;
        },
        { threshold: 0 },
    );
    intersectionObserver.observe(container);

    // 面板宿主被停靠层搬回来时整帧重绘（见 `useDockSlot` 的广播注释）。
    const onPanelReattached = () => {
        // 与上方「唯一量测来源」同口径：getBoundingClientRect（见 IntersectionObserver 分支的说明）。
        state.viewportWidthPx = Math.max(1, container.getBoundingClientRect().width);
        state.viewportHeightPx = Math.max(1, container.getBoundingClientRect().height);
        onViewportWidthChange?.(state.viewportWidthPx);
        onViewportSizeChange?.(state.viewportWidthPx, state.viewportHeightPx);
        scroll.reclamp();
        state.sceneDirty = true;
        loop.invalidate();
    };
    window.addEventListener(PANEL_REATTACHED_EVENT, onPanelReattached);
    // 初始回写：ResizeObserver 的首次回调是异步的，而标尺在首帧就需要正确的刻度
    // 窗口（否则首屏标尺只画得出前一段），各图层也需要首帧的尺寸。
    onViewportWidthChange?.(state.viewportWidthPx);
    onViewportSizeChange?.(state.viewportWidthPx, state.viewportHeightPx);

    window.addEventListener("resize", h.onWindowResize);

    // DPR 变化（浏览器缩放 / 换显示器 / 改系统缩放）必须重绘并重新光栅化。
    // `ResizeObserver` **不会**为此触发（它观察 CSS 布局盒，纯 dpr 变化不改 CSS
    // 尺寸），而 GL 画布的物理尺寸、字形图集与网格吸附全部依赖 dpr。没有这条订阅，
    // 换屏后画面会停留在旧 dpr 的 backing store 上直到下一次交互。
    const unsubscribeDpr = subscribeDevicePixelRatio(() => {
        state.sceneDirty = true;
        loop.invalidate();
    });

    // 首次标脏（尺寸与数据就绪后绘制第一帧）。
    loop.invalidate();

    /** 释放全部资源与事件监听。 */
    const dispose = (): void => {
        unsubscribeScroll();
        loop.stop();
        // 卸载时停掉自动滚屏循环：rAF 回调持有容器与 scroll 内核的引用，
        // 不停会在组件卸载后继续滚动并阻止相关对象被回收。
        h.stopDragAutoScroll();
        resizeObserver.disconnect();
        intersectionObserver.disconnect();
        window.removeEventListener(PANEL_REATTACHED_EVENT, onPanelReattached);
        container.removeEventListener("wheel", h.onWheel);
        container.removeEventListener("keydown", h.onKeyDown);
        container.removeEventListener("pointerdown", h.onPointerDown);
        container.removeEventListener("auxclick", h.onAuxClick);
        container.removeEventListener("contextmenu", h.onContextMenu);
        container.removeEventListener("pointermove", h.updateHoverCursor);
        container.removeEventListener("pointerleave", h.onPointerLeave);
        state.marqueeModeDispose?.();
        state.marqueeModeDispose = null;
        boxSelectEl.remove();
        window.removeEventListener("pointermove", h.onGesturePointerMove);
        window.removeEventListener("pointerup", h.onGesturePointerUp);
        window.removeEventListener("pointercancel", h.onGesturePointerCancel);
        window.removeEventListener("blur", h.onWindowBlur);
        window.removeEventListener("blur", onWindowBlurMiddlePan);
        document.removeEventListener("visibilitychange", h.onVisibilityChange);
        hScrollbarThumb.removeEventListener("pointerdown", onHDown);
        vScrollbarThumb.removeEventListener("pointerdown", onVDown);
        hScrollbarTrack?.removeEventListener("pointerdown", onHTrackDown);
        vScrollbarTrack?.removeEventListener("pointerdown", onVTrackDown);
        window.removeEventListener("pointermove", h.onPointerMove);
        window.removeEventListener("pointerup", h.onPointerUp);
        window.removeEventListener("pointercancel", h.onPointerUp);
        state.middlePanDispose?.();
        state.middlePanDispose = null;
        window.removeEventListener("resize", h.onWindowResize);
        unsubscribeDpr();
        detailCanvas.remove();
        headerCanvas.remove();
        // 这两个属性写在**调用方**的容器上（见创建时的 tooltip 锚点说明），
        // 不属于内核自建的 DOM。重挂载（StrictMode / HMR / 面板重建）会复用
        // 同一个容器，残留的空 `data-tooltip` 会让 AppTooltip 的 closest 命中
        // 一个已无内容注册的死锚点。dispose 必须把自己加的标记一并撤掉。
        container.removeAttribute("data-tooltip");
        container.removeAttribute("data-hs-fade-tooltip-anchor");
        state.sdfBox.dispose();
        glCanvas.dispose();
    };

    return createTimelineKernelHostHandle(h, dispose);
}
