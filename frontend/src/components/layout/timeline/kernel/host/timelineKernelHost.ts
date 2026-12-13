/**
 * Timeline render kernel · imperative host: WebGL2 + ScrollKernel + rAF loop, pure TS (no React).
 * Rule: `invalidateScene()` rebuilds all GPU geometry; the playhead must only use `invalidatePlayhead()`.
 * Design notes: docs/frontend/components/layout/timeline/kernel/host/timelineKernelHost.md
 */

import { PANEL_REATTACHED_EVENT } from "../../../../dock/useDockSlot";
import { clipItemGain } from "../../clipGain";
import { createElementValueWriter, shouldWrite } from "./timelineDomWriteGuards";
import { isModifierActive } from "../../../../../features/keybindings/keybindingsSlice";
import { isPrimaryModifierDown } from "../../../../../utils/platform";

import { shouldCommitViewport } from "../../runtime/viewportCommit";
import {
    createTimelineAxis,
    playheadLineLeftPx,
    type TimelineAxis,
    rulerLayerTranslatePx,
} from "../../../renderKernel/timelineAxis";
import { createPlayheadElementWriter } from "../../../renderKernel/playheadElements";
import type { ClipHeaderControl } from "../interaction/clipHeaderControls";
import {
    resolveClipHeaderLayout,
    CLIP_HEADER_RATE_BADGE_ANCHOR_WIDTH_PX,
} from "../interaction/clipHeaderLayout";
import { shouldNotifySharedViewport } from "../../runtime/sharedViewportNotify";
import { subscribeDevicePixelRatio } from "../../../../../hooks/useDevicePixelRatio";
import { resolveTimelineMinPxPerSec } from "../../runtime/timelineZoomBounds";
import {
    DEFAULT_PX_PER_SEC,
    DEFAULT_ROW_HEIGHT,
    MAX_PX_PER_SEC,
    MIN_PX_PER_SEC,
    TRACK_ADD_ROW_HEIGHT,
} from "../../constants";
import type { HitTestClip } from "../interaction/hitTest";
import { createGlCanvas } from "../../../renderKernel/gl/glContext";
import { createSdfBoxProgram } from "../../../renderKernel/gl/sdfBoxProgram";
import { resolveVerticalZoomScrollTop } from "../input/verticalZoomRequest";
import { createWheelZoomAccumulator, type WheelZoomAccumulator } from "../input/wheelZoomIntent";
import { pointerSecAt } from "../../runtime/dragAnchor.js";
import { createRenderLoop } from "../../../renderKernel/renderLoop";
import { createClipInstanceBuilder } from "../scene/clipInstances";
import { resolvePlayheadSec, shouldRepaintForPlayhead } from "../scene/playheadInvalidation";
import { createScrollKernel, type TimelineViewportState } from "../../../renderKernel/scrollKernel";
// 竖向键盘翻页与参数编辑器内核**共用**同一份解析（见 onKeyDown 说明）。
import { resolveKeyboardScrollTarget } from "../../../renderKernel/keyboardScroll";
import { isStylusLike } from "../../../../../utils/penInput";

import {
    clampNumber,
    KEYBOARD_STEP_PX,
    readFrameProfiler,
    resolveDomSync,
    SCROLL_COMMIT_STEP_PX,
} from "./hostShared";
import type { TimelineKernelHost, TimelineKernelHostArgs } from "./hostTypes";
import { createTimelineHostState } from "./hostState";
import type { TimelineHostContext } from "./hostContext";
import { createSceneOps } from "./scene";
import { createHitIndexOps, type KernelHit } from "./hitIndex";
import { createScrollZoomOps } from "./scrollZoom";
import { beginBoxSelectGesture, createBoxSelectGestureOps } from "./gestures/boxSelect";
import { createCrossfadeGripGestureOps } from "./gestures/crossfade";
import { dragModifiersOf } from "./gestures/dragModifiers";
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
    detailCanvas.style.position = "absolute";
    detailCanvas.style.left = "0px";
    detailCanvas.style.top = "0px";
    detailCanvas.style.pointerEvents = "none";
    // 层序：GL 块面（画布 0）→ 波形（独立画布，由 React 挂载）→ 细节（2）→ 播放头（20）。
    detailCanvas.style.zIndex = "2";
    container.appendChild(detailCanvas);
    const detailCtx = detailCanvas.getContext("2d");

    // ── 框选矩形（DOM 虚线框）──────────────────────────────────────
    // 用 DOM 而不是 canvas 绘制：虚线框是瞬态 chrome，DOM 的 border-dashed 与主题
    // 变量天然一致；它只在拖拽期间可见，且位置每帧只写 4 个属性。
    const boxSelectEl = document.createElement("div");
    boxSelectEl.style.position = "absolute";
    boxSelectEl.style.pointerEvents = "none";
    boxSelectEl.style.display = "none";
    boxSelectEl.style.zIndex = "15";
    boxSelectEl.style.border = "1px dashed var(--qt-highlight, #3b82f6)";
    boxSelectEl.style.backgroundColor = "rgba(59, 130, 246, 0.12)";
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
            (hasNewTrackSentinelPreview()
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

    /**
     * 读取本帧的播放头位置。
     *
     * 流程：参数里有 `playheadSec` getter 就调用它；取到有限值即采用，否则回退
     * 数据镜像的 `playheadSec`。
     *
     * 【为什么要走 getter 而不是数据镜像】`data().playheadSec` 由面板在
     * **render 期**写入镜像对象，而视觉插值 ref 是在 `useVisualPlayhead` 的
     * effect 里更新的——镜像因此**滞后一次提交**。用滞后值定位播放头会让它
     * 停在上一次的位置（实测：连续两次 seek，镜像恰好差一次）。
     * getter 直连面板的 ref，读到的是当帧真值。
     *
     * 特殊说明：getter 返回非有限值（NaN / Infinity）时也回退镜像——播放头位置会被
     * 直接乘进 `style.transform`，NaN 会让整层失效且不报错。
     * 缺省回退镜像值：宿主在无 getter 的场景（单测 / 未接线）仍要能工作。
     *
     * @returns 当前播放头位置（工程秒）。
     */
    function readPlayheadSec(): number {
        const live = args.playheadSec;
        return resolvePlayheadSec(live !== undefined ? live() : undefined, data().playheadSec);
    }

    /**
     * 把内核视口同步到外部 DOM。
     *
     * 流程：
     * 1. 标尺内容层：`translateX(-scrollLeft)`（标尺刻度以内容坐标布局，靠平移跟随）；
     * 2. 轨道头滚动容器：写 `scrollTop`（与内核纵向滚动一致，保证左右行对齐）；
     * 3. 播放头竖线（轨道区 + 标尺）：`playheadSec × pxPerSec − scrollLeft`，
     *    即**视口坐标**（元素位于视口容器内，不随内容滚动）。
     *
     * 特殊说明：轨道头写入 `scrollTop` 会触发其 scroll 事件，若外部把该事件无条件
     * 回灌内核就会形成"内核 → DOM → 内核"的循环。两侧都按 0.5px 容差短路
     * （见 `setScrollTop` 与调用方），因此循环在第一次写入后即收敛。
     *
     * @param view 当前视口状态。
     */
    function syncDom(view: TimelineViewportState): void {
        if (sync === undefined) return;
        // 本帧一次性解析（getter 现读，见 `TimelineKernelDomSync` 的说明）。
        const dom = resolveDomSync(sync);
        const ruler = dom.rulerContent;
        if (ruler != null) {
            // 平移量吸附到设备像素（见 `rulerLayerTranslatePx`）：层原点的分数部分
            // 会让层内每一条标尺竖线跨在两个物理像素上被抗锯齿，粗细随小数部分变化。
            // `draw()` 传入的 view 已经过 `snapRenderView`，这里用同一助手显式表达
            // 契约，避免以后有人把实参换成未吸附的值。
            const translateX = -rulerLayerTranslatePx(view.scrollLeft, readDpr());
            if (
                ruler !== state.lastRulerTranslateEl ||
                shouldWrite(translateX, state.lastRulerTranslateX)
            ) {
                state.lastRulerTranslateEl = ruler;
                state.lastRulerTranslateX = translateX;
                ruler.style.transform = `translateX(${translateX}px)`;
            }
        }

        const trackList = dom.trackListScroller;
        if (trackList != null) {
            // 竖直缩放在途时**不得**写入（见 `verticalZoomInFlight`）：此刻 DOM 还是
            // 旧行高，写入会被钳制并触发回声反灌。等 `settleVerticalZoom` 补写。
            if (state.verticalZoomInFlight == null) {
                // 容差 0.5px：与调用方的回灌判定同量级，避免「内核 → DOM → 内核」循环。
                // 元素身份参与去重：轨道头容器被 React 重建后 scrollTop 归零，
                // 即使值没变也必须补写一次。
                if (
                    trackList !== state.lastTrackListEl ||
                    shouldWrite(view.scrollTop, state.lastTrackListScrollTop, 0.5)
                ) {
                    trackList.scrollTop = view.scrollTop;
                    // 读回值作回声基准（与 `mirrorTrackListScrollTop` 同一约定）。
                    state.lastTrackListEl = trackList;
                    state.lastTrackListScrollTop = trackList.scrollTop;
                }
            }
        }

        // 吸附高亮内容层：整层平移（内容坐标 → 视口坐标）。
        // 与细节层同一策略——层内元素全用内容坐标布局，滚动只写一次 transform。
        // 去重键 = 元素身份 + 字符串（同时含两轴，天然规避 NaN 初值问题）。
        const snapContent = dom.snapHighlightContent;
        if (snapContent != null) {
            layerTransformWriter(
                "snap",
                snapContent,
                `translate(${-view.scrollLeft}px, ${-view.scrollTop}px)`,
                (target, value) => {
                    target.style.transform = value;
                },
            );
        }

        // Capture 实时录制带：与吸附高亮同一机制（内容坐标 + 整层平移）。
        const captureRange = dom.captureRangeContent;
        if (captureRange != null) {
            layerTransformWriter(
                "capture-range",
                captureRange,
                `translate(${-view.scrollLeft}px, ${-view.scrollTop}px)`,
                (target, value) => {
                    target.style.transform = value;
                },
            );
        }

        // copy ghost 内容层：与吸附高亮同一机制（内容坐标 + 整层平移）。
        const ghostContent = dom.ghostContent;
        if (ghostContent != null) {
            layerTransformWriter(
                "ghost",
                ghostContent,
                `translate(${-view.scrollLeft}px, ${-view.scrollTop}px)`,
                (target, value) => {
                    target.style.transform = value;
                },
            );
        }

        // 拖入预览内容层：同上。
        const dropPreviewContent = dom.dropPreviewContent;
        if (dropPreviewContent != null) {
            layerTransformWriter(
                "drop-preview",
                dropPreviewContent,
                `translate(${-view.scrollLeft}px, ${-view.scrollTop}px)`,
                (target, value) => {
                    target.style.transform = value;
                },
            );
        }

        // 新建轨道幽灵行内容层：同上。
        const newTrackDropContent = dom.newTrackDropContent;
        if (newTrackDropContent != null) {
            layerTransformWriter(
                "new-track-drop",
                newTrackDropContent,
                `translate(${-view.scrollLeft}px, ${-view.scrollTop}px)`,
                (target, value) => {
                    target.style.transform = value;
                },
            );
        }

        // 播放头：两条线**同为视口坐标**，且由同一个函数取左缘。
        //
        // 【为什么不再有"内容坐标 / 视口坐标"之分】标尺播放头曾经位于标尺内容层
        // 内部（靠内容层的 `translateX(-scrollLeft)` 跟随滚动），而轨道区播放头在
        // 内核视口容器里。两者坐标空间不同，就必须各算一遍；而内容层带
        // `will-change: transform` 且平移量是小数，合成层以自己的原点栅格化子元素
        // —— 1 物理像素的竖线因此落在半个设备像素上被抗锯齿，表现为"宽度忽粗忽细、
        // 颜色发淡"，与直接按设备像素绘制的画布线看上去不像同一条线。现在标尺线移
        // 到内容层之外（见 `TimeRuler`），两条线共享 `playheadLineLeftPx` 与同一份
        // 设备像素约定，逐设备像素重合。
        const playheadSec = readPlayheadSec();
        // 三个元素（轨道区竖线 / 标尺竖线 / 标尺倒三角）同帧、同左缘、各占一个槽位。
        // 去重交给写入器（键 = 元素身份 + 位置），这里不再自建 `lastX` 变量。
        const playheadLeft = playheadLineLeftPx(
            createTimelineAxis({
                pxPerSec: view.pxPerSec,
                scrollLeftPx: view.scrollLeft,
                viewportWidthPx: state.viewportWidthPx,
                dpr: readDpr(),
            }),
            playheadSec,
        );
        playheadWriter.writeTranslateX("body", dom.playheadLine, playheadLeft);
        playheadWriter.writeLeft("rulerLine", dom.rulerPlayheadLine, playheadLeft);
        playheadWriter.writeLeft("rulerHead", dom.rulerPlayheadHead, playheadLeft);
    }

    /**
     * 绘制一帧：清屏 → 网格 + clip（一次 draw call）→ 文字。
     *
     * 特殊说明（性能关键）：滚动帧走 `repaint`——实例缓冲已在 GPU 上，只更新
     * `u_viewOrigin` uniform 后重发 draw call，**不上传任何顶点数据**；只有几何
     * 重建后的第一帧才 `render`（上传）。这是"滚动零重绘"的最后一环。
     *
     * 帧耗时经全局帧率探针（`__hfsFrameProfiler`，见 dev/frameProfiler）上报为
     * `kernel-draw` 图层，便于与既有实现同面板对比；探针未启用时只有一次属性查找。
     */
    function draw(): void {
        const profiler = readFrameProfiler();
        const startMs = profiler === undefined ? 0 : performance.now();
        // 【顺序承重】先把 React 镜像的行高同步进内核，**再**取本帧快照。
        // 行高同步会按新行高钳制竖直位置（`scroll.setRowHeight`），因此同步前后是
        // 两个不同的视口；取早了本帧就会出现"几何按新行高、各图层按旧位置"的错配
        // （即用户报告的竖直缩放抽动）。详见 `syncRowHeightFromMirror`。
        syncRowHeightFromMirror();
        // 渲染原点统一吸附到设备像素（见 `snapRenderView`）：GL 原点、各独立图层、
        // 细节层与 DOM 同步全部用**同一个**吸附值，任何两层都不会出现亚像素相位差。
        // `lastDrawnView` 存的也是吸附值——吸附后没变就不重绘（同一设备像素列内的
        // 滚动不产生任何视觉变化，这正是"零重绘"要的效果）。
        //
        // 【为什么判据用未吸附值】几何的记账（`builtScrollLeftPx` / `builtScrollTopPx` /
        // `builtRowHeight`）都取自未吸附的视口真值，余量比较必须同口径——否则每次滚动
        // 都会多出不到 1 设备像素的账差，在余量边界上随机多重建一帧。
        const exactView = scroll.get();
        const view = snapRenderView(exactView);
        const axis = currentRenderAxis();
        const rebuilt = ensureScene(exactView, axis);
        // 诊断（DEV）：本帧的几何是否与视口同源。重建过就不会错配；没重建而内核行高
        // 已变，说明本帧按旧行高绘制（竖直缩放抽动的直接证据）。生产构建整段被裁剪。
        if (import.meta.env.DEV && state.builtRowHeight !== exactView.rowHeight) {
            state.staleGeometryFrameCount += 1;
        }
        const viewChanged = state.lastDrawnView !== view;
        state.lastDrawnView = view;
        // dpr 参与 GL backing store 与网格吸附，变化时必须重新光栅化（见 lastDrawnDpr）。
        const dpr = readDpr();
        const dprChanged = dpr !== state.lastDrawnDpr;
        state.lastDrawnDpr = dpr;

        // GL 只在「视口变化」「几何重建」或「dpr 变化」时提交：播放头移动这类纯
        // DOM 更新不需要重绘 canvas（播放中的每帧成本因此退化为几次样式写入）。
        if (viewChanged || rebuilt || dprChanged) {
            const target = glCanvas!.resize(state.viewportWidthPx, state.viewportHeightPx, dpr);
            glCanvas!.clear();
            if (state.combinedCount > 0) {
                if (state.sceneUploaded) {
                    state.sdfBox.repaint(target, view.scrollLeft, view.scrollTop);
                } else {
                    state.sdfBox.render(
                        state.combinedInstances,
                        state.combinedCount,
                        target,
                        view.scrollLeft,
                        view.scrollTop,
                    );
                    state.sceneUploaded = true;
                }
            }
            // 独立画布图层（波形）：与 GL 同帧提交，避免两层在滚动时分离。
            // 它们内部自行判定重绘 / 复用（波形的平移帧只更新 uniform）。
            for (const layer of viewportLayers) layer.paint(axis);
        }

        updateScrollbars();
        // 细节层与 GL 层同帧平移：两层共用同一个内容坐标窗口，滚动时一起移动。
        positionDetailLayer(view);
        syncDom(view);

        // 水平视口**逐帧**通知：跨面板同步（参数编辑器）必须逐帧，不能挂在
        // 下面那个量化提交上（256px 死区会造成"阶梯感"，见 onScrollLeftFrame）。
        //
        // 去重键 = `{scrollLeft, pxPerSec}` **整对**（判定见 `shouldNotifySharedViewport`）：
        // 共享视口是一对真值，参数编辑器按整对消费。只看位置会漏掉「缩放变了、位置
        // 没变」的步进——缩小时锚点常被钳回原位，参数编辑器因此停在旧缩放。
        if (
            onScrollLeftFrame !== undefined &&
            shouldNotifySharedViewport({
                scrollLeftPx: view.scrollLeft,
                pxPerSec: view.pxPerSec,
                lastScrollLeftPx: state.lastFrameScrollLeft,
                lastPxPerSec: state.lastFramePxPerSec,
            })
        ) {
            state.lastFrameScrollLeft = view.scrollLeft;
            state.lastFramePxPerSec = view.pxPerSec;
            onScrollLeftFrame(view.scrollLeft);
        }

        // 水平滚动量化提交：标尺的**刻度范围**由 React 按 scrollLeft 计算，
        // 只写内容层 transform 会让刻度停留在初始视口（滚动后刻度消失）。
        //
        // 【缩放变化也要提交】刻度窗口是 React 侧 `(pxPerSec, scrollLeft)` 的函数，
        // 而屏幕位置由内核视口决定。若只提交位置，"内核已换缩放、React 还不知道"
        // 的路径就会让窗口按新缩放换算旧像素位置（锚点对应的时间错位，标尺某段失去
        // 刻度与文本）。把 pxPerSec 纳入同一判据后，任何改缩放的路径都会在同一帧把
        // **成对**的视口交给 React —— 不变量由内核保证，不依赖各调用方自觉。
        // 相对容差：pxPerSec 是比例量（与 scrollKernel 的 zoomEquals 同一口径）。
        if (onScrollLeftCommit !== undefined) {
            if (
                shouldCommitViewport(
                    { scrollLeftPx: view.scrollLeft, pxPerSec: view.pxPerSec },
                    {
                        scrollLeftPx: state.lastCommittedScrollLeft,
                        pxPerSec: state.lastCommittedPxPerSec,
                    },
                    SCROLL_COMMIT_STEP_PX,
                )
            ) {
                state.lastCommittedScrollLeft = view.scrollLeft;
                state.lastCommittedPxPerSec = view.pxPerSec;
                onScrollLeftCommit(view.scrollLeft, view.pxPerSec);
            }
        }

        const playheadSec = readPlayheadSec();
        const playheadMoved = shouldRepaintForPlayhead(playheadSec, state.lastDrawnPlayheadSec);
        state.lastDrawnPlayheadSec = playheadSec;
        // 播放中播放头逐帧移动：继续自驱动；停止后位置不再变化，循环自然收敛。
        // 判定必须是「有意义的位移」而不是严格不等：位置来自 performance.now() 外推，
        // 浮点抖动会让严格不等在空闲时也判定为"变了"，把零成本空闲变成持续刷帧。
        if (playheadMoved) loop.invalidate();

        if (profiler !== undefined) {
            const elapsedMs = performance.now() - startMs;
            // 内核只有一层绘制，图层耗时即整次提交耗时。
            profiler.recordLayer("kernel-draw", elapsedMs);
            profiler.recordCommit(elapsedMs);
        }
    }

    const loop = createRenderLoop({ draw });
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
        mirrorTrackListScrollTop();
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
        boxSelectEl,
        state,
        scroll,
        playheadWriter,
        layerTransformWriter,
        viewportLayers,
        loop,
        wheelZoomAccumulator,
        readPlayheadSec,
        dispatchContextMenuAt,
    } as TimelineHostContext;
    const sceneOps = createSceneOps(h);
    const hitIndexOps = createHitIndexOps(h);
    const scrollZoomOps = createScrollZoomOps(h);
    const pressOps = createPressGestureOps(h);
    const gesturePointerOps = createGesturePointerOps(h);
    Object.assign(
        h,
        sceneOps,
        hitIndexOps,
        scrollZoomOps,
        pressOps,
        gesturePointerOps,
        createMoveGestureOps(h),
        createTrimGestureOps(h),
        createFadeGestureOps(h),
        createCrossfadeGripGestureOps(h),
        createGainGestureOps(h),
        createSnapOffsetGestureOps(h),
        createBoxSelectGestureOps(h),
    );
    const { startPrimaryGesture } = pressOps;
    const {
        onGesturePointerMove,
        onGesturePointerUp,
        onGesturePointerCancel,
        finalizeActiveGesture,
        cancelActiveGesture,
    } = gesturePointerOps;
    const {
        hasNewTrackSentinelPreview,
        updateScrollbars,
        mirrorTrackListScrollTop,
        onWheel,
        startMiddlePan,
        stopDragAutoScroll,
        onPanPointerMove,
        endPan,
        makeThumbPointerDown,
        onPointerMove,
        endThumbDrag,
        onPointerUp,
        makeTrackPointerDown,
    } = scrollZoomOps;
    const {
        hitAt,
        clipsAtPointer,
        fadeSideAt,
        buildHeaderStyle,
        trailingHeaderOverlapPxOf,
        resolveHeaderControl,
    } = hitIndexOps;
    const {
        syncRowHeightFromMirror,
        snapRenderView,
        currentRenderAxis,
        ensureScene,
        positionDetailLayer,
        currentAxis,
    } = sceneOps;

    container.addEventListener("wheel", onWheel, { passive: false });

    // ── 输入：左键手势（选中 / seek）─────────────────────────────────
    // 手势状态机类型见 `gestures/gestureTypes.ts`（状态本身在 `state.gesture`）；
    // 按下 / 分派 / 各手势的起手、预览与收尾见 `gestures/` 下各模块。

    /**
     * "签名已过期"哨兵：与任何真实键、以及空串都不相等。
     *
     * 【为什么不用空串】空串是"指针不在任何 clip 上"（`lastClipHoverKey`）/
     * "无淡变浮标"（`lastFadeHoverKey`）的**合法**签名。手势结束后若把签名置空，
     * 而指针恰好停在空白处（算出来的键也是空串），去重会认为"没变化"而不再回调
     * —— 浮标清不掉。用一个不可能碰撞的哨兵，两种情形都能重发。
     */
    const HOVER_KEY_STALE = "\u0000stale";

    /** 判断事件目标是否为可编辑元素（输入框内的中键不应触发平移）。 */
    function isEditableTarget(target: EventTarget | null): boolean {
        const element = target as HTMLElement | null;
        if (element == null) return false;
        const tag = element.tagName;
        return (
            tag === "INPUT" ||
            tag === "TEXTAREA" ||
            tag === "SELECT" ||
            element.isContentEditable === true
        );
    }

    /**
     * 指针按下总入口：按按钮分派到中键平移 / 左键手势。
     *
     * 特殊说明：可编辑元素（输入框等）内的按下必须放行——重命名输入框的文本
     * 光标与选区操作不能被时间轴手势吞掉。
     */
    function onPointerDown(event: PointerEvent): void {
        // 新的指针交互开始：上一次右键交互遗留的「吞掉下一次 contextmenu」标记
        // 必须失效，否则会误吞这一次交互真正需要的菜单。
        state.suppressNextContextMenu = false;
        if (isEditableTarget(event.target)) return;
        // 数位笔 / 触摸：不启动空白区 seek、框选与 clip 拖拽手势。
        // pen 在感应高度即产生 pointermove，起笔压力与笔尖接触难以和"刻意
        // 按下"区分，误拖播放头 / 误移 clip 的代价远高于收益；时间轴编辑
        // 保留给鼠标（与中键平移仅鼠标的既有门控一致）。
        if (isStylusLike(event)) return;
        if (event.button === 1) {
            if (event.pointerType !== "mouse") return;
            startMiddlePan(event);
            return;
        }
        if (event.button === 2) {
            // 右键按下进入「待框选」：未超过阈值时让 contextmenu 正常弹菜单，
            // 超过阈值才真正开始框选（与旧实现一致）。
            const rect = container.getBoundingClientRect();
            const view = scroll.get();
            // 按住 `modifier.clipRangeToParamSelection`（默认 Alt）= 本次右键
            // 手势**额外**把被框选的 clip 范围并入参数编辑器选区（见手势类型里
            // `toParamSelection` 的说明）。按下时冻结。框选在多选框反馈与 clip
            // 多选上仍与普通框选完全一致，两条效果互相独立、同时成立。
            const paramRangeKb = data().keybindings.clipRangeToParamSelection;
            const toParamSelection = paramRangeKb != null && isModifierActive(paramRangeKb, event);
            state.gesture = beginBoxSelectGesture({
                startClientX: event.clientX,
                startClientY: event.clientY,
                startPointerSec: pointerSecAt({
                    scrollLeftPx: view.scrollLeft,
                    pxPerSec: view.pxPerSec,
                    clientX: event.clientX,
                    rectLeft: rect.left,
                }),
                startContentY: view.scrollTop + (event.clientY - rect.top),
                // 叠加选择用**平台主修饰键**（macOS ⌘ / 其他平台 Ctrl），与旧实现
                // `useTimelineSelectionRect` 的 `isPrimaryModifierDown` 同源——
                // 接受「任一」会在非 mac 平台把 Win 键也当作叠加选择。
                additive: isPrimaryModifierDown(event),
                toParamSelection,
            });
            return;
        }
        if (event.button !== 0) return;
        startPrimaryGesture(event);
    }

    /**
     * 悬停光标与淡变浮标：按命中分区设置（光标取值与旧实现一致）。
     *
     * 特殊说明：只在**无手势**时更新——手势期间的光标由 `onGesturePointerMove`
     * 按手势类型设置，否则普通移动会把手势光标覆盖掉（表现为"拖拽时又变回箭头"）。
     * 浮标同理：拖拽中由 AppTooltip 的 pin 语义接管，这里只在空闲悬停时发布。
     *
     * @param event 指针事件。
     * @returns 无返回值。
     */
    function updateHoverCursor(event: PointerEvent): void {
        if (state.gesture.kind !== "none" || state.panPointerId !== null) {
            // 手势期间的移动不进悬停链；顺手清空指针签名，让手势结束后的第一次
            // 移动必然重算（手势已改变场景，旧签名对应的悬停结果是过期的）。
            // 内容签名同理失效：手势期间发布的浮标是**拖动变体**（增益 / 吸附偏移 /
            // 淡变带 `[增量]`），手势结束后必须重发一次悬停变体，否则增量会一直留在
            // 气泡上。**两条通道都要失效**：淡变分支只在键变化时才发布，若不失效它
            // 会先被"清淡变以外浮标"清空、又因键相同而不再重发 —— 表现为"松手后淡变
            // ToolTip 直接消失"。用哨兵而不是空串 —— 理由见 `HOVER_KEY_STALE`。
            state.lastHoverPointerKey = "";
            state.lastClipHoverKey = HOVER_KEY_STALE;
            state.lastFadeHoverKey = HOVER_KEY_STALE;
            return;
        }
        const pointerKey = `${event.clientX},${event.clientY},${event.buttons},${event.altKey},${event.ctrlKey},${event.metaKey},${event.shiftKey}`;
        if (pointerKey === state.lastHoverPointerKey) return;
        state.lastHoverPointerKey = pointerKey;
        // 【滚动条区域不是内容】轨道 / thumb 是容器子元素，指针事件会冒泡到这里；
        // 按坐标命中测试会把滚动条底下的 clip / 淡变控件当成命中对象 —— 光标变
        // 手势、浮标跟着弹出，而这块区域此刻只该与滚动条交互。指针落在滚动条
        // 元素上时按"空白"处理：清悬停环与浮标、光标 default（thumb 的抓取光标
        // 由其自身 CSS 提供）。`data-hs-scrollbar` 见 TimelineKernelView 的 JSX。
        const eventTarget = event.target;
        if (eventTarget instanceof Element && eventTarget.closest("[data-hs-scrollbar]")) {
            publishFadeHover(
                { kind: "empty", sec: 0, trackId: null, trackIndex: -1 },
                event.clientX,
                event.clientY,
                null,
            );
            if (container.style.cursor !== "default") container.style.cursor = "default";
            return;
        }
        const hit = hitAt(event.clientX, event.clientY);
        // header 控件只解析一次：`resolveHeaderControl` 内部要构建 clip 头部样式
        //（含 `measureText`），光标判定与浮标发布共用同一结果，不重复算。
        const headerControl = hit.kind === "clip" ? resolveHeaderControl(hit) : null;
        // 默认分区（body / header）**不设抓取光标**。
        //
        // 旧实现的 clip 本体（`ClipItem` 根元素）与 header（名称 / 徽标）都没有
        // cursor 类，只有边缘与淡变手柄设了 resize —— 继承下来就是 default。
        // 给整块 clip 挂 `grab` 会让「可拖拽」这一个提示盖过其它更具体的语义
        // （header 上的静音 / 共振峰按钮、名称、增益速率标签各有自己的交互），
        // 既与旧实现不一致，也让用户看不出哪些位置是可点的控件。
        let cursor = "default";
        if (hit.kind === "clip") {
            const kb = data().keybindings;
            switch (hit.region) {
                case "left-edge":
                case "right-edge":
                    // 按住拉伸修饰键 = 这条边拖出去是**拉伸**（改速率），光标因此
                    // 换成 `col-resize`；否则是裁短 / 延长（`ew-resize`）。与旧实现
                    // `ClipEdgeHandles` 同一取值。
                    cursor =
                        kb.clipStretch !== null && isModifierActive(kb.clipStretch, event)
                            ? "col-resize"
                            : "ew-resize";
                    break;
                case "fade-in-corner":
                    cursor =
                        kb.fadeCurvatureDrag !== null &&
                        isModifierActive(kb.fadeCurvatureDrag, event)
                            ? "move"
                            : "nwse-resize";
                    break;
                case "fade-out-corner":
                    cursor =
                        kb.fadeCurvatureDrag !== null &&
                        isModifierActive(kb.fadeCurvatureDrag, event)
                            ? "move"
                            : "nesw-resize";
                    break;
                case "snap-offset-handle":
                    // 与旧实现的握把一致（`ClipItem` 的 SnapOffset 命中区）。
                    cursor = "ew-resize";
                    break;
                default:
                    // header 控件：旋钮可竖直拖动、徽标可双击改数值——两者都有
                    // 自己的光标（旧实现 `ClipHeader` 同源）。其余仍是 default。
                    if (headerControl === "gain-knob") {
                        cursor = "ns-resize";
                    } else if (headerControl === "gain-label" || headerControl === "rate-label") {
                        cursor = "text";
                    }
                    break;
            }
        }
        if (container.style.cursor !== cursor) container.style.cursor = cursor;
        publishFadeHover(hit, event.clientX, event.clientY, headerControl);
    }

    /**
     * 淡变浮标的悬停发布（内容由面板拼装）。
     *
     * 流程：命中分区为淡变控件 → 回调面板发布内容到内核容器（AppTooltip 载体）；
     * 否则回调 `null` 让面板清空内容（浮标随之消失）。
     *
     * 特殊说明：**只在命中身份变化时回调**（`lastFadeHoverKey` 去重）。指针沿包络线
     * 移动会命中相邻的不同采样块，身份不变却逐帧回调会让面板每帧重建浮标内容、
     * 位置抖动；AppTooltip 自己按指针位置跟随（既有 hover 语义）。
     *
     * @param hit 命中结果。
     * @param clientX 指针视口坐标 x。@param clientY 指针视口坐标 y。
     * @param headerControl 调用方已解析的 header 控件（`updateHoverCursor` 里
     *   光标判定已经算过一次，避免 `resolveHeaderControl` 的样式构建重复执行；
     *   命中不是 clip 时传 null）。
     * @returns 无返回值。
     */
    function publishFadeHover(
        hit: KernelHit,
        clientX: number,
        clientY: number,
        headerControl: ClipHeaderControl,
    ): void {
        const isFadeTarget =
            hit.kind === "clip" &&
            (hit.region === "fade-in-corner" ||
                hit.region === "fade-out-corner" ||
                hit.region === "crossfade-grip");

        // ── 非淡变：按需发布 clip 浮标内容 ──
        // 分区 + header 控件 + clip 三者共同决定文案，任一变化才重发（理由见
        // `onClipHover` 的说明：逐帧重发会让浮标重建、位置抖动）。
        const hoverControl = hit.kind === "clip" ? headerControl : null;
        const clipKey =
            hit.kind !== "clip" ? "" : `${hit.clip.id}:${hit.region}:${hoverControl ?? ""}`;
        if (!isFadeTarget) {
            if (state.lastFadeHoverKey !== "") {
                state.lastFadeHoverKey = "";
                interactions?.onFadeHover?.(null, clientX, clientY);
            }
            if (clipKey !== state.lastClipHoverKey) {
                state.lastClipHoverKey = clipKey;
                // 悬停提示环：身份变化才重绘（细节层要重画那一圈描边）。
                const nextHovered = hit.kind === "clip" ? hit.clip.id : null;
                if (nextHovered !== state.hoveredClipId) {
                    state.hoveredClipId = nextHovered;
                    state.sceneDirty = true;
                    loop.invalidate();
                }
                interactions?.onClipHover?.(
                    hit.kind === "clip"
                        ? {
                              clipId: hit.clip.id,
                              region: hit.region,
                              headerControl: hoverControl,
                          }
                        : null,
                );
            }
            return;
        }

        // 淡变控件：清淡变以外的浮标，再发布淡变富内容。
        if (state.lastClipHoverKey !== "") {
            state.lastClipHoverKey = "";
            interactions?.onClipHover?.(null);
        }
        if (interactions?.onFadeHover === undefined) return;
        const isGrip = hit.kind === "clip" && hit.region === "crossfade-grip";
        const key =
            hit.kind !== "clip"
                ? ""
                : isGrip
                  ? `${hit.partnerClipId ?? ""}:${hit.clip.id}:grip`
                  : `${hit.clip.id}:${hit.region}`;
        if (key === state.lastFadeHoverKey) return;
        state.lastFadeHoverKey = key;
        if (hit.kind !== "clip") return;
        interactions.onFadeHover(
            {
                clipId: hit.clip.id,
                side: hit.region === "fade-out-corner" ? "out" : "in",
                isLine: hit.fadeIsLine !== false,
                partnerClipId: isGrip ? hit.partnerClipId : undefined,
            },
            clientX,
            clientY,
        );
    }

    /** 中键的 auxclick（抬起）与浏览器"自动滚动"：内核自绘滚动，必须全部吞掉。 */
    function onAuxClick(event: MouseEvent): void {
        if (event.button === 1) event.preventDefault();
    }

    /**
     * 框选拖拽结束后抑制一次右键菜单。
     *
     * 右键按下即进入「待框选」，若不做抑制，框选松手时浏览器补发的 contextmenu
     * 会弹出右键菜单（与刚完成的框选操作冲突）。
     */
    function onContextMenu(event: MouseEvent): void {
        // 右键交互（待框选）尚未结束：菜单要等**松手**才决定是否弹出。
        //
        // 【为什么不能在这里直接弹】macOS / 部分 Chromium 平台在右键**按下**时就
        // 触发 contextmenu，而框选是否成立要等指针移动超过阈值才知道。按下即弹的
        // 后果是：框选确实完成了，但菜单也已经挂在画面上（且它的 backdrop 会吞掉
        // 下一次左键——表现为"框选之后拖不动 clip"）。旧实现同样把右键单击的菜单
        // 延迟到松手重放（见 `useTimelineSelectionRect`）。
        if (state.gesture.kind === "box-select") {
            event.preventDefault();
            event.stopPropagation();
            state.pendingContextMenu = { clientX: event.clientX, clientY: event.clientY };
            return;
        }
        if (state.suppressNextContextMenu) {
            event.preventDefault();
            event.stopPropagation();
            state.suppressNextContextMenu = false;
            return;
        }
        event.preventDefault();
        dispatchContextMenuAt(event.clientX, event.clientY);
    }

    /**
     * 在指定屏幕位置派发通用右键菜单（命中解析 + 速率标签优先）。
     *
     * 流程：命中测试 → 速率角标优先（旧实现同样在速率角标上拦截右键）→
     * 收集指针处的 clip 列表 → 交给面板的 `onContextMenu`。
     *
     * 特殊说明：被「待框选」手势抑制的 contextmenu 会在松手且**未发生框选**时
     * 由本函数补发（位置取按下时的指针位置），语义与右键单击一致。
     *
     * @param clientX 指针视口坐标 X。@param clientY 指针视口坐标 Y。
     */
    function dispatchContextMenuAt(clientX: number, clientY: number): void {
        const hit = hitAt(clientX, clientY);
        // 右键点 clip = **先选中它**（旧实现 `ClipItem.onContextMenu` 同源）：
        // 多选集合里已有多个 clip 时保留整套选择，否则把右键的那个设为选中。
        // 不这么做的话菜单里"删除 / 编组 / 复制"的作用对象会与用户的右键目标不一致
        // ——右键的直觉就是"我要操作这个东西"。
        if (hit.kind === "clip" && data().multiSelectedClipIds.length <= 1) {
            interactions?.onSelectClip?.(hit.clip.id, false, false, clientX);
        }
        // 淡变包络 / 交叉点抓手右键 → **淡变专属菜单**（曲率、形状、长度、重置…），
        // 优先于 clip 通用菜单。旧实现由 `FadeHitLayer` / `OverlapEditLayer`
        // 这两层 DOM 命中块拦截，内核模式下它们不挂载——必须在这里补。
        if (
            hit.kind === "clip" &&
            interactions?.onFadeContextMenu !== undefined &&
            (hit.region === "fade-in-corner" ||
                hit.region === "fade-out-corner" ||
                hit.region === "crossfade-grip")
        ) {
            const isGrip = hit.region === "crossfade-grip";
            // 抓手 = 双侧：primary 是**前一个** clip 的淡出、secondary 是后一个的淡入
            //（与旧实现 `crossfadeSides.out / .in` 的列序一致）。
            const primary = isGrip
                ? hit.partnerClipId === undefined
                    ? null
                    : fadeSideAt(hit.partnerClipId, true)
                : fadeSideAt(hit.clip.id, hit.region === "fade-out-corner");
            const secondary = isGrip ? fadeSideAt(hit.clip.id, false) : null;
            if (primary !== null) {
                interactions.onFadeContextMenu({ clientX, clientY, primary, secondary });
                return;
            }
        }
        // 速率标签右键 → 速率高级编辑（BPM 换算对话框），优先于通用右键菜单
        // （旧实现同样在速率角标上拦截右键）。其余位置仍走通用菜单。
        if (
            hit.kind === "clip" &&
            interactions?.onRateBadgeMenu !== undefined &&
            resolveHeaderControl(hit) === "rate-label"
        ) {
            interactions.onRateBadgeMenu(hit.clip.id, clientX, clientY);
            return;
        }
        if (interactions?.onContextMenu === undefined) return;
        const trackId = hit.kind === "clip" ? hit.clip.trackId : hit.trackId;
        interactions.onContextMenu({
            clientX,
            clientY,
            clipIds: trackId === null ? [] : clipsAtPointer(trackId, hit.sec),
            trackId,
            sec: hit.sec,
        });
    }

    /** 指针离开轨道区：清掉自定义光标与所有悬停态。 */
    function onPointerLeave(): void {
        if (state.gesture.kind === "none" && state.panPointerId === null)
            container.style.cursor = "";
        // 指针离开轨道区：淡变浮标必须收起，否则它会因为没有后续 move 事件而
        // 永久停在画面上。
        if (state.lastFadeHoverKey !== "") {
            state.lastFadeHoverKey = "";
            interactions?.onFadeHover?.(null, 0, 0);
        }
        // **clip 悬停通道同理**：离开容器后不再有 pointermove，而悬停提示环与浮标
        // 内容都只在"命中身份变化"时才更新 —— 不在这里收尾，环会一直亮在画面上
        //（用户报告的那类"高亮没清掉"）。清掉去重键还能让**再次进入**同一个 clip
        // 时重新发布一次，读数不会停在离开前的旧值上（淡变通道已是这个口径）。
        if (state.lastClipHoverKey !== "") {
            state.lastClipHoverKey = "";
            interactions?.onClipHover?.(null);
        }
        if (state.hoveredClipId !== null) {
            state.hoveredClipId = null;
            state.sceneDirty = true;
            loop.invalidate();
        }
    }

    container.addEventListener("pointerdown", onPointerDown);
    container.addEventListener("auxclick", onAuxClick);
    container.addEventListener("contextmenu", onContextMenu);
    container.addEventListener("pointermove", updateHoverCursor);
    container.addEventListener("pointerleave", onPointerLeave);
    window.addEventListener("pointermove", onPanPointerMove);
    window.addEventListener("pointermove", onGesturePointerMove);
    window.addEventListener("pointerup", endPan);
    window.addEventListener("pointercancel", endPan);
    window.addEventListener("pointerup", onGesturePointerUp);
    window.addEventListener("pointercancel", onGesturePointerCancel);
    // 窗口失焦 / 页面隐藏也要中止手势（旧实现 `registerDragAbort` 的等价物）：
    // 在别的窗口松手不会把 pointerup 送回本窗口，手势会永久停在拖拽态。
    window.addEventListener("blur", onWindowBlur);
    document.addEventListener("visibilitychange", onVisibilityChange);

    const onHDown = makeThumbPointerDown("x");
    const onVDown = makeThumbPointerDown("y");
    hScrollbarThumb.addEventListener("pointerdown", onHDown);
    vScrollbarThumb.addEventListener("pointerdown", onVDown);
    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onPointerUp);
    // pointercancel 与 pointerup 同收尾：数位笔抬笔 / 触摸被打断时若不解除
    // dragAxis，后续**无按键**的指针移动会继续滚动视图（与中键平移、主手势
    // 路径的 cancel 处理同一纪律）。
    window.addEventListener("pointercancel", onPointerUp);

    const onHTrackDown = makeTrackPointerDown("x");
    const onVTrackDown = makeTrackPointerDown("y");
    hScrollbarTrack?.addEventListener("pointerdown", onHTrackDown);
    vScrollbarTrack?.addEventListener("pointerdown", onVTrackDown);

    // ── 输入：键盘滚动 ───────────────────────────────────────────────
    /**
     * 键盘滚动。
     *
     * 流程：竖向四键（PageUp / PageDown / Home / End）经共享解析器
     * `resolveKeyboardScrollTarget` 求目标 → `scroll.setScrollTop`（内核钳制）；
     * 横向两键（方向键）按固定步长走 `setScrollLeft`。
     *
     * 【为什么竖向四键走"纵向"而不是横向——与既有实现对齐】
     * 内核模式下原生 scroller 是**被动镜像**，其原生滚动被回声判据忽略；而旧实现
     * 下这四个键的纵向位移**正是浏览器原生滚动**提供的（实测 legacy：PageDown
     * top 0 → 132、End top → 361，left 恒为 0）。内核早先的处理器把同样四个键
     * 用于**横向**翻页（实测 left 0 → 1497.6、top 恒为 0），等于在用户无感的情况下
     * 把纵向翻页**替换**掉了——这不是"新功能"，是输入回归。改为纵向后与旧实现一致。
     *
     * 【为什么复用 `renderKernel/keyboardScroll` 而不是再写一份】
     * 参数编辑器内核已有同一语义的实现（同一批按键、同样"不钳制、交给内核"的约定），
     * 且它按"视口高 − 20"计算整页位移。两份实现会各自漂移；共享一份后两个面板的
     * 翻页行为天然一致。该解析器对不处理的键返回 null。
     *
     * 特殊说明 1：解析器**不钳制**，目标可能越界（PageUp 在顶部会得到负值）——这是
     * 刻意的，内核（`ScrollKernel`）是唯一钳制点，此处再夹一次会产生第二份上限来源。
     *
     * 特殊说明 2：只有解析器认得的键才 `preventDefault`，其余按键继续走既有的
     * 编辑 / 快捷键路径（与"不处理则放行"的约定一致）。
     *
     * 特殊说明 3：方向键的横向步进保留（不与竖向四键冲突）；但需注意方向键在
     * 当前应用里会被上层焦点路由消费，本函数通常收不到——保留分支是为了在焦点
     * 直达容器时仍有横向键盘滚动可用。
     *
     * @param event 容器的 keydown 事件。
     */
    /**
     * 窗口失焦 / 页面隐藏 → **提交式收尾**进行中的手势（旧 `registerDragAbort`
     * 的等价物）。
     *
     * 【语义必须与旧实现一致：失焦 = 提交，不是取消】旧实现的每个 DOM 手势把
     * "事件无关的 end()"（与 pointerup 完全相同的收尾路径）注册进
     * `gestureFocusGuard`，失焦时统一调用——用户 Alt+Tab 切走并在窗口外松手时，
     * 已拖出的位移**被保留**（提交当前值、关闭 undo group、归还交互锁）。
     * 内核曾把失焦接到取消路径上：同样的操作会**回滚**用户已完成的拖动——
     * 与旧实现相反，属于回归。
     *
     * 【为什么必须收尾而不能什么都不做】在别的窗口松手不会把 pointerup 送回本
     * 窗口，手势会永久停在拖拽态：乐观值悬置、交互锁与后端 undo group 泄漏、
     * 后续所有远程快照被交互锁挡掉（旧 `gestureFocusGuard` 文件头记录的同一问题）。
     *
     * 失焦没有 PointerEvent 可读：提交路径只在 copy/slip 等按下时定死语义、
     * 收尾不读修饰键，传全 false 即可；clientX/Y 只被 seek 分支使用，但失焦时
     * 挂起的手势**可能**正是 seek / pending-select（按下空白或 clip 后 Alt+Tab、
     * 最小化）—— 合成坐标 0 不能当作用户意图，因此传 `synthetic = true` 让
     * `finalizeActiveGesture` 跳过 seek 提交（见该参数说明）。
     */
    function onWindowBlur(): void {
        // 自绘滚动条的 thumb 拖拽同样收不到失焦后的 pointerup：不在这里清掉,
        // 重新聚焦后无按键的悬停移动会继续滚动画布。
        endThumbDrag();
        // 中键平移也必须收尾：window 失焦后 pointerup 不会派发到本窗口，
        // 悬挂的 panPointerId 会在重新聚焦后让"悬停移动"继续平移（没有按键
        // 却在滚动），grabbing 光标 / 禁选中也会一直挂着 —— 与其他手势统一
        // 走失焦收尾（endPan 自身有空值守卫，无平移时是空操作）。
        endPan();
        finalizeActiveGesture(
            {
                clientX: 0,
                clientY: 0,
                ctrlKey: false,
                shiftKey: false,
                altKey: false,
                metaKey: false,
            },
            false,
            null,
            true,
        );
    }

    /** 页面切到后台（切换标签 / 最小化）按失焦处理。 */
    function onVisibilityChange(): void {
        if (document.visibilityState === "hidden") onWindowBlur();
    }

    function onKeyDown(event: KeyboardEvent): void {
        const view = scroll.get();
        // 竖向四键：与旧实现的浏览器原生纵向翻页语义对齐（见上方说明）。
        const verticalTarget = resolveKeyboardScrollTarget({
            key: event.key,
            scrollTopPx: view.scrollTop,
            viewportHeightPx: state.viewportHeightPx,
            maxScrollTopPx: scroll.maxScrollTop(),
        });
        if (verticalTarget !== null) {
            event.preventDefault();
            scroll.setScrollTop(verticalTarget);
            return;
        }
        switch (event.key) {
            case "ArrowLeft":
                event.preventDefault();
                scroll.setScrollLeft(view.scrollLeft - KEYBOARD_STEP_PX);
                break;
            case "ArrowRight":
                event.preventDefault();
                scroll.setScrollLeft(view.scrollLeft + KEYBOARD_STEP_PX);
                break;
            case "Escape": {
                // 拖拽 / trim 中按 Esc = 取消：回调 cancelled 让调用方回滚乐观值。
                // 取消路径与「窗口失焦 / 页面隐藏」共用（见 `cancelActiveGesture`）。
                if (cancelActiveGesture(dragModifiersOf(event))) {
                    event.preventDefault();
                }
                break;
            }
            default:
                break;
        }
    }
    container.addEventListener("keydown", onKeyDown);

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

    function onWindowResize(): void {
        state.sceneDirty = true;
        loop.invalidate();
    }
    window.addEventListener("resize", onWindowResize);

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

    return {
        invalidateScene() {
            state.sceneDirty = true;
            loop.invalidate();
        },

        paintNow() {
            // 与 rAF 帧**同一条** `draw()`（唯一绘制路径），并取消已排队的那一帧；
            // 未标脏时是空操作（见 `renderLoop.flush`）。
            loop.flush();
        },

        dispatchWheel(event) {
            onWheel(event);
        },

        invalidatePlayhead() {
            // 刻意不置 sceneDirty：见接口处的说明（几何重建是 60fps 不可承受的成本）。
            // 卸载后无需自查：`dispose` 会 `loop.stop()`，其后的 `invalidate()`
            // 因 `running === false` 不再调度（见 renderLoop 的设计约束 3）。
            loop.invalidate();
        },

        reclamp() {
            // 内容域（工程时长 / 轨道数）收缩后必须重新钳制滚动位置。
            //
            // 【为什么必须由外部主动调用】旧实现是浏览器的原生滚动容器：`scrollWidth`
            // / `scrollHeight` 一变，浏览器立刻把 `scrollLeft/Top` 夹回合法范围并发
            // 一次 `scroll` 事件。内核自己持有滚动状态，没有这层自动兜底——少了这一
            // 次钳制，删轨 / 缩短工程之后视图会停在越界位置（画面上是空白或错位），
            // 直到用户下次滚动才被纠正。`ScrollKernel` 的契约里写明由宿主负责调用
            // （原先只有 ResizeObserver 那一处）。
            scroll.reclamp();
            state.sceneDirty = true;
            loop.invalidate();
        },

        setScrollTop(px: number) {
            // 由 ScrollKernel 统一钳制；值未变化时不会通知订阅者（因此不会空重绘）。
            scroll.setScrollTop(px);
        },

        setScrollLeft(px: number) {
            scroll.setScrollLeft(px);
        },

        getMirroredTrackListScrollTop() {
            return state.lastTrackListScrollTop;
        },

        isVerticalZoomInFlight() {
            return state.verticalZoomInFlight != null;
        },

        applyPendingVerticalZoom(committedRowHeight: number) {
            if (!Number.isFinite(committedRowHeight)) return;
            const pending = state.pendingVerticalZoom;
            if (pending === null) {
                // 没有待定请求：让内核跟上 React 提交的行高（外部来源：持久化恢复 /
                // 轨道头缩放）。与 `ensureScene` 的镜像回灌同一口径，此处只是让"行高
                // 落地"这一时机不必等到下一次绘制。
                scroll.setRowHeight(committedRowHeight);
                return;
            }
            // 行高还没轮到本次请求（本次提交是别的原因触发的，或行高被别的来源改过）
            // → 保留请求，等真正落地的那次提交。**不得**在此消费掉请求：一旦丢掉，
            // 行高落地时就只剩"改行高、不改位置"，锚点丢失即视口跳动。
            if (Math.abs(pending.rowHeight - committedRowHeight) > 1e-6) return;
            state.pendingVerticalZoom = null;
            // 行高与位置**一次**提交：读侧不会观察到"新行高 + 旧位置"的中间态。
            // 用**已提交**的行高反算位置（不是请求值）——内核不得领先 React。
            scroll.setRowHeightAndScrollTop(
                committedRowHeight,
                resolveVerticalZoomScrollTop(pending, committedRowHeight),
            );
        },

        staleGeometryFrameCount() {
            return state.staleGeometryFrameCount;
        },

        setViewport(next: { pxPerSec?: number; scrollLeft?: number }) {
            const beforePxPerSec = scroll.get().pxPerSec;
            const applied = scroll.setViewport(next);
            // 外部路径改了缩放 → 滚轮缩放的累计基准作废（见 `pendingZoom` 的说明）。
            if (applied.pxPerSec !== beforePxPerSec) state.pendingZoom = null;
            // 缩放真值源在内核：变化时必须回调 React 侧派生量（标尺刻度 / 内容宽度），
            // 否则「网格已缩放、标尺还在旧刻度」。
            if (applied.pxPerSec !== beforePxPerSec) onZoomChange?.(applied.pxPerSec);
            return { scrollLeft: applied.scrollLeft, pxPerSec: applied.pxPerSec };
        },

        getContainerRect() {
            return container.getBoundingClientRect();
        },

        getViewport() {
            const view = scroll.get();
            return {
                scrollLeft: view.scrollLeft,
                scrollTop: view.scrollTop,
                pxPerSec: view.pxPerSec,
                viewportWidth: state.viewportWidthPx,
                viewportHeight: state.viewportHeightPx,
            };
        },

        getAxis() {
            return currentAxis();
        },

        getClipHeaderAnchor(clipId, field) {
            const d = data();
            const clip = d.clips.find((item) => item.id === clipId);
            if (clip === undefined) return null;
            const rowIndex = d.tracks.findIndex((item) => item.id === clip.trackId);
            if (rowIndex < 0) return null;
            const view = scroll.get();
            const clipWidthPx = Math.max(1, clip.lengthSec * view.pxPerSec);
            const style = buildHeaderStyle(
                {
                    id: clip.id,
                    trackId: clip.trackId,
                    startSec: clip.startSec,
                    lengthSec: clip.lengthSec,
                    muted: clip.muted,
                    gain: clipItemGain(clip),
                    playbackRate: clip.playbackRate,
                    name: clip.name,
                    groupId: clip.groupId,
                    isMidiClip: clip.midiNoteCount != null,
                },
                clipWidthPx,
            );
            const clipLeftPx = clip.startSec * view.pxPerSec;
            const rowTopPx = rowIndex * view.rowHeight;
            if (field === "name") {
                const hitClip: HitTestClip = {
                    id: clip.id,
                    trackId: clip.trackId,
                    startSec: clip.startSec,
                    lengthSec: clip.lengthSec,
                    muted: clip.muted,
                    gain: clipItemGain(clip),
                    playbackRate: clip.playbackRate,
                    name: clip.name,
                    groupId: clip.groupId,
                    isMidiClip: clip.midiNoteCount != null,
                };
                const headerLayout = resolveClipHeaderLayout({
                    clipWidthPx,
                    trailingOverlapPx: trailingHeaderOverlapPxOf({
                        clip: hitClip,
                        trackIndex: rowIndex,
                    }),
                    leadingControlsWidth: style.leadingControlsWidth,
                    showGainLabel: style.showGainLabel,
                    showPlaybackRate: style.showPlaybackRate,
                    gainLabelWidth: style.gainLabelWidth,
                    rateLabelWidth: style.rateLabelWidth,
                });
                const left = clipLeftPx + headerLayout.nameLeftPx;
                const available = headerLayout.nameWidthPx;
                return {
                    contentLeftPx: left,
                    contentTopPx: rowTopPx,
                    widthPx: Math.max(60, Math.min(240, available)),
                };
            }
            if (field === "gain") {
                const headerLayout = resolveClipHeaderLayout({
                    clipWidthPx,
                    trailingOverlapPx: trailingHeaderOverlapPxOf({
                        clip: {
                            id: clip.id,
                            trackId: clip.trackId,
                            startSec: clip.startSec,
                            lengthSec: clip.lengthSec,
                        },
                        trackIndex: rowIndex,
                    }),
                    leadingControlsWidth: style.leadingControlsWidth,
                    showGainLabel: style.showGainLabel,
                    showPlaybackRate: style.showPlaybackRate,
                    gainLabelWidth: style.gainLabelWidth,
                    rateLabelWidth: style.rateLabelWidth,
                });
                return {
                    contentLeftPx: clipLeftPx + headerLayout.gainLabelLeftPx,
                    contentTopPx: rowTopPx,
                    widthPx: CLIP_HEADER_RATE_BADGE_ANCHOR_WIDTH_PX,
                };
            }
            const headerLayout = resolveClipHeaderLayout({
                clipWidthPx,
                trailingOverlapPx: trailingHeaderOverlapPxOf({
                    clip: {
                        id: clip.id,
                        trackId: clip.trackId,
                        startSec: clip.startSec,
                        lengthSec: clip.lengthSec,
                    },
                    trackIndex: rowIndex,
                }),
                leadingControlsWidth: style.leadingControlsWidth,
                showGainLabel: style.showGainLabel,
                showPlaybackRate: style.showPlaybackRate,
                gainLabelWidth: style.gainLabelWidth,
                rateLabelWidth: style.rateLabelWidth,
            });
            return {
                contentLeftPx: clipLeftPx + headerLayout.rateLabelLeftPx,
                contentTopPx: rowTopPx,
                widthPx: CLIP_HEADER_RATE_BADGE_ANCHOR_WIDTH_PX,
            };
        },

        hitTestAt(clientX: number, clientY: number) {
            return hitAt(clientX, clientY).kind === "clip" ? "clip" : "empty";
        },

        cancelActiveGesture() {
            // 与系统抢占（pointercancel）走**同一条**收尾路径：回滚乐观值、
            // 不提交、释放捕获、停掉边缘自动滚屏。合成事件只用来满足形状，
            // 坐标全零且标记 synthetic —— seek 类提交必须跳过（见收尾函数的说明）。
            finalizeActiveGesture(
                {
                    clientX: 0,
                    clientY: 0,
                    ctrlKey: false,
                    shiftKey: false,
                    altKey: false,
                    metaKey: false,
                },
                true,
                null,
                true,
            );
        },

        debugHitAt(clientX: number, clientY: number) {
            const hit = hitAt(clientX, clientY);
            if (hit.kind !== "clip") {
                return { kind: hit.kind, sec: hit.sec };
            }
            return {
                kind: hit.kind,
                region: hit.region,
                control: resolveHeaderControl(hit) ?? undefined,
                clipId: hit.clip.id,
                localX: hit.localX,
                localY: hit.localY,
                sec: hit.sec,
            };
        },

        registerViewportLayer(layer, order) {
            viewportLayers.push({ name: layer.name, paint: layer.paint, order });
            viewportLayers.sort((a, b) => a.order - b.order);
            return () => {
                const index = viewportLayers.findIndex((item) => item.name === layer.name);
                if (index >= 0) viewportLayers.splice(index, 1);
            };
        },

        dispose() {
            unsubscribeScroll();
            loop.stop();
            // 卸载时停掉自动滚屏循环：rAF 回调持有容器与 scroll 内核的引用，
            // 不停会在组件卸载后继续滚动并阻止相关对象被回收。
            stopDragAutoScroll();
            resizeObserver.disconnect();
            intersectionObserver.disconnect();
            window.removeEventListener(PANEL_REATTACHED_EVENT, onPanelReattached);
            container.removeEventListener("wheel", onWheel);
            container.removeEventListener("keydown", onKeyDown);
            container.removeEventListener("pointerdown", onPointerDown);
            container.removeEventListener("auxclick", onAuxClick);
            container.removeEventListener("contextmenu", onContextMenu);
            container.removeEventListener("pointermove", updateHoverCursor);
            container.removeEventListener("pointerleave", onPointerLeave);
            boxSelectEl.remove();
            window.removeEventListener("pointermove", onGesturePointerMove);
            window.removeEventListener("pointerup", onGesturePointerUp);
            window.removeEventListener("pointercancel", onGesturePointerCancel);
            window.removeEventListener("blur", onWindowBlur);
            document.removeEventListener("visibilitychange", onVisibilityChange);
            hScrollbarThumb.removeEventListener("pointerdown", onHDown);
            vScrollbarThumb.removeEventListener("pointerdown", onVDown);
            hScrollbarTrack?.removeEventListener("pointerdown", onHTrackDown);
            vScrollbarTrack?.removeEventListener("pointerdown", onVTrackDown);
            window.removeEventListener("pointermove", onPointerMove);
            window.removeEventListener("pointerup", onPointerUp);
            window.removeEventListener("pointercancel", onPointerUp);
            window.removeEventListener("pointermove", onPanPointerMove);
            window.removeEventListener("pointerup", endPan);
            window.removeEventListener("pointercancel", endPan);
            window.removeEventListener("resize", onWindowResize);
            unsubscribeDpr();
            // 平移中途卸载：光标 / 选择态是写在 body 上的全局状态，必须复原。
            endPan();
            detailCanvas.remove();
            // 这两个属性写在**调用方**的容器上（见创建时的 tooltip 锚点说明），
            // 不属于内核自建的 DOM。重挂载（StrictMode / HMR / 面板重建）会复用
            // 同一个容器，残留的空 `data-tooltip` 会让 AppTooltip 的 closest 命中
            // 一个已无内容注册的死锚点。dispose 必须把自己加的标记一并撤掉。
            container.removeAttribute("data-tooltip");
            container.removeAttribute("data-hs-fade-tooltip-anchor");
            state.sdfBox.dispose();
            glCanvas.dispose();
        },
    };
}
