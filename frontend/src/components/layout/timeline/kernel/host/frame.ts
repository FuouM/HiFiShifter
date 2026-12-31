/**
 * Timeline kernel host · per-frame drawing: playhead read, GL submit (render / repaint),
 * viewport layers, scrollbars, detail layer position, external DOM sync, and the
 * React viewport notifications. `draw` is the render loop's only draw callback.
 */
import {
    createTimelineAxis,
    playheadLineLeftPx,
    rulerLayerTranslatePx,
} from "../../../renderKernel/timelineAxis";
import type { TimelineViewportState } from "../../../renderKernel/scrollKernel";
import { shouldNotifySharedViewport } from "../../runtime/sharedViewportNotify";
import { shouldCommitViewport } from "../../runtime/viewportCommit";
import { resolvePlayheadSec, shouldRepaintForPlayhead } from "../scene/playheadInvalidation";
import { syncCaptureRangeLayer } from "./captureRangeLayer";
import { createCaptureBandFrontierGate } from "../../../../../features/capture/captureRange";
import type { TimelineHostContext } from "./hostContext";
import { withStage } from "../../../../../services/mainThreadBeacon";
import { readFrameProfiler, resolveDomSync, SCROLL_COMMIT_STEP_PX } from "./hostShared";
import { shouldWrite } from "./timelineDomWriteGuards";

/** Frame operations. */
export interface FrameOps {
    readPlayheadSec(): number;
    syncDom(view: TimelineViewportState): void;
    draw(): void;
}

/**
 * Create the frame operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createFrameOps(h: TimelineHostContext): FrameOps {
    const {
        args,
        data,
        glCanvas,
        layerTransformWriter,
        loop,
        onScrollLeftCommit,
        onScrollLeftFrame,
        playheadWriter,
        readDpr,
        scroll,
        state,
        sync,
        viewportLayers,
    } = h;

    /** 捕获带右缘的单调闸（跨帧状态，每个宿主一份）。 */
    const captureBandGate = createCaptureBandFrontierGate();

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
            // 带子与呈现前沿线：与播放头线**同一次帧提交**（见 captureRangeLayer.ts）。
            const d = data();
            syncCaptureRangeLayer({
                gate: captureBandGate,
                pool: dom.captureRangeBands,
                head: dom.captureRangeHead,
                capture: dom.captureBands,
                tracks: d.tracks,
                rowHeight: d.rowHeight,
                pxPerSec: view.pxPerSec,
                contentWidthPx: sync.captureContentWidth?.() ?? 0,
                dpr: readDpr(),
            });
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
        /*
         * 阶段标签 timeline.render：与参数编辑器侧同一条理由 —— 整帧提交（GL 块面 +
         * Canvas2D 细节层 + 刻度）此前没有阶段名，于是卡在这里时转储只能报出它前面那个
         * **已经结束**的阶段（2026-12-05 07:03 的 114 秒记录正是这个形状）。
         */
        withStage("timeline.render", drawInner);
    }

    function drawInner(): void {
        const profiler = readFrameProfiler();
        const startMs = profiler === undefined ? 0 : performance.now();
        // 【顺序承重】先把 React 镜像的行高同步进内核，**再**取本帧快照。
        // 行高同步会按新行高钳制竖直位置（`scroll.setRowHeight`），因此同步前后是
        // 两个不同的视口；取早了本帧就会出现"几何按新行高、各图层按旧位置"的错配
        // （即用户报告的竖直缩放抽动）。详见 `syncRowHeightFromMirror`。
        h.syncRowHeightFromMirror();
        // 渲染原点统一吸附到设备像素（见 `snapRenderView`）：GL 原点、各独立图层、
        // 细节层与 DOM 同步全部用**同一个**吸附值，任何两层都不会出现亚像素相位差。
        // `lastDrawnView` 存的也是吸附值——吸附后没变就不重绘（同一设备像素列内的
        // 滚动不产生任何视觉变化，这正是"零重绘"要的效果）。
        //
        // 【为什么判据用未吸附值】几何的记账（`builtScrollLeftPx` / `builtScrollTopPx` /
        // `builtRowHeight`）都取自未吸附的视口真值，余量比较必须同口径——否则每次滚动
        // 都会多出不到 1 设备像素的账差，在余量边界上随机多重建一帧。
        const exactView = scroll.get();
        const view = h.snapRenderView(exactView);
        const axis = h.currentRenderAxis();
        const rebuilt = h.ensureScene(exactView, axis);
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
            const target = glCanvas.resize(state.viewportWidthPx, state.viewportHeightPx, dpr);
            glCanvas.clear();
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
            // clip header 内容层（视口坐标）：锚点随 scrollLeft 变，因此与视口同帧重画。
            h.redrawClipHeaderLayer(view);
        }

        h.updateScrollbars();
        // 细节层与 GL 层同帧平移：两层共用同一个内容坐标窗口，滚动时一起移动。
        h.positionDetailLayer(view);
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

    return { readPlayheadSec, syncDom, draw };
}
