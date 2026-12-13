/**
 * Piano-roll kernel host: GL scene geometry rebuilds.
 * Writes grid / keyboard / axis-mark / overlay instance buffers into the host state and
 * builds the axis text requests (pure `buildAxisTextRequests`, unit-tested).
 */

import { readDevicePixelRatio, wholeDevicePxLength } from "../../../../../utils/devicePixelLine";
import { CLIP_INSTANCE_FLOATS, writeFlatInstance } from "../../../renderKernel/gl/instanceLayout";
import type { FlatInstance } from "../../../renderKernel/instanceTypes";
import { playheadLineLeftPx } from "../../../renderKernel/timelineAxis";
import { isBlackKey, midiToLabel } from "../../utils";
import {
    AXIS_TICK_LABEL_FONT_SIZE_PX,
    axisTickLabelAnchorBounds,
    type TextRequest,
} from "../glyph/pianoRollGlyphs";
import { buildAxisMarkInstances, resolveAxisKind } from "../scene/axisMarkInstances";
import {
    buildPitchGridInstances,
    buildValueGridInstances,
    type GridInstance,
} from "../scene/gridInstances";
import type { LiveGridView } from "../scene/gridView";
import { buildKeyboardInstances } from "../scene/keyboardInstances";
import type { PianoRollGridSpec } from "./pianoRollKernelData";
import type { PianoRollHostContext } from "./pianoRollHostState";
import { currentAxis, liveGridView, projectScaleSegments } from "./pianoRollHostView";

/**
 * 按当前镜像重建网格几何并标记需要重新上传。
 *
 * 流程：取镜像的 grid spec → 分派到对应构建器（pitch / 值域步进）→ 写入实例缓冲。
 *
 * 特殊说明：构建器返回的 `GridInstance` 里 `w` 是**横向范围**、`h` 是**线厚**，
 * 而 `writeFlatInstance` 的矩形语义就是 `(x, y, w, h)`，两者一致、无需换序。
 *
 * @param spec 当前网格输入；null 时清空几何。
 */
export function rebuildGlGeometry(
    ctx: PianoRollHostContext,
    spec: PianoRollGridSpec | null | undefined,
): void {
    const s = ctx.state;
    const view = liveGridView(ctx, spec);
    const items: GridInstance[] =
        spec == null || view === null
            ? []
            : spec.kind === "pitch"
              ? buildPitchGridInstances({
                    view,
                    absMin: spec.absMin,
                    absMax: spec.absMax,
                    heightPx: s.viewportHeightPx,
                    viewportWidthPx: s.viewportWidthPx,
                    dpr: readDevicePixelRatio(),
                    valueToY: spec.valueToY,
                    colorC: spec.strongRgba,
                    colorOther: spec.weakRgba,
                    blackKeyRowBandRgba: spec.blackKeyRowBandRgba,
                    scaleNotes: spec.scaleNotes,
                    scaleSegments: projectScaleSegments(spec, () => currentAxis(ctx)),
                    scaleHighlightRgba: spec.scaleHighlightRgba,
                })
              : buildValueGridInstances({
                    kind: spec.kind,
                    view,
                    heightPx: s.viewportHeightPx,
                    viewportWidthPx: s.viewportWidthPx,
                    dpr: readDevicePixelRatio(),
                    valueToY: spec.valueToY,
                    strongRgba: spec.strongRgba,
                    weakRgba: spec.weakRgba,
                });

    const needed = items.length * CLIP_INSTANCE_FLOATS;
    if (s.glInstances.length < needed) s.glInstances = new Float32Array(needed);
    for (let index = 0; index < items.length; index += 1) {
        writeFlatInstance(s.glInstances, index, items[index]);
    }
    s.glUploadedCount = items.length;
    // 标记需要重新上传：实例数据变了，不能用 `repaint`（它只改 uniform）。
    s.glGeometryUploaded = false;
}

/**
 * 重建键盘轴几何并标记需要重新上传。
 *
 * 特殊说明 1：只有**音高**参数才有键盘（其余参数画的是刻度标签），因此非 pitch
 * 时清空几何——否则切到别的参数后键盘会残留在 GL 画布上。
 *
 * 特殊说明 2：视口走 `liveGridView`（竖向中心取自内核真值），与签名同源。
 * 两边取不同来源会让"签名说该重建、几何却按旧视口建"，线条依旧不动。
 *
 * @param spec 当前网格输入。
 */
export function rebuildKeyboardGeometry(
    ctx: PianoRollHostContext,
    spec: PianoRollGridSpec | null | undefined,
): void {
    const s = ctx.state;
    const view = liveGridView(ctx, spec);
    if (spec == null || view === null || spec.kind !== "pitch" || spec.whiteKeyRgba === undefined) {
        s.glAxisUploadedCount = 0;
        s.glAxisGeometryUploaded = false;
        return;
    }
    const items = buildKeyboardInstances({
        view,
        absMin: spec.absMin,
        absMax: spec.absMax,
        heightPx: s.viewportHeightPx,
        axisWidthPx: s.axisWidthPx,
        dpr: readDevicePixelRatio(),
        valueToY: spec.valueToY,
        isBlackKey,
        whiteKeyRgba: spec.whiteKeyRgba,
        blackKeyRgba: spec.blackKeyRgba ?? spec.whiteKeyRgba,
        blackKeyGradientRgba: spec.blackKeyGradientRgba ?? [0, 0, 0, 0],
        cSeparatorRgba: spec.cSeparatorRgba ?? [0, 0, 0, 0],
        keySeparatorRgba: spec.keySeparatorRgba ?? [0, 0, 0, 0],
        axisBorderRgba: spec.axisBorderRgba ?? [0, 0, 0, 0],
    });
    const needed = items.length * CLIP_INSTANCE_FLOATS;
    if (s.glAxisInstances.length < needed) s.glAxisInstances = new Float32Array(needed);
    for (let index = 0; index < items.length; index += 1) {
        writeFlatInstance(s.glAxisInstances, index, items[index]);
    }
    s.glAxisUploadedCount = items.length;
    s.glAxisGeometryUploaded = false;
}

/**
 * 重建动态叠加层的几何（选区块 + 播放头）。
 *
 * 流程：选区块（半透明填充 + 边框）→ 播放头竖线（单实例）→ 写入实例缓冲。
 *
 * 【为什么播放头是"一个实例"就够】播放帧只改播放头的 x：实例缓冲的其余部分
 * （选区块）不变。因此这里按"每帧重建、但只有 2~3 个实例"来做——重建成本可以
 * 忽略，而**画布清屏范围**从"整张曲线画布"降到"一块空画布"，这才是收益所在。
 *
 * 【为什么选区也放这一层】选区块是时间区间，滚动/缩放会改变它的像素位置，
 * 但它与曲线层的内容变化时机**不同**（拖动选区时曲线不变）。放在叠加层后，
 * 拖动选区只重绘叠加层，曲线层保持缓存。
 *
 * 特殊说明：坐标是**绘制坐标**（视口坐标），因此 `u_viewOrigin` 传 (0, 0)——
 * 与网格/键盘层同一约定；`axis.secToViewportPx` 内部已减去 scrollLeft。
 */
export function rebuildOverlayGeometry(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    const overlay = ctx.data().overlay;
    const axis = currentAxis(ctx);
    const h = s.viewportHeightPx;
    const items: FlatInstance[] = [];

    // 【为什么这里只有播放头，没有选区块】选区块属于**曲线之下**的图层：
    // Canvas2D 路径先画选区、再画各条曲线。而本叠加层位于曲线**之上**，
    // 若把选区放这里，它的半透明填充与边框会盖住曲线——与迁移前的观感相反。
    // 阶段 2 曾把两者一起搬进来，阶段 3 修正为：选区块回主画布（`render.ts` 的
    // `selection` 段），叠加层只保留播放头（它在 Canvas2D 里本就是最上层）。

    if (overlay?.playheadSec !== null && overlay?.playheadSec !== undefined) {
        // 与 render.ts:1148-1154 同一对齐：线宽取整物理像素，奇数宽度补半个设备像素。
        const phWidthPx = wholeDevicePxLength(1, axis.dpr);
        // 左缘取自与标尺 DOM 线**同一个函数**（`playheadLineLeftPx`）：两条线
        // 因此逐设备像素一致，而不是"各自实现、靠巧合对齐"。
        const phx = playheadLineLeftPx(axis, overlay.playheadSec, phWidthPx);
        items.push({
            x: phx,
            y: 0,
            w: phWidthPx,
            h,
            rgba: overlay.playheadRgba ?? [0, 0, 0, 0.2],
        });
    }

    const needed = items.length * CLIP_INSTANCE_FLOATS;
    if (s.glOverlayInstances.length < needed) s.glOverlayInstances = new Float32Array(needed);
    for (let index = 0; index < items.length; index += 1) {
        writeFlatInstance(s.glOverlayInstances, index, items[index]);
    }
    s.glOverlayUploadedCount = items.length;
}

/**
 * 收集本帧要绘制的文字请求（键盘音名 + 数值轴刻度标签）。
 *
 * 流程：按网格种类分派 → pitch 走键盘音名（仅键高足够时）→ 其余走刻度标签与
 * 刻度线 → 组装为 `TextRequest[]`（视口坐标，中间对齐）。
 *
 * 【为什么键高不足 6px 时不画音名】`render.ts:464` 有 `keyH >= 6` 的门槛：
 * 键太矮时音名会互相重叠成一片。这是既有的可读性保护，必须保留。
 *
 * 【坐标约定】全部是**轴列视口坐标**（x 从轴列左缘 0 起、y 为视口 y），与键盘
 * 几何同一套坐标，因此 GL 侧 `u_viewOrigin` 传 (0, 0)。
 *
 * @param spec 当前网格输入。
 * @returns 文字请求序列；无字形渲染器时为空数组。
 */
export function collectAxisTextRequests(
    ctx: PianoRollHostContext,
    spec: PianoRollGridSpec | null | undefined,
): TextRequest[] {
    if (spec === null || spec === undefined) return [];
    // 实时视口（竖向中心取自内核真值）：与几何同源，否则文字与线条会错位。
    const view = liveGridView(ctx, spec);
    if (view === null) return [];
    return buildAxisTextRequests({
        spec,
        view,
        viewportHeightPx: ctx.state.viewportHeightPx,
        axisWidthPx: ctx.state.axisWidthPx,
        dpr: readDevicePixelRatio(),
    });
}

/** Inputs of `buildAxisTextRequests` (all already resolved for this frame). */
export interface AxisTextRequestInput {
    readonly spec: PianoRollGridSpec;
    /** Live value view (same source as the geometry). */
    readonly view: LiveGridView;
    readonly viewportHeightPx: number;
    readonly axisWidthPx: number;
    readonly dpr: number;
}

/**
 * Pure core of `collectAxisTextRequests`: key names for pitch, tick labels otherwise.
 *
 * @param input resolved frame inputs.
 * @returns text requests in axis-column viewport coordinates.
 */
export function buildAxisTextRequests(input: AxisTextRequestInput): TextRequest[] {
    const { spec, view, viewportHeightPx, axisWidthPx, dpr } = input;
    const family = spec.fontFamily ?? "sans-serif";
    const requests: TextRequest[] = [];

    if (spec.kind === "pitch") {
        const whiteRgba = spec.whiteKeyLabelRgba;
        const blackRgba = spec.blackKeyLabelRgba;
        const cRgba = spec.cLabelRgba;
        if (whiteRgba === undefined || blackRgba === undefined || cRgba === undefined) {
            return [];
        }
        const range = spec.absMax - spec.absMin;
        if (!Number.isFinite(range) || range <= 0) return [];
        const span = Math.min(Math.max(view.span, 1e-6), range);
        const min = Math.min(Math.max(view.center - span / 2, spec.absMin), spec.absMax - span);
        const startMidi = Math.min(Math.max(Math.floor(min), spec.absMin), spec.absMax);
        const endMidi = Math.min(Math.max(Math.ceil(min + span), spec.absMin), spec.absMax);

        for (let midi = startMidi; midi < endMidi; midi += 1) {
            const y0 = spec.valueToY(midi, viewportHeightPx);
            const y1 = spec.valueToY(midi + 1, viewportHeightPx);
            const top = Math.min(y0, y1);
            const keyH = Math.max(1, Math.max(y0, y1) - top);
            // 与 render.ts:464 一致：键高不足 6px 时省略音名
            if (keyH < 6) continue;
            const black = isBlackKey(midi);
            const pc = ((midi % 12) + 12) % 12;
            requests.push({
                text: midiToLabel(midi),
                fontKey: black
                    ? `8px ${family}`
                    : pc === 0
                      ? `bold 9px ${family}`
                      : `9px ${family}`,
                // 黑键标签 x=3、白键 x=4（render.ts:488/497）
                x: black ? 3 : 4,
                y: top + keyH / 2,
                align: "left",
                baseline: "middle",
                rgba: black ? blackRgba : pc === 0 ? cRgba : whiteRgba,
            });
        }
        return requests;
    }

    // 非音高参数：数值轴刻度标签
    const labelRgba = spec.tensionLabelRgba;
    if (labelRgba === undefined || spec.paramName === undefined) return [];
    const marks = buildAxisMarkInstances({
        kind: resolveAxisKind(spec.paramName),
        view,
        heightPx: viewportHeightPx,
        axisWidthPx,
        dpr,
        valueToY: spec.valueToY,
        paramName: spec.paramName,
        axisUnit: spec.axisUnit,
    });
    // 标签锚点的安全区间：值域两端映射到绘图区上下边缘，而 `middle` 基准的文字
    // 有一半在锚点外侧，不夹取就会让最上/最下那条刻度各缺半截（见
    // `axisTickLabelAnchorBounds` 的推导）。只夹**文字位置**，刻度线不动。
    const labelAnchorBounds = axisTickLabelAnchorBounds(
        AXIS_TICK_LABEL_FONT_SIZE_PX,
        viewportHeightPx,
    );
    for (const mark of marks) {
        const anchorY = mark.line.y + mark.line.h / 2 - 0.5;
        // 【先判越界再夹取】夹取只该作用于"锚点本就落在绘图区内、但文字外缘会
        // 出界"的边缘刻度。若锚点在绘图区**之外**（degrees 无条件补的 0 刻度
        // 在视口不含 0 时正是如此：−14..14 的值域、视口 [5,12] 时 0 映射到画布
        // 外），夹取会把一个幻影「0」标签钉在画布底/顶边 —— 而 legacy 的
        // `fillText(0)` 会被画布裁掉、不可见。这里按 legacy 语义直接跳过。
        if (anchorY < 0 || anchorY > viewportHeightPx) continue;
        requests.push({
            text: mark.label,
            fontKey: `${AXIS_TICK_LABEL_FONT_SIZE_PX}px ${family}`,
            // render.ts:555 的标签锚点 x=6
            x: 6,
            y: Math.min(Math.max(anchorY, labelAnchorBounds.minY), labelAnchorBounds.maxY),
            align: "left",
            baseline: "middle",
            rgba: labelRgba,
        });
    }
    return requests;
}

/**
 * 重建数值轴刻度线几何（非音高参数）。
 *
 * 特殊说明 1：pitch 参数的轴列是键盘（由 `rebuildKeyboardGeometry` 负责），
 * 此函数只处理数值轴；两者互斥，因此可以共用同一块轴画布与实例缓冲。
 *
 * 特殊说明 2：视口走 `liveGridView`（竖向中心取自内核真值），与签名同源。
 *
 * @param spec 当前网格输入。
 * @returns 刻度线实例数（供调用方决定是否上传）。
 */
export function rebuildAxisMarkGeometry(
    ctx: PianoRollHostContext,
    spec: PianoRollGridSpec | null | undefined,
): number {
    const s = ctx.state;
    const view = liveGridView(ctx, spec);
    if (
        spec === null ||
        spec === undefined ||
        view === null ||
        spec.kind === "pitch" ||
        spec.paramName === undefined ||
        spec.tensionLineRgba === undefined
    ) {
        // 必须与 `rebuildKeyboardGeometry` 的清空分支对称。
        //
        // 若这里只 `return 0` 而不复位计数，`drawGlKeyboard()` 会看到
        // `glAxisUploadedCount > 0 && glAxisGeometryUploaded === true`，
        // 于是把上一帧的 GPU 缓冲原样 repaint —— 表现为"切到非音高参数后
        // 左侧纵轴仍残留钢琴键盘"。
        s.glAxisUploadedCount = 0;
        s.glAxisGeometryUploaded = false;
        return 0;
    }
    const marks = buildAxisMarkInstances({
        kind: resolveAxisKind(spec.paramName),
        view,
        heightPx: s.viewportHeightPx,
        axisWidthPx: s.axisWidthPx,
        dpr: readDevicePixelRatio(),
        valueToY: spec.valueToY,
        paramName: spec.paramName,
        axisUnit: spec.axisUnit,
    });
    // `lineOnly` 的项只画标签、没有配对的分隔线（见 axisMarkInstances 的说明）
    const lines = marks.filter((m) => !m.lineOnly);
    const needed = lines.length * CLIP_INSTANCE_FLOATS;
    if (s.glAxisInstances.length < needed) s.glAxisInstances = new Float32Array(needed);
    for (let index = 0; index < lines.length; index += 1) {
        const line = lines[index].line;
        writeFlatInstance(s.glAxisInstances, index, {
            x: line.x,
            y: line.y,
            w: line.w,
            h: line.h,
            rgba: spec.tensionLineRgba,
        });
    }
    s.glAxisUploadedCount = lines.length;
    s.glAxisGeometryUploaded = false;
    return lines.length;
}
