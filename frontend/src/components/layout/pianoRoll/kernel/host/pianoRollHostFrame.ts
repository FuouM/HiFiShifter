/**
 * Piano-roll kernel host: the frame commit (`draw` of the render loop).
 * Orders panel paint → GL layers → scrollbars → DOM sync → scroll reports, and
 * honors the playhead-only / full-frame latch.
 */

import { readDevicePixelRatio } from "../../../../../utils/devicePixelLine";
import { withStage } from "../../../../../services/mainThreadBeacon";
import { createSurfaceFor } from "./pianoRollHostGl";
import { updateScrollbars, syncDom } from "./pianoRollHostDomSync";
import {
    drawGlCurves,
    drawGlKeyboard,
    drawGlOverlay,
    drawGlParamBlocks,
    drawGlScene,
    drawGlSelectionBand,
} from "./pianoRollHostLayers";
import {
    collectAxisTextRequests,
    rebuildAxisMarkGeometry,
    rebuildGlGeometry,
    rebuildKeyboardGeometry,
    rebuildOverlayGeometry,
} from "./pianoRollHostSceneGeometry";
import {
    horizontalOffsetPx,
    SCROLL_COMMIT_STEP_PX,
    shouldWrite,
    type PianoRollHostContext,
} from "./pianoRollHostState";
import {
    currentAxis,
    ensureBlockViewport,
    gridSignature,
    keyboardSignature,
} from "./pianoRollHostView";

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
export function drawFrame(ctx: PianoRollHostContext): void {
    /*
     * 【阶段标签：`pianoroll.render`】整帧提交（面板 Canvas2D + 曲线 GL）此前
     * **完全没有埋点**。于是"主线程卡住了"只能被归因到它前面那个已经结束的
     * 阶段（2026-12-05 07:03 的 114 秒记录就报在 `midi.preview.rebuild` 上，
     * 而那次重建实测只有几毫秒）。
     *
     * 信标的顶层进入/退出都是无条件推送的，因此这一层标签的代价是每帧两条
     * 极小消息；它换来的是"下一份转储会直接说出是不是绘制卡住"。
     */
    withStage("pianoroll.render", () => drawFrameInner(ctx));
}

function drawFrameInner(ctx: PianoRollHostContext): void {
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
    withStage("pianoroll.render.panel", () => onFrame?.(currentAxis(ctx)));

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
        withStage("pianoroll.render.gl", () => drawGlScene(ctx));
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
        withStage("pianoroll.render.gl", () => drawGlCurves(ctx));
    }

    // 动态叠加层（选区块 + 播放头）：每帧重建 + 绘制，但它清的是**空画布**，
    // 与曲线层无关——这正是播放帧不再重绘曲线的关键。
    if (s.glOverlayProgram !== null) {
        rebuildOverlayGeometry(ctx);
        drawGlOverlay(ctx);
    }

    withStage("pianoroll.render.dom", () => {
        updateScrollbars(ctx, view);
        syncDom(ctx, view);
    });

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
