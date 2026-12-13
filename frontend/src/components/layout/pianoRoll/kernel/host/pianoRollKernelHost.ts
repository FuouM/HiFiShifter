import { PANEL_REATTACHED_EVENT } from "../../../../dock/useDockSlot";
/**
 * 参数编辑器内核 · 宿主（阶段 1：滚动 / 视口所有权）
 *
 * 【主要内容】
 * 命令式宿主：持有滚动容器、两条自绘滚动条的 thumb、尺寸量测、`ScrollKernel`
 * 与帧循环，并把这些拼成唯一的视口真值源。面板不再从 `scroller.scrollLeft /
 * scrollTop` 读滚动状态，改为调用本宿主的 API。
 *
 * 【作用】
 * 旧实现把**原生 scroller 当唯一事实源**：滚动量由浏览器维护，面板经
 * `syncScrollLeft` → `applyScrollLayers` → 总线 → 每帧 `reconcile` 把它推给各图层。
 * 阶段 1 反转这个关系：`ScrollKernel` 持有真值，DOM scroller 退化为兼容镜像。
 * 这样后续阶段（GL 网格、曲线三角化）才能做到「滚动帧只改一个 uniform」。
 *
 * 【阶段 1 的范围（刻意很小）】
 * - **阶段 1 不含 WebGL**：绘制由面板的 Canvas2D 完成，宿主经 `onFrame(axis)` 交回。
 *   因此本模块的滚动 / 视口逻辑可在无 jsdom 的 node 环境单测（见同目录 `.test.ts`）。
 *   阶段 2/3 已在本文件之上叠加 4 条 GL 管线（静态场景 / 键盘与数值轴 / 文字字形 /
 *   曲线）。**这些管线现在没有 Canvas2D 备份**——面板侧的 `skip*` 恒为 true（GL 是
 *   这些图层的唯一绘制者），因此本文件内的"失败软着陆"只指**不抛错、只把句柄置空**
 *   这一层；失败后那些图层无人绘制（已知并接受的限制，见
 *   `docs/superpowers/specs/2026-09-13-timeline-single-path-design.md` §2.4）。
 * - **输入按轴分配所有权**：滚动条 thumb 拖拽与轨道翻页、以及**竖向键盘翻页**
 *   （PageUp / PageDown / Home / End，见 `renderKernel/keyboardScroll`）由宿主注册监听；
 *   其余手势（滚轮、中键平移、绘制）仍在面板与 `usePianoRollInteractions`。
 *   竖向键盘之所以必须收进来：内核模式下原生 scroller 只是被动镜像，其 `scroll`
 *   事件会被面板当作回声忽略，原生滚动的那次位移就没人采纳了——四个键会彻底失效。
 *   `dispose()` 释放全部监听、订阅、帧循环与尺寸观察。
 * - **不迁移缩放**：`pxPerSec` 由面板解析后经 `setPxPerSec` 写入；内核只据此算
 *   内容宽度与横向上限。竖向 `span` 同理，仍由面板决定。
 *
 * 【竖向为什么用「额外高度」凑出 1600】
 * 参数编辑器的竖向不是像素行而是**值域**。内核只认像素，因此把值域范围表达为
 * 内容高度：`extraContentHeightPx = 1600 + 视口高`，配合 `trackCount = 0` 得到
 * `maxScrollTop = (1600 + vh) − vh = 1600`——与旧实现 1600px spacer 的实测上限
 * **逐值相等**（浏览器实测：spacer 1600px、原生 maxScrollTop 1600）。换算仍全部走
 * `verticalValueScroll`，不在本文件重写比值公式。
 *
 * 【与其他模块的关系】
 * - 上游：`PianoRollPanel` 在挂载 effect 里创建并持有，卸载时 `dispose()`。
 * - 复用：`renderKernel/scrollKernel`（视口真值）、`renderLoop`（帧调度）、
 *   `renderKernel/scrollbars`（滚动条几何）、`timelineAxis`（投影）、
 *   `scene/gridView`（实时视口快照与几何签名）、`renderKernel/keyboardScroll`（键盘目标，与时间轴共用）。
 * - 下游：`onFrame` 把投影交回面板绘制（标尺 / 网格 / 画布 / 波形 / 播放头）；
 *   `onScrollTopFrame` 把竖向真值逐帧交回面板刷新其值域视口 ref。
 * - 拆分：状态 `pianoRollHostState`、契约类型 `pianoRollKernelHostTypes`、GL 资源
 *   `pianoRollHostGl`、视口/签名 `pianoRollHostView`、几何 `pianoRollHostSceneGeometry`、
 *   块布局 `pianoRollHostBlockLayout`、滚动条 `pianoRollHostScrollbars`。
 */

import { readDevicePixelRatio } from "../../../../../utils/devicePixelLine";
import { subscribeDevicePixelRatio } from "../../../../../hooks/useDevicePixelRatio";
import { isStylusLike } from "../../../../../utils/penInput";
import { invokeGridRedrawHandler } from "../../../timeline/gridRedrawBridge";
import { scrollTargetFromTrackClick } from "../../../renderKernel/scrollbars";
import { buildPolylineVertices } from "../../../renderKernel/gl/polylineGeometry";
import { buildSelectionBandInstances } from "../scene/selectionBandInstances";
import { buildParamBlockScene } from "../scene/blockInstances";
import { decimatePolylinePoints } from "../../../renderKernel/gl/polylineDecimation";
import {
    projectClipPitchPoints,
    projectClipboardPreviewPoints,
    projectCurvePoints,
    type CurvePoint,
} from "../scene/curvePoints";
import {
    CLIP_INSTANCE_FLOATS,
    writeBoxFillInstance,
    writeFlatInstance,
} from "../../../renderKernel/gl/instanceLayout";
import { createRenderLoop } from "../../../renderKernel/renderLoop";
import { createScrollKernel, type TimelineViewportState } from "../../../renderKernel/scrollKernel";
import { AXIS_TICK_LABEL_DESCENT_PX } from "../glyph/pianoRollGlyphs";
import {
    createTimelineAxis,
    playheadLineLeftPx,
    rulerLayerTranslatePx,
} from "../../../renderKernel/timelineAxis";
import { captureBandGeometry } from "../scene/captureBandGeometry";
import {
    centerFromKernelScrollTop,
    kernelScrollTopFromCenter,
} from "../scroll/verticalValueScroll";
import { resolveKeyboardScrollTarget } from "../../../renderKernel/keyboardScroll";
import type { PianoRollKernelHost, PianoRollKernelHostArgs } from "./pianoRollKernelHostTypes";
import {
    createPianoRollHostState,
    horizontalOffsetPx,
    measureViewport,
    registerListener,
    SCROLL_COMMIT_STEP_PX,
    shouldWrite,
    verticalExtraHeightPx,
    type PianoRollHostContext,
} from "./pianoRollHostState";
import {
    createSurfaceFor,
    disposeGlResources,
    initGlResources,
    registerGlRestoreHandlers,
} from "./pianoRollHostGl";
import {
    currentAxis,
    ensureBlockViewport,
    gridSignature,
    keyboardSignature,
    liveGridView,
} from "./pianoRollHostView";
import {
    collectAxisTextRequests,
    rebuildAxisMarkGeometry,
    rebuildGlGeometry,
    rebuildKeyboardGeometry,
    rebuildOverlayGeometry,
} from "./pianoRollHostSceneGeometry";
import { resolveParamBlockLayout } from "./pianoRollHostBlockLayout";
import { applyThumbDrag, commitUserGesture, scrollbarGeometries } from "./pianoRollHostScrollbars";

export type {
    PianoRollKernelDomSync,
    PianoRollKernelHost,
    PianoRollKernelHostArgs,
} from "./pianoRollKernelHostTypes";

/**
 * 创建参数编辑器内核宿主。
 *
 * 流程：
 * 1. 量测容器尺寸（初值取 `clientWidth/Height`，有 `ResizeObserver` 时持续更新）；
 * 2. 建 `ScrollKernel`（竖向经「额外高度」表达 1600px 值域范围，见文件头）；
 * 3. 建帧循环并订阅滚动变更（变化即标脏）；
 * 4. 标脏首帧，使首屏与旧实现同样立即画出。
 *
 * @param args 宿主参数。
 * @returns 宿主句柄；调用方须在卸载时 `dispose()`。
 */
export function createPianoRollKernelHost(args: PianoRollKernelHostArgs): PianoRollKernelHost {
    const { container, data } = args;
    const state = createPianoRollHostState(args);

    // ── 滚动内核 ────────────────────────────────────────────────────
    const scroll = createScrollKernel({
        pxPerSec: Number.isFinite(args.initialPxPerSec) ? Math.max(1e-9, args.initialPxPerSec) : 1,
        // 参数编辑器没有「行」：行高与轨道数恒为 0，竖向范围全部经额外高度表达。
        rowHeight: 0,
        projectSec: () => data().projectSec,
        trackCount: () => 0,
        extraContentHeightPx: () => verticalExtraHeightPx(state.viewportHeightPx),
        // 水平域 = 内容宽（**不含**同步偏移，与轨道视图逐值相等）：见
        // `horizontalOffsetPx` 的「关键不变量」——偏移是纯投影量，进了可滚范围
        // 就会让参数编辑器比轨道视图多出一段「只有自己能滚」的空白。
        viewportHeightPx: () => state.viewportHeightPx,
    });

    const ctx: PianoRollHostContext = {
        args,
        data,
        scroll,
        state,
        invalidateFull,
        flush: () => loop.flush(),
    };

    installViewportObservers(ctx);
    initGlResources(ctx);
    registerGlRestoreHandlers(ctx);

    // ── 初始位置：采纳镜像的当前值 ───────────────────────────────────
    //
    // 【为什么必须采纳】创建宿主的是 effect，而「值域 → 竖向滚动条」与「时间轴同步」
    // 两个 layout effect 都排在它**之前**执行——它们已经往原生 scroller 写过目标
    // 位置，但那时的宿主还不存在（`hostRef.current` 仍为 null，`applyHorizontalScrollPosition`
    // 等入口退回直接写原生 scroller 那一支）。
    // 若内核仍从 0 起步，它的首帧镜像回写会把这些位置**覆盖掉**，表现为
    // 「钢琴键盘整体偏移一个八度（竖向回顶端）/ 横向跳回工程起点」——两者都曾在
    // 浏览器像素比对中实际出现。
    //
    // 因此这里把容器当前的两轴原生位置都收进内核。此刻值的来源有三，都应当采纳：
    // 上述 layout effect 写入的目标值、浏览器恢复的历史滚动位置、以及重挂载前内核
    // 自己镜像回写的值。
    {
        const nativeLeft = container.scrollLeft;
        if (Number.isFinite(nativeLeft) && nativeLeft > 0) {
            scroll.setScrollLeft(nativeLeft);
        }
        const nativeTop = container.scrollTop;
        if (Number.isFinite(nativeTop) && nativeTop > 0) {
            scroll.setScrollTop(nativeTop);
        }
    }

    installScrollbarInput(ctx);

    /**
     * 完整失效：本帧要重绘**全部**图层。
     *
     * 【为什么所有内部订阅都走它】尺寸变化会重置 GL 画布（内容被清空）、dpr 变化
     * 会重建字形图集、滚动会改变曲线几何 —— 这些都必须走完整绘制，不能走
     * `invalidatePlayhead()` 的"只画叠加层"。把"清位"收敛到这一个入口，新增订阅
     * 时不会漏。
     */
    function invalidateFull(): void {
        // 【闩锁语义】置位 `fullFramePending` 而不只是清 `playheadOnlyFrame`：
        // 播放期间时钟 tick 可能在本调用之后、绘制之前再次置位 playhead-only，
        // 闩锁保证这次完整失效在 draw 里仍被判定为完整帧（见其声明处注释）。
        state.fullFramePending = true;
        state.playheadOnlyFrame = false;
        loop.invalidate();
    }

    const loop = createRenderLoop({
        draw: () => drawFrame(ctx),
        requestFrame: args.requestFrame,
        cancelFrame: args.cancelFrame,
    });
    loop.start();
    const unsubscribeScroll = scroll.subscribe(() => invalidateFull());
    // 倒序释放：先停循环，再断订阅（顺序对结果无影响，但先停循环可确保
    // 释放过程中不会再有帧回调写 DOM）。
    state.teardown.push(() => unsubscribeScroll());
    state.teardown.push(() => loop.stop());

    // 首帧：与旧实现一样在挂载后立即画出内容（不等用户交互）。
    invalidateFull();

    return {
        setScrollLeft(px) {
            if (state.disposed) return;
            // 外部按**绘制坐标**写入；内核持有原生坐标，故加回同步偏移。
            scroll.setScrollLeft(px + horizontalOffsetPx(args));
        },

        setScrollTop(px) {
            if (state.disposed) return;
            scroll.setScrollTop(px);
        },

        setViewport(next) {
            if (state.disposed) return;
            scroll.setViewport(
                next.scrollLeft === undefined
                    ? { pxPerSec: next.pxPerSec }
                    : {
                          pxPerSec: next.pxPerSec,
                          scrollLeft: next.scrollLeft + horizontalOffsetPx(args),
                      },
            );
        },

        setPxPerSec(pxPerSec) {
            if (state.disposed) return;
            // 经 setViewport 原子提交：用**新** pxPerSec 算出的上限钳制滚动位置，
            // 避免「新缩放 + 旧上限」的中间态（与 setZoom 的注释同因）。阶段 1 的
            // 缩放锚点解析仍在面板（Task 7 迁移），故这里不传 anchorScreenX。
            scroll.setViewport({ pxPerSec });
        },

        getViewport() {
            const view = scroll.get();
            return {
                // 对外一律**绘制坐标**（与 `getAxis` 同一口径，也与旧实现
                // `timelineViewportNativeToState` 之后的值一致）。
                scrollLeft: view.scrollLeft - horizontalOffsetPx(args),
                scrollTop: view.scrollTop,
                pxPerSec: view.pxPerSec,
                viewportWidth: state.viewportWidthPx,
                viewportHeight: state.viewportHeightPx,
            };
        },

        getAxis() {
            return currentAxis(ctx);
        },

        getValueCenter() {
            const view = scroll.get();
            const domain = data().valueDomain;
            return centerFromKernelScrollTop({
                min: domain.min,
                max: domain.max,
                span: domain.span,
                scrollTop: view.scrollTop,
            });
        },

        setValueCenter(center) {
            if (state.disposed) return;
            const domain = data().valueDomain;
            scroll.setScrollTop(
                kernelScrollTopFromCenter({
                    min: domain.min,
                    max: domain.max,
                    span: domain.span,
                    center,
                }),
            );
        },

        getScrollbarGeometries() {
            return scrollbarGeometries(ctx);
        },

        getParamBlockHitRects() {
            return state.blockHitRects;
        },

        reclamp() {
            if (state.disposed) return;
            scroll.reclamp();
        },

        getGlStatus() {
            return {
                active: state.glProgram !== null,
                failureReason: state.glFailureReason,
                keyboardInstanceCount: state.glAxisUploadedCount,
                gridSpec: data().grid ?? null,
                gridInstanceCount: state.glUploadedCount,
                paramBlockCount: state.glBlockUploadedCount,
                paramBlockSpecBlocks: data().paramBlocks?.blocks.length ?? 0,
                paramBlockSpec: data().paramBlocks ?? null,
                // 本帧实际用于几何的视口（**解析后**的值，不是快照）。
                //
                // 【为什么必须暴露解析结果】`gridSpec` 是面板写下的输入快照，
                // 而几何用的是从它 + 内核真值解析出的实时视口。两者在竖向缩放 /
                // 竖向滚动时会**分叉**，而分叉只体现在像素上、极难归因（曾出现
                // "缩放后留空白带"这类问题）。有了这一项，验证可以直接断言
                // "几何用的是实时 span"，不必从像素反推。
                liveView: liveGridView(ctx, data().grid),
            };
        },

        invalidate() {
            if (state.disposed) return;
            invalidateFull();
        },

        invalidatePlayhead() {
            if (state.disposed) return;
            // 卸载后无需自查：`dispose` 会 `loop.stop()`，其后的 `invalidate()`
            // 因 `running === false` 不再调度（与 timeline host 同一约定）。
            state.playheadOnlyFrame = true;
            loop.invalidate();
        },

        paintNow() {
            if (state.disposed) return;
            loop.flush();
        },

        dispose() {
            if (state.disposed) return;
            state.disposed = true;
            for (let i = state.teardown.length - 1; i >= 0; i -= 1) {
                state.teardown[i]();
            }
            state.teardown.length = 0;
            // GL 资源最后释放：program 持有 VAO / buffer / shader，漏掉会随
            // 反复挂载（StrictMode 双挂载 / HMR）累积并最终耗尽上下文。
            // 与上下文恢复共用同一份释放清单（`recreateGlResources` 的前置步骤）。
            disposeGlResources(state);
            state.glHandle = null;
            state.glAxisHandle = null;
            state.glOverlayHandle = null;
        },
    };
}

/**
 * 登记尺寸 / 可见性 / 停靠搬回 / DPR 变化的订阅（全部走完整失效）。
 *
 * @param ctx 宿主上下文。
 */
function installViewportObservers(ctx: PianoRollHostContext): void {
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
 * 绘制 GL 场景层。
 *
 * 流程：尺寸同步 → 清屏 → 几何变化时 `render` 全量上传，否则 `repaint` 只更新
 * 视口原点。
 *
 * 【为什么视口原点恒为 (0, 0)】横向网格线**横跨整个视口**、与滚动位置无关
 * （Canvas2D 路径就是 `moveTo(0, y) → lineTo(w, y)`）；竖向网格线的 y 同样是
 * 在视口坐标里算好的（见 `rebuildGlGeometry` 传 `heightPx = viewportHeightPx`）。
 * 因此网格几何**本就是视口坐标**，不能再减视口原点——减了会把整组线按滚动量
 * 平移，表现为"参数编辑器左侧有一条与滚动量同宽的空白带"（实测静置时左侧
 * 200px 没有网格线，恰好等于同步偏移量）。
 *
 * 特殊说明：这**不**违反"滚动零重建"——恰恰相反：几何是视口坐标，滚动时
 * 既不需要重建几何、也不需要改 uniform，是真正的零成本滚动。后续把曲线等
 * **内容坐标**图层搬上 GL 时，才需要用到视口原点平移。
 */
function drawGlScene(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    if (s.glHandle === null || s.glProgram === null) return;
    const target = s.glHandle.resize(s.viewportWidthPx, s.viewportHeightPx, readDevicePixelRatio());
    s.glHandle.clear();
    if (s.glUploadedCount === 0) return;
    if (s.glGeometryUploaded) {
        s.glProgram.repaint(target, 0, 0);
    } else {
        s.glProgram.render(s.glInstances, s.glUploadedCount, target, 0, 0);
        s.glGeometryUploaded = true;
    }
}

/**
 * 绘制**选区块**（在曲线之下）。
 *
 * 流程：读镜像的选区时间段 → 投影成视口矩形实例（整高填充 + 四条 1px 边框）
 * → 写入实例缓冲 → 一次 `render` 上传并绘制。
 *
 * 【为什么必须排在 `drawGlCurves` 之前】层序契约：选区在曲线之下。GL 的
 * `INSTANCE_MODE_FLAT` 与折线共用同一个帧缓冲，按 draw call 顺序合成，因此
 * "先画选区、再画曲线"就得到与迁移前 Canvas2D 完全一致的层序。反过来（或让
 * 选区块留在 Canvas2D 主画布上）会让 8% 的蓝填充盖住曲线——这正是用户报告的
 * "未选中的参数线被染色"。
 *
 * 【为什么在清屏之后调用】`drawGlScene` 会 `clear()`（画布是按 draw call 顺序
 * 累积的），因此本层必须排在它之后；`draw()` 里的调用顺序即最终层序。
 */
function drawGlSelectionBand(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    if (s.glSelectionProgram === null || s.glHandle === null) return;
    const band = ctx.data().selectionBand;
    const axis = currentAxis(ctx);
    s.glSelectionUploadedCount = 0;
    if (band === null || band === undefined || band.spansSec.length === 0) return;

    const items = buildSelectionBandInstances({
        axis,
        viewportHeightPx: s.viewportHeightPx,
        spansSec: band.spansSec,
        fillRgba: band.fillRgba,
        borderRgba: band.borderRgba,
    });
    if (items.length === 0) return;

    const needed = items.length * CLIP_INSTANCE_FLOATS;
    if (s.glSelectionInstances.length < needed) s.glSelectionInstances = new Float32Array(needed);
    for (let index = 0; index < items.length; index += 1) {
        writeFlatInstance(s.glSelectionInstances, index, items[index]);
    }
    s.glSelectionUploadedCount = items.length;

    const target = s.glHandle.resize(s.viewportWidthPx, s.viewportHeightPx, readDevicePixelRatio());
    s.glSelectionProgram.render(s.glSelectionInstances, s.glSelectionUploadedCount, target, 0, 0);
}

/**
 * 绘制参数块层（选区块之后、曲线之前）。
 *
 * 块是实心音符：先画圆角填充 / 顶部高光，再画 1px 描边，曲线最后压上。
 * 几何与曲线共用本帧实时值域与 live 曲线，因此滚动、缩放、拖动、绘制
 * 都不会让块落后一帧。逐块布局（代表值、中心 y、吸附矩形、视口剔除）见
 * `resolveParamBlockLayout`。
 */
function drawGlParamBlocks(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    s.glBlockUploadedCount = 0;
    s.glBlockTextQuads = [];
    s.blockHitRects = [];
    if (ctx.data().paramBlocksVisible === false) return;
    if (s.glSelectionProgram === null || s.glHandle === null) return;
    const renderFrame = ctx.data().paramEditorFrame;
    const spec = renderFrame ? renderFrame.blocks : ctx.data().paramBlocks;
    const target = s.glHandle.resize(s.viewportWidthPx, s.viewportHeightPx, readDevicePixelRatio());
    if (spec === null || spec === undefined) return;
    if (spec.blocks.length === 0) return;
    const layout = resolveParamBlockLayout({
        spec,
        renderFrame,
        samples: ctx.data().paramBlockSamples ?? null,
        liveView: ctx.data().valueViewport ?? null,
        axis: currentAxis(ctx),
        viewportHeightPx: s.viewportHeightPx,
        gridValueToY: ctx.data().grid?.valueToY,
    });
    s.blockHitRects = layout.hitRects;
    const drawableBlocks = layout.drawableBlocks;
    const scene = buildParamBlockScene({
        axis: currentAxis(ctx),
        viewportHeightPx: s.viewportHeightPx,
        blocks: drawableBlocks,
        borderRgba: spec.borderRgba,
        selectedRgba: spec.selectedRgba,
        groupedRgba: spec.groupedRgba,
        labelRgba: spec.labelRgba,
        selectedLabelRgba: spec.selectedLabelRgba,
        fillRgba: spec.fillRgba,
        selectedFillRgba: spec.selectedFillRgba,
        groupedFillRgba: spec.groupedFillRgba,
        topHighlightRgba: spec.topHighlightRgba,
        handleRgba: spec.selectedRgba,
        transitionRgba: spec.transitionRgba,
        transitionPointRgba: spec.transitionPointRgba,
        transitionPointRadiusPx: spec.transitionPointRadiusPx,
        topHighlightPx: spec.topHighlightPx,
        cornerRadiusPx: spec.cornerRadiusPx,
    });
    const items = scene.items;
    s.glBlockTextQuads = s.mainGlyphSurface?.build(scene.labels) ?? [];
    if (items.length === 0 && scene.fills.length === 0) return;
    const needed =
        (items.length + scene.fills.length + scene.highlights.length + scene.handles.length) *
        CLIP_INSTANCE_FLOATS;
    if (s.glBlockInstances.length < needed) s.glBlockInstances = new Float32Array(needed);
    // 先填充、再边框：音符块的底必须是圆角柔色，边框最后压在上面。
    let writeIndex = 0;
    for (const fill of scene.fills) {
        writeBoxFillInstance(s.glBlockInstances, writeIndex, fill);
        writeIndex += 1;
    }
    for (const highlight of scene.highlights) {
        writeBoxFillInstance(s.glBlockInstances, writeIndex, highlight);
        writeIndex += 1;
    }
    for (const item of items) {
        writeFlatInstance(s.glBlockInstances, writeIndex, item);
        writeIndex += 1;
    }
    for (const handle of scene.handles) {
        writeBoxFillInstance(s.glBlockInstances, writeIndex, handle);
        writeIndex += 1;
    }
    s.glBlockUploadedCount = writeIndex;
    s.glSelectionProgram.render(s.glBlockInstances, s.glBlockUploadedCount, target, 0, 0);
    /*
     * 过渡曲线与常规曲线共用 polyline program：一次上传、一次 draw call，
     * 且与块在同一帧里投影。端点点已在上面作为圆角实例画出。
     */
    if (s.glCurveProgram !== null) {
        const color = spec.transitionRgba;
        if (color !== undefined) {
            for (const points of scene.transitions) {
                if (points.length < 2) continue;
                const vertices = buildPolylineVertices({
                    points,
                    lineWidth: 1.5,
                    miterLimit: 10,
                });
                if (vertices.length === 0) continue;
                s.glCurveProgram.draw({
                    vertices,
                    vertexCount: vertices.length / 4,
                    target,
                    viewOriginX: 0,
                    viewOriginY: 0,
                    halfWidthPx: 0.75,
                    color,
                    aaWidthPx: 1 / readDevicePixelRatio(),
                    dash: null,
                });
            }
        }
    }
    if (s.mainGlyphSurface !== null && s.glBlockTextQuads.length > 0) {
        s.mainGlyphSurface.render(s.glBlockTextQuads, target, 0, 0, s.glHandle.gl);
    }
}

/**
 * 绘制曲线图层（阶段 3）。
 *
 * 流程：逐层投影采样值 → **按设备像素列抽稀** → 构建折线顶点 → 一次 upload + draw call。
 *
 * 【为什么每帧重建】滚动/缩放会改变**每个点**的视口 x，因此曲线层没有像网格层
 * 那样的"零重建"路径——这是它与静态图层的本质区别。
 *
 * 【为什么必须抽稀（实测依据）】取数侧 `stride = 1`（200 点/秒）不可改——编辑路径
 * 依赖全分辨率（`selectionEditData` 的零 IPC 快路径要求 `stride === 1`）。于是最小
 * 缩放（4 px/s，视口覆盖 466 秒）下视口内有 ~93,200 个采样点，却只有 3,728 个设备
 * 像素列，**每列 25 个点渲染在同一个像素上**。这些点全额进入几何构建：
 *
 * | | 点数 | 顶点数 | 每帧成本 |
 * |---|---|---|---|
 * | 抽稀前 | 213,595 | 1,922,315（30 MB） | 32 ms |
 * | 抽稀后 | ~22,000 | ~200,000（3 MB） | ~3 ms |
 *
 * 抽稀按列保留 y 的 min/max，因此**不丢包络**（曲线折返的极值仍在）；弧长取自
 * 原始序列，虚线相位不会漂移。详见 `polylineDecimation` 的精度契约。
 *
 * 特殊说明 1：绘制顺序即数组顺序（后画的在上），因此**面板必须按期望的层序**
 * 提供图层：参考线/检测/副参数在下，原始/编辑曲线在中，选区高亮/剪贴板在上。
 * 这与 Canvas2D 路径的调用顺序一一对应。
 *
 * 特殊说明 2：`u_viewOrigin` 传 (0, 0)——投影函数已用 `axis.secToViewportPx`
 * 减去了 scrollLeft，所以几何本身就是**视口坐标**，与网格/键盘层同一约定。
 *
 * 特殊说明 3：抗锯齿宽度取 `1/dpr`（1 个设备像素），与 Canvas2D 的边缘过渡
 * 尺度一致；`u_halfWidth` 取线宽的一半（**不含**几何的 AA 余量）。
 */
function drawGlCurves(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    if (s.glCurveProgram === null || s.glHandle === null) return;
    const layers = ctx.data().paramEditorFrame?.curves ?? ctx.data().curves;
    if (layers === null || layers === undefined || layers.length === 0) return;

    const target = s.glHandle.resize(s.viewportWidthPx, s.viewportHeightPx, readDevicePixelRatio());
    const dpr = readDevicePixelRatio();
    const axis = currentAxis(ctx);

    for (const layer of layers) {
        // 每条图层用自己的投影（副参数值域与主参数不同，见 spec 说明）。
        const valueToY = layer.valueToY;
        // 三种投影的时间基准不同（见 `PianoRollCurveLayer.projection` 说明）：
        // Clip 源音高参考线按工程帧 `startFrame + i`，剪贴板预览锚定选区起点，
        // 其余按 `startFrame + i × stride`。混用会造成平移。
        //
        // 虚线相位（`dashPhasePx`）：只有 `"curve"` 投影（原始参数线是唯一
        // 的虚线用户）由投影给出锚在**数据**上的相位 —— 相位 = 首个可见点
        // 相对曲线起点的内容坐标距离，滚动时不变，虚线跟着内容走而不是在
        // 屏幕上原地重排（"蠕动"）。Clip / 剪贴板投影的子路径起点本身就是
        // 数据锚定的（startFrame / selStartSec），无需补偿。
        let points: CurvePoint[];
        let dashPhasePx = 0;
        if (layer.projection === "clip") {
            points = projectClipPitchPoints({
                values: layer.values,
                startFrame: layer.startFrame,
                frameCount: layer.frameCount ?? Number.POSITIVE_INFINITY,
                sampleStartIndex: layer.curveSampleStartIndex ?? 0,
                framePeriodMs: layer.framePeriodMs,
                axis,
                valueToY,
            });
        } else if (layer.projection === "clipboard") {
            points = projectClipboardPreviewPoints({
                values: layer.values,
                param: layer.param,
                framePeriodMs: layer.framePeriodMs,
                selStartSec: layer.clipboardStartSec ?? 0,
                selEndSec: layer.clipboardEndSec ?? 0,
                axis,
                valueToY,
            });
        } else {
            const projected = projectCurvePoints({
                values: layer.values,
                param: layer.param,
                startFrame: layer.startFrame,
                stride: layer.stride,
                framePeriodMs: layer.framePeriodMs,
                axis,
                valueToY,
            });
            points = projected.points;
            dashPhasePx = projected.dashPhasePx;
        }
        if (points.length < 2) continue;

        // 按设备像素列抽稀（见上方"为什么必须抽稀"）。
        const reduced = decimatePolylinePoints({
            points,
            dpr,
            viewportWidthPx: s.viewportWidthPx,
        });
        if (reduced.points.length < 2) continue;

        const vertices = buildPolylineVertices({
            points: reduced.points,
            lineWidth: layer.lineWidthPx,
            // 与 Canvas2D 的默认 lineJoin="miter" + 默认 miterLimit=10 一致
            // （本工程从未设置过 lineJoin，见 Phase 3 计划的 R2）。
            miterLimit: 10,
            // 抽稀后必须用**原始**弧长推进虚线相位，否则图案会随缩放漂移。
            alongOverride: reduced.along ?? undefined,
        });
        if (vertices.length === 0) continue;

        s.glCurveProgram.draw({
            vertices,
            vertexCount: vertices.length / 4,
            target,
            viewOriginX: 0,
            viewOriginY: 0,
            halfWidthPx: layer.lineWidthPx / 2,
            color: layer.rgba,
            aaWidthPx: 1 / dpr,
            dash: layer.dash ?? null,
            dashPhasePx,
            clipRect: layer.clipRect ?? null,
        });
    }
}

/**
 * 绘制动态叠加层。
 *
 * 特殊说明：视口原点恒为 (0, 0)——几何本就是视口坐标（见
 * `rebuildOverlayGeometry`）。每帧都重建几何：实例数只有 1~3 个，重建成本
 * 远低于"判断是否需要重建"的复杂度；而清屏范围是**空画布**，与曲线层无关。
 */
function drawGlOverlay(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    if (s.glOverlayHandle === null || s.glOverlayProgram === null) return;
    const target = s.glOverlayHandle.resize(
        s.viewportWidthPx,
        s.viewportHeightPx,
        readDevicePixelRatio(),
    );
    s.glOverlayHandle.clear();
    if (s.glOverlayUploadedCount === 0) return;
    s.glOverlayProgram.render(s.glOverlayInstances, s.glOverlayUploadedCount, target, 0, 0);
}

/**
 * 绘制键盘轴 GL 层。
 *
 * 流程：尺寸同步 → 清屏 → 先画几何（键体 / 刻度线，`sdfBox` program）→
 * 再画文字（字形 program，覆盖在几何之上）。
 *
 * 【已知的亚像素差异】文字位置与 Canvas2D 相差至多 **0.5 个设备像素**（纵向）。
 * 原因是图集槽位是整数像素对齐的：字形在槽内按整数设备像素光栅化，而
 * `middle` 基准给出的槽位顶部可能是分数设备像素，采样时无法落在半像素上。
 * 实测 9px / bold 9px（白键与 C 音名）**完全一致**，8px（黑键音名）与 10px
 * （刻度标签）各差 0.5 设备像素，肉眼不可见。这是图集方案的固有量化误差，
 * 不通过"按字号查表偏移"去修——那会把像素级的栅格巧合固化成规则。
 *
 * 特殊说明 1：视口原点恒为 (0, 0)——键盘与刻度的几何、文字都是轴列视口坐标
 * （`valueToY` 直接给出视口 y，x 从轴列左缘起算），与网格层同一约定。
 *
 * 特殊说明 2：两个 program 交替使用时必须各自重新设置绘制状态（混合 / VAO），
 * 因为 program 的 `render` 内部会绑定自己的 VAO。此处按"几何 → 文字"固定顺序，
 * 不交错，避免状态互相污染。
 */
function drawGlKeyboard(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    if (s.glAxisHandle === null) return;
    // 画布比绘图区高 `AXIS_TICK_LABEL_DESCENT_PX`：最下方刻度标签是
    // `middle` 基准、锚在绘图区下边缘上，需要这点高度才画得完整
    //（见该常量的说明）。刻度/键体的投影仍按 `viewportHeightPx` 计算，
    // 因此它们的屏幕位置逐像素不变。
    const target = s.glAxisHandle.resize(
        s.axisWidthPx,
        s.viewportHeightPx + AXIS_TICK_LABEL_DESCENT_PX,
        readDevicePixelRatio(),
    );
    s.glAxisHandle.clear();

    // ① 几何层（键体 / 刻度线）
    if (s.glAxisProgram !== null && s.glAxisUploadedCount > 0) {
        if (s.glAxisGeometryUploaded) {
            s.glAxisProgram.repaint(target, 0, 0);
        } else {
            s.glAxisProgram.render(s.glAxisInstances, s.glAxisUploadedCount, target, 0, 0);
            s.glAxisGeometryUploaded = true;
        }
    }

    // ② 文字层
    if (s.axisGlyphSurface !== null && s.glTextQuads.length > 0) {
        s.axisGlyphSurface.render(s.glTextQuads, target, 0, 0, s.glAxisHandle.gl);
    }
}

/**
 * 更新两条滚动条 thumb 的几何（值变化才写 DOM）。
 *
 * @param view 当前视口真值（仅用于去重判定，几何经 `scrollbarGeometries` 统一计算）。
 */
function updateScrollbars(ctx: PianoRollHostContext, view: TimelineViewportState): void {
    const { hScrollbarThumb, vScrollbarThumb, hScrollbarTrack, vScrollbarTrack } = ctx.args;
    const s = ctx.state;
    void view;
    const geometries = scrollbarGeometries(ctx);

    const horizontal = geometries.horizontal;
    const horizontalKey = `${horizontal.scrollable ? 1 : 0}|${Math.round(
        horizontal.thumbLengthPx,
    )}|${Math.round(horizontal.thumbStartPx)}`;
    if (horizontalKey !== s.lastHThumbKey) {
        s.lastHThumbKey = horizontalKey;
        hScrollbarThumb.style.width = `${Math.max(0, horizontal.thumbLengthPx)}px`;
        hScrollbarThumb.style.transform = `translateX(${Math.max(0, horizontal.thumbStartPx)}px)`;
        hScrollbarThumb.style.display = horizontal.scrollable ? "block" : "none";
        // 轨道交互随可滚动性启停：不可滚动时透明的轨道仍会拦截下方指针
        // 事件（与时间轴同一问题与修法，见 timelineKernelHost 的说明）。
        if (hScrollbarTrack) {
            hScrollbarTrack.style.pointerEvents = horizontal.scrollable ? "auto" : "none";
        }
    }

    const vertical = geometries.vertical;
    const verticalKey = `${vertical.scrollable ? 1 : 0}|${Math.round(
        vertical.thumbLengthPx,
    )}|${Math.round(vertical.thumbStartPx)}`;
    if (verticalKey !== s.lastVThumbKey) {
        s.lastVThumbKey = verticalKey;
        vScrollbarThumb.style.height = `${Math.max(0, vertical.thumbLengthPx)}px`;
        vScrollbarThumb.style.transform = `translateY(${Math.max(0, vertical.thumbStartPx)}px)`;
        vScrollbarThumb.style.display = vertical.scrollable ? "block" : "none";
        // 同水平条：不可滚动时轨道放行指针事件。
        if (vScrollbarTrack) {
            vScrollbarTrack.style.pointerEvents = vertical.scrollable ? "auto" : "none";
        }
    }
}

/**
 * 把捕获带写进容器：**逐段**一个 div，池化复用。
 *
 * 【为什么要池化而不是每帧重建】这条路径在**每一帧提交**里都会跑（录制推进时带子
 * 必须跟着走）。每帧 `innerHTML = ""` + 重建会让 DOM 抖动、也让浏览器反复分配。
 * 池子只在段数变化时增删，稳定时只写 transform / width。
 *
 * 【为什么只写 transform】宽度与位移分开写（transform + width）与播放头线同一约定：
 * 位移走合成层，不触发重排。
 */
function syncCaptureBands(
    ctx: PianoRollHostContext,
    container: HTMLElement,
    bands: readonly { readonly startSec: number; readonly endSec: number }[] | null,
    view: TimelineViewportState,
    drawingScrollLeft: number,
): void {
    const viewportWidthPx = ctx.state.viewportWidthPx;
    const rects =
        bands === null || viewportWidthPx <= 0
            ? []
            : bands
                  .map((band) =>
                      captureBandGeometry({
                          startSec: band.startSec,
                          endSec: band.endSec,
                          pxPerSec: view.pxPerSec,
                          scrollLeftPx: drawingScrollLeft,
                          viewportWidthPx,
                          dpr: readDevicePixelRatio(),
                      }),
                  )
                  .filter((rect) => rect.visible);
    const children = container.children;
    while (children.length < rects.length) {
        const band = document.createElement("div");
        band.setAttribute("data-capture-band", "");
        band.style.cssText =
            "position:absolute;left:0;bottom:0;height:4px;background:var(--qt-danger-border);opacity:0.55;pointer-events:none;will-change:transform;";
        container.appendChild(band);
    }
    while (children.length > rects.length) {
        children[children.length - 1].remove();
    }
    for (let index = 0; index < rects.length; index += 1) {
        const element = children[index] as HTMLElement;
        const rect = rects[index];
        const transform = "translateX(" + rect.left + "px)";
        if (element.style.transform !== transform) element.style.transform = transform;
        const width = rect.width + "px";
        if (element.style.width !== width) element.style.width = width;
    }
}

/**
 * 把视口写到需要跟随的 DOM（标尺内容层 / 背景网格）。
 *
 * 【为什么必须传绘制坐标，而不是内核视口值】
 * `view.scrollLeft` 是**原生坐标**；而标尺刻度、网格线、画布、波形全都按
 * **绘制坐标**（原生 − 同步偏移）布局。同一帧里 `currentAxis()`（投影）、
 * `onFrame`（面板绘制）与量化提交三处都做了这个减法，本函数曾是**唯一**漏掉的
 * 一处——于是标尺按绘制坐标平移、网格却按原生坐标绘制，两者整整差一个偏移量，
 * 只在开启「同步时间轴视图」（偏移非零）时可见。
 *
 * 实测（偏移 200、原生 0）：标尺内容坐标 0 落在屏幕 x **256**（与时间轴内容
 * 坐标 0 重合），网格内容坐标 0 落在屏幕 x **56**。用户报告为"标尺和底下网格线
 * 对不齐"。
 *
 * 特殊说明：面板 `applyScrollLayers` 写的是**同两个图层**（宿主模式下它经
 * `onFrame` 提交）。两者口径必须一致，否则"最后一次写入者获胜"——标尺由本函数
 * （去重后不再写）与面板各写一次，网格由 `BackgroundGrid` 按自身 key 去重、
 * 每次都采纳最后一次调用，口径不同就会出现"一个对一个错"。
 *
 * @param view 当前视口真值（原生坐标）。
 */
function syncDom(ctx: PianoRollHostContext, view: TimelineViewportState): void {
    const { sync } = ctx.args;
    const s = ctx.state;
    // 绘制坐标：与 currentAxis / onFrame / 量化提交同一口径（见上方说明）。
    const drawingScrollLeft = view.scrollLeft - horizontalOffsetPx(ctx.args);
    const ruler = sync?.rulerContent?.() ?? null;
    // 平移量吸附到设备像素（见 `rulerLayerTranslatePx`）：本内核的帧循环用的是
    // **未吸附**的 `scroll.get()`，若不在这里吸附，层原点的小数部分会让标尺里每
    // 一条 1 物理像素的竖线被抗锯齿 —— 系统缩放率 > 1 时粗细不一。
    const rulerTranslate = rulerLayerTranslatePx(drawingScrollLeft, readDevicePixelRatio());
    if (ruler != null && shouldWrite(rulerTranslate, s.lastRulerTranslateX)) {
        s.lastRulerTranslateX = rulerTranslate;
        ruler.style.transform = `translateX(${-rulerTranslate}px)`;
    }

    // 标尺播放头线：与 GL 播放头**同源同帧**（见 `rulerPlayheadLine` 的说明）。
    //
    // 吸附方式刻意与 GL 一致：先在**视口坐标**吸附，再换算回内容坐标。标尺线
    // 所在的层会被平移 `-drawingScrollLeft`（可能是小数），若改在内容坐标吸附，
    // 落点会与 GL 差最多一个设备像素；先吸附再回算则两条线逐设备像素重合。
    // 捕获带：与标尺/播放头**同源同帧**（见 `captureBand` 的说明）。
    //
    // 【为什么放在 syncDom 里】这个函数在**每一帧提交**都会跑（包括"只画叠加层"
    // 的播放帧），所以录制推进时带子也会跟着走，不需要额外的失效入口。
    const captureBands = sync?.captureBands?.() ?? null;
    if (captureBands !== null) {
        syncCaptureBands(
            ctx,
            captureBands,
            ctx.data().overlay?.captureBands ?? null,
            view,
            drawingScrollLeft,
        );
    }

    const playheadSec = ctx.data().overlay?.playheadSec;
    // 元素**现读**（见 `PianoRollKernelDomSync` 的说明）：标尺可能晚于宿主挂载。
    const rulerPlayheadLine = sync?.rulerPlayheadLine?.() ?? null;
    const rulerPlayheadHead = sync?.rulerPlayheadHead?.() ?? null;
    // 竖线与倒三角**任一存在**都要写：三角的写入绝不能挂在竖线的分支里
    // （竖线被去重跳过 / 元素缺失时，三角会一起失联）。
    if (
        (rulerPlayheadLine != null || rulerPlayheadHead != null) &&
        playheadSec != null &&
        Number.isFinite(playheadSec)
    ) {
        // 左缘取与 GL 主体播放头**同一个函数**（`playheadLineLeftPx`），且同为
        // **视口坐标** —— 标尺线现在位于内容平移层之外（见 `TimeRuler` 的说明），
        // 因此不再需要加回层平移，也不再受小数平移的抗锯齿影响。
        //
        // 轴由**本帧传入的 `view`** 构造，而不是再调一次 `currentAxis()`：后者会
        // 重新读一次 `scroll.get()`，多一次快照就多一个"与 GL 不同帧"的机会。
        const axis = createTimelineAxis({
            pxPerSec: view.pxPerSec,
            scrollLeftPx: drawingScrollLeft,
            viewportWidthPx: s.viewportWidthPx,
            dpr: readDevicePixelRatio(),
        });
        const viewportX = playheadLineLeftPx(axis, playheadSec);
        // 各占一个槽位：一个元素被去重跳过不会牵连另一个。
        s.playheadWriter.writeLeft("rulerLine", rulerPlayheadLine, viewportX);
        s.playheadWriter.writeLeft("rulerHead", rulerPlayheadHead, viewportX);
    }
    // 网格层自带重绘节流（`BackgroundGrid` 内部判定），这里只需转交绘制坐标。
    const gridLayer = sync?.gridLayer?.() ?? null;
    if (gridLayer != null) {
        invokeGridRedrawHandler(gridLayer, drawingScrollLeft);
    }
}

/**
 * 帧提交：面板绘制 → GL 场景层 → 滚动条几何 → DOM 同步 → 量化提交。
 *
 * 特殊说明 1（GL 与 Canvas2D 的画序无关观感）：两个层是**兄弟画布**，靠 DOM
 * 层级叠放（GL 在下、Canvas2D 在上），因此先画谁不影响最终像素。
 *
 * 特殊说明 2（**为什么面板绘制必须排在曲线 GL 之前**）：曲线层的数据是面板在
 * `onFrame` → `applyScrollLayers` → `drawRef.current()` 里**就地写入**
 * `data().curves` 的（见 `buildCurveLayers`）。若先执行 `drawGlCurves()`，
 * 它读到的永远是**上一帧**的图层列表——首帧更是空数组，于是「刚打开时曲线
 * 完全不显示，直到发生一次滚动才出现」。这个顺序是有数据依赖的，不能调换。
 */
function drawFrame(ctx: PianoRollHostContext): void {
    const { onFrame, onScrollTopFrame, onScrollLeftFrame, onScrollLeftCommit } = ctx.args;
    const s = ctx.state;
    if (s.disposed) return;
    const view = ctx.scroll.get();

    // 竖向逐帧上报（见 `onScrollTopFrame` 说明）：面板据此**正向**刷新值域
    // 视口 ref，从而不再依赖原生 `scroll` 事件的反向回写（那是镜像回声的来源）。
    //
    // 【必须在 onFrame 之前】面板的绘制（曲线投影 / 命中测试 / `valueToY`）读的
    // 就是这些 ref。放在 `onFrame` 之后会让画面慢一帧，竖向拖动时表现为
    // 「内容追着指针走但永远差一点」——与我们要修的手感问题同源。
    // 与横向同一约定：只做赋值，不进 React。
    if (onScrollTopFrame !== undefined && view.scrollTop !== s.lastFrameScrollTop) {
        s.lastFrameScrollTop = view.scrollTop;
        onScrollTopFrame(view.scrollTop);
    }

    // 面板帧提交：写 DOM / Canvas2D，并**填充本帧的曲线图层描述符**。
    // 必须在曲线 GL 之前（见上方特殊说明 2）。
    //
    // 【即使本帧只画叠加层也要跑】`onFrame` 负责刷新本帧的图层描述符与
    // DOM/Canvas2D 侧内容；叠加层要用到 `data().overlay`，跳过它会让播放头
    // 读到上一帧的描述符。它本身不做曲线几何重建（那是 `drawGlCurves` 的事）。
    onFrame?.(currentAxis(ctx));

    // 【本帧只需叠加层？】`invalidatePlayhead()` 置位、`draw()` 读取后立即复位。
    // 播放头前进不改变曲线几何（几何是视口坐标，视口没动），因此这些图层可以
    // 整层跳过 —— GL 画布保留上一帧内容，与 timeline host 的 `invalidatePlayhead`
    // 同一机制。见接口处 `invalidatePlayhead` 的说明。
    //
    // 【完整失效必须赢过播放头的置位】播放期间共享视觉时钟每帧调用
    // `invalidatePlayhead()`，且它先于本循环的帧回调执行（时钟在 tick 末尾
    // 重新注册，见 `fullFramePending` 的注释）。单布尔的 `playheadOnlyFrame`
    // 后写者胜 —— 没有 `fullFramePending` 闩锁，帧间到达的完整失效会被时钟
    // 置位覆盖并随本帧消费，GL 各层在播放停止前一直显示旧内容。
    const playheadOnly = s.playheadOnlyFrame && !s.fullFramePending;
    s.playheadOnlyFrame = false;
    s.fullFramePending = false;

    // GL 几何重建：只在内容签名变化时做（滚动 / 播放不触发重建）。
    if (!playheadOnly && s.glProgram !== null) {
        const spec = ctx.data().grid;
        const signature = gridSignature(ctx, spec);
        if (signature !== s.lastGridSignature) {
            s.lastGridSignature = signature;
            rebuildGlGeometry(ctx, spec);
        }
        drawGlScene(ctx);
    }

    // 键盘 / 数值轴 GL 层：与网格共用同一份 spec，但几何与画布独立。
    if (!playheadOnly && s.glAxisProgram !== null) {
        // dpr 变化（浏览器缩放 / 换显示器）必须整体重建字形图集：字形位图与
        // 物理像素一一对应，旧图集在新 dpr 下会被采样成模糊字形。图集换了，
        // 文字四边形的度量也随之改变，故作废键盘签名强制重走重建分支。
        const currentDpr = readDevicePixelRatio();
        if (currentDpr !== s.glyphAtlasDpr) {
            s.glyphAtlasDpr = currentDpr;
            s.mainGlyphSurface?.dispose();
            s.mainGlyphSurface = s.glHandle !== null ? createSurfaceFor(ctx, s.glHandle.gl) : null;
            s.axisGlyphSurface?.dispose();
            s.axisGlyphSurface =
                s.glAxisHandle !== null ? createSurfaceFor(ctx, s.glAxisHandle.gl) : null;
            s.glTextQuads = [];
            s.glBlockTextQuads = [];
            s.lastKeyboardSignature = "";
        }
        const spec = ctx.data().grid;
        const signature = keyboardSignature(ctx, spec);
        if (signature !== s.lastKeyboardSignature) {
            s.lastKeyboardSignature = signature;
            // pitch 走键盘几何，其余走数值轴刻度线；两者互斥。
            if (spec !== null && spec !== undefined && spec.kind === "pitch") {
                rebuildKeyboardGeometry(ctx, spec);
            } else {
                rebuildAxisMarkGeometry(ctx, spec);
            }
            // 文字只随几何一起重建（位置由几何决定，几何没变则文字也没变）。
            s.glTextQuads = s.axisGlyphSurface?.build(collectAxisTextRequests(ctx, spec)) ?? [];
        }
        drawGlKeyboard(ctx);
    }

    // 选区块层（**必须在曲线之前**）：它是曲线之下的半透明底色。见
    // `drawGlSelectionBand` 与 `PianoRollSelectionBandSpec` 的层序说明。
    if (!playheadOnly && s.glSelectionProgram !== null) {
        drawGlSelectionBand(ctx);
    }

    // 曲线层（阶段 3）：在网格之上、播放头之下。
    //
    // 【什么时候才重建几何】曲线的几何是**视口坐标**（`drawGlCurves` 里
    // `u_viewOrigin` 传 (0,0)），所以滚动 / 缩放确实会改变它 —— 但那两件事都会
    // 走 `invalidateFull()`（滚动订阅 / 尺寸 / dpr / 面板的 `invalidate()`）。
    // 播放头前进**不**改变视口，因此 `invalidatePlayhead()` 的那些帧整层跳过，
    // 画布保留上一帧的曲线内容。原实现无条件重建，等于每播放帧白做约 20 万
    // 顶点的投影 + 抽稀 + 顶点构建（约 3 MB 分配）。
    if (!playheadOnly && (s.glCurveProgram !== null || ctx.data().paramBlocks != null)) {
        // 块与曲线共用同一帧提交：块先画（作为曲线的底色），曲线最后压上。
        ensureBlockViewport(ctx);
        // 正确层序：块是曲线下的实心底色，曲线最后覆盖上缘。
        drawGlParamBlocks(ctx);
        drawGlCurves(ctx);
    }

    // 动态叠加层（选区块 + 播放头）：每帧重建 + 绘制，但它清的是**空画布**，
    // 与曲线层无关——这正是播放帧不再重绘曲线的关键。
    if (s.glOverlayProgram !== null) {
        rebuildOverlayGeometry(ctx);
        drawGlOverlay(ctx);
    }

    updateScrollbars(ctx, view);
    syncDom(ctx, view);

    // 逐帧回报：把真值交给面板去广播共享视口。无条件调用（不做步长判定）——
    // 广播侧自己带变化判定（≥0.5px 才写），而漏报会让时间轴停在旧位置上。
    // 见 `onScrollLeftFrame` 的说明。
    //
    // 【为什么减偏移】`scroll.get()` 是**原生坐标**；面板对外（含共享视口换算
    // `timelineViewportStateToNative`）一律用**绘制坐标**。开启同步时两者相差
    // 整个偏移，直接上报会把时间轴推到一个偏了偏移量的位置。
    if (onScrollLeftFrame !== undefined) {
        onScrollLeftFrame(view.scrollLeft - horizontalOffsetPx(ctx.args));
    }

    // 量化提交：标尺的刻度范围由 React 按视口计算，不同步就会出现「滚动后
    // 刻度消失」。按步长提交保证 React 不进滚动热路径。
    if (onScrollLeftCommit !== undefined) {
        if (shouldWrite(view.scrollLeft, s.lastCommittedScrollLeft, SCROLL_COMMIT_STEP_PX)) {
            s.lastCommittedScrollLeft = view.scrollLeft;
            onScrollLeftCommit(view.scrollLeft);
        }
    }
}

/**
 * 登记自绘滚动条（拖 thumb / 点轨道翻页）与竖向键盘滚动的监听。
 *
 * @param ctx 宿主上下文。
 */
function installScrollbarInput(ctx: PianoRollHostContext): void {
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
