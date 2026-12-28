/**
 * Piano-roll kernel host: GL layer draw calls.
 * Grid scene, selection band, parameter blocks, curves, overlay (playhead) and the
 * keyboard / value axis — each reads host state and issues its GL draws.
 */

import { readDevicePixelRatio } from "../../../../../utils/devicePixelLine";
import { buildPolylineVertices } from "../../../renderKernel/gl/polylineGeometry";
import { decimatePolylinePoints } from "../../../renderKernel/gl/polylineDecimation";
import {
    CLIP_INSTANCE_FLOATS,
    writeBoxFillInstance,
    writeFlatInstance,
} from "../../../renderKernel/gl/instanceLayout";
import { AXIS_TICK_LABEL_DESCENT_PX } from "../glyph/pianoRollGlyphs";
import { buildParamBlockScene, buildParamBlockSeamScene } from "../scene/blockInstances";
import { layoutParamBlockSeam, type ParamBlockSeamGeometry } from "../../paramBlockSeam";
import {
    projectClipPitchPoints,
    projectClipboardPreviewPoints,
    projectCurvePoints,
    type CurvePoint,
} from "../scene/curvePoints";
import { buildSelectionBandInstances } from "../scene/selectionBandInstances";
import { resolveParamBlockLayout } from "./pianoRollHostBlockLayout";
import type { PianoRollHostContext } from "./pianoRollHostState";
import { currentAxis } from "./pianoRollHostView";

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
export function drawGlScene(ctx: PianoRollHostContext): void {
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
export function drawGlSelectionBand(ctx: PianoRollHostContext): void {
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
export function drawGlParamBlocks(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    s.glBlockUploadedCount = 0;
    s.glBlockTextQuads = [];
    s.blockHitRects = [];
    s.blockSeamLayouts = [];
    if (ctx.data().paramBlocksVisible === false) return;
    if (s.glSelectionProgram === null || s.glHandle === null) return;
    const renderFrame = ctx.data().paramEditorFrame;
    const spec = renderFrame ? renderFrame.blocks : ctx.data().paramBlocks;
    const target = s.glHandle.resize(s.viewportWidthPx, s.viewportHeightPx, readDevicePixelRatio());
    if (spec === null || spec === undefined) return;
    if (spec.blocks.length === 0) return;
    const axis = currentAxis(ctx);
    const hoveredSeamKey = spec.hoveredSeamKey ?? s.hoveredSeamKey;
    const layout = resolveParamBlockLayout({
        spec,
        renderFrame,
        samples: ctx.data().paramBlockSamples ?? null,
        liveView: ctx.data().valueViewport ?? null,
        axis,
        viewportHeightPx: s.viewportHeightPx,
        gridValueToY: ctx.data().grid?.valueToY,
    });
    s.blockHitRects = layout.hitRects;
    const hitRectById = new Map(layout.hitRects.map((rect) => [rect.id, rect]));
    const seamLayouts: ParamBlockSeamGeometry[] = [];
    for (const seam of spec.seams ?? []) {
        const left = hitRectById.get(seam.leftId);
        const right = hitRectById.get(seam.rightId);
        if (left === undefined || right === undefined) continue;
        seamLayouts.push(
            layoutParamBlockSeam({
                seam,
                left,
                right,
                axis,
                viewportHeightPx: s.viewportHeightPx,
            }),
        );
    }
    s.blockSeamLayouts = seamLayouts;
    const drawableBlocks = layout.drawableBlocks;
    const scene = buildParamBlockScene({
        axis,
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
        seamLayouts,
        hoveredSeamKey,
        topHighlightPx: spec.topHighlightPx,
        cornerRadiusPx: spec.cornerRadiusPx,
    });
    const seamScene = buildParamBlockSeamScene({
        geometries: seamLayouts,
        hoveredSeamKey,
        selectedBlockIds: new Set(
            layout.hitRects.filter((rect) => rect.selected === true).map((rect) => rect.id),
        ),
        viewportWidthPx: axis.viewportWidthPx,
        viewportHeightPx: s.viewportHeightPx,
        handleRgba: spec.selectedRgba,
        railRgba: spec.transitionRgba ?? spec.selectedRgba,
        surfaceRgba: spec.fillRgba ?? spec.selectedFillRgba ?? spec.borderRgba,
    });
    const handles = scene.handles.concat(seamScene.handles);
    const items = scene.items;
    s.glBlockTextQuads = s.mainGlyphSurface?.build(scene.labels) ?? [];
    if (items.length === 0 && scene.fills.length === 0) return;
    const needed =
        (items.length + scene.fills.length + scene.highlights.length + handles.length) *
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
    for (const handle of handles) {
        writeBoxFillInstance(s.glBlockInstances, writeIndex, handle);
        writeIndex += 1;
    }
    s.glBlockUploadedCount = writeIndex;
    s.glSelectionProgram.render(s.glBlockInstances, s.glBlockUploadedCount, target, 0, 0);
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
export function drawGlCurves(ctx: PianoRollHostContext): void {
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
                // 只有虚线图层消费相位；实线图层跳过"曲线起点 → 首个可见点"
                // 的前缀扫描（最小缩放下可达数万点/层/帧）。
                needsDashPhase: layer.dash != null,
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
export function drawGlOverlay(ctx: PianoRollHostContext): void {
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
export function drawGlKeyboard(ctx: PianoRollHostContext): void {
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
