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
 *   块布局 `pianoRollHostBlockLayout`、滚动条 `pianoRollHostScrollbars`、GL 图层绘制
 *   `pianoRollHostLayers`、帧提交 `pianoRollHostFrame`、DOM 同步 `pianoRollHostDomSync`、
 *   输入与环境监听 `pianoRollHostInput`。
 */

import { createRenderLoop } from "../../../renderKernel/renderLoop";
import { createScrollKernel } from "../../../renderKernel/scrollKernel";
import {
    centerFromKernelScrollTop,
    kernelScrollTopFromCenter,
} from "../scroll/verticalValueScroll";
import type { PianoRollKernelHost, PianoRollKernelHostArgs } from "./pianoRollKernelHostTypes";
import {
    createPianoRollHostState,
    horizontalOffsetPx,
    verticalExtraHeightPx,
    type PianoRollHostContext,
} from "./pianoRollHostState";
import { disposeGlResources, initGlResources, registerGlRestoreHandlers } from "./pianoRollHostGl";
import { currentAxis, liveGridView } from "./pianoRollHostView";
import { scrollbarGeometries } from "./pianoRollHostScrollbars";
import { drawFrame } from "./pianoRollHostFrame";
import { installScrollbarInput, installViewportObservers } from "./pianoRollHostInput";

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

        getParamBlockSeamLayouts() {
            return state.blockSeamLayouts;
        },

        setHoveredSeamKey(key) {
            if (state.hoveredSeamKey === key) return;
            state.hoveredSeamKey = key;
            invalidateFull();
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
