/**
 * Piano-roll kernel host: live viewport resolution and scene signatures.
 * Projection (`currentAxis`), the per-frame live value view, and the content signatures
 * that decide when grid / keyboard geometry must be rebuilt.
 */

import { readDevicePixelRatio } from "../../../../../utils/devicePixelLine";
import {
    createTimelineAxis,
    secToViewportPx,
    type TimelineAxis,
} from "../../../renderKernel/timelineAxis";
import type { GridScaleSegment } from "../scene/gridInstances";
import {
    gridGeometrySignature,
    keyboardGeometrySignature,
    resolveLiveGridView,
    resolveLiveSpan,
    type LiveGridView,
} from "../scene/gridView";
import { centerFromKernelScrollTop } from "../scroll/verticalValueScroll";
import type { PianoRollGridSpec } from "./pianoRollKernelData";
import { horizontalOffsetPx, type PianoRollHostContext } from "./pianoRollHostState";

/**
 * 构造当前投影（内容坐标 → 视口坐标的唯一来源）。
 *
 * 特殊说明：`scrollLeftPx` 必须是**绘制坐标**（原生值减去同步偏移）——投影的
 * 消费者（标尺 / 网格 / 画布 / 波形）画的都是绘制区。用原生值会让同步模式下
 * 整个参数编辑器内容偏一个偏移量，与时间轴网格错位（曾实际发生）。
 *
 * @returns 冻结的 axis。
 */
export function currentAxis(ctx: PianoRollHostContext): TimelineAxis {
    const view = ctx.scroll.get();
    return createTimelineAxis({
        pxPerSec: view.pxPerSec,
        scrollLeftPx: view.scrollLeft - horizontalOffsetPx(ctx.args),
        scrollTopPx: view.scrollTop,
        viewportWidthPx: ctx.state.viewportWidthPx,
        dpr: readDevicePixelRatio(),
    });
}

/**
 * 解析**本帧的实时视口**（中心与跨度都取自实时来源，不用 render 期快照）。
 *
 * 【为什么不能直接用 `spec.view` 的两个字段】那是面板在 React render 期写下的
 * 快照。而竖向的两个量都会**绕过 React** 变化：
 * - `center`：竖向滚动的真值在内核（`scrollTop`）——拖竖向滚动条 / 中键竖向
 *   平移 / 键盘翻页都不进 React。用快照会让中心在滚动期间恒定，几何永不重建
 *   （实测：内核中心 72 → 79.29，GL 画布像素逐点相同）。
 * - `span`：竖向缩放由面板改 `pitchViewRef.current.span` 后直接 `invalidate()`
 *   （见 `setPitchView`），同样不触发渲染。用快照会让几何只按**旧的**跨度枚举
 *   半音位置，而位置用的是实时跨度 → 只覆盖旧窗口，屏幕留下空白带
 *   （实测 dpr 2：实时 span 24 → 42.5，而快照与实例数都不变；旧实现同手势最大
 *   空白带 398px）。
 * 详见 `scene/gridView` 的文件头。
 *
 * 【span 为什么读 `valueDomain` 而不是 `spec.view`】
 * `valueDomain` 由面板在 `syncVerticalScrollbarForViewport` 里**就地刷新**
 * （竖向缩放 / 滚动 / 切参数都会走那里），因此它与滚动位置同一时效。两者在
 * 构建期同源（都来自 `getCurrentViewportForScrollbar`），读它不会引入新的分叉。
 *
 * @param spec 当前网格输入；空时返回 null。
 * @returns 实时视口；无网格时为 null。
 */
export function liveGridView(
    ctx: PianoRollHostContext,
    spec: PianoRollGridSpec | null | undefined,
): LiveGridView | null {
    if (spec == null) return null;
    const view = resolveLiveGridView({
        absMin: spec.absMin,
        absMax: spec.absMax,
        // 实时跨度（见上方说明与 `resolveLiveSpan`）；`spec.view.span` 只是
        // render 期快照，仅作镜像不可用时的兜底。
        span: resolveLiveSpan({
            domainSpan: ctx.data().valueDomain.span,
            snapshotSpan: spec.view.span,
        }),
        scrollTop: ctx.scroll.get().scrollTop,
    });
    /*
     * 同一帧把**实时值域视口**暴露给块层。块的位置由 valueToY 决定，
     * 而 valueToY 读的是面板 ref；宿主必须把本帧解析后的 center/span
     * 放进内核数据，否则纵向拖动时块会停在旧位置。
     */
    const drawer = ctx.data() as { valueViewport?: { center: number; span: number } | null };
    drawer.valueViewport = { center: view.center, span: view.span };
    return view;
}

/** 没有网格 spec 时，用值域真值给块提供同一帧的视口。 */
export function ensureBlockViewport(ctx: PianoRollHostContext): void {
    const domain = ctx.data().valueDomain;
    // 块高随纵向缩放；`valueDomain` 的 span 由面板在缩放落地时刷新。
    // 它与 `ensureBlockViewport` 读到的内核 scrollTop 一样，都是同一帧真值。
    const span = Math.max(1e-9, domain.span);
    const center = centerFromKernelScrollTop({
        min: domain.min,
        max: domain.max,
        span,
        scrollTop: ctx.scroll.get().scrollTop,
    });
    const drawer = ctx.data() as { valueViewport?: { center: number; span: number } | null };
    drawer.valueViewport = { center, span };
}

/**
 * 计算网格几何的**内容签名**（含实时竖向中心）。
 *
 * 【作用】几何只在这些输入变化时才需要重建。把输入拼成字符串做比较，比逐字段
 * 深比较便宜，也比"每帧重建"省下大量分配——网格逐行构建在 formant 参数下
 * 可达近百个实例，每帧重建纯属浪费。
 *
 * 【必须含实时中心】签名是"要不要重建"的唯一判据。含快照中心等于用一个在竖向
 * 滚动期间恒定的量，重建条件退化成"只有 React 重渲染才重建"——这就是"拖竖向
 * 滚动条网格不动"的直接原因。
 *
 * 特殊说明：**不含横向滚动位置**——横线横跨整个视口、竖线的 y 也已在视口坐标
 * 里算好，因此横向滚动确实无需重建（"横向滚动零重建"成立）。视口宽高要含
 * （分别决定横线长度与可见行数）；dpr 要含（决定半像素取向与线厚）。
 * 全部颜色与音阶音级集合（`blackKeyRowBandRgba` / `scaleNotes` /
 * `scaleHighlightRgba`）也必须含——漏掉任何一个，该图层就会在输入变化后停在
 * 旧状态（切主题背景带不换色 / 开音阶高亮画面不动，即缺陷 #6 的同类）。
 *
 * @param spec 当前网格输入。
 * @returns 内容签名；无网格时为空串。
 */
export function gridSignature(
    ctx: PianoRollHostContext,
    spec: PianoRollGridSpec | null | undefined,
): string {
    const s = ctx.state;
    const view = liveGridView(ctx, spec);
    if (spec == null || view === null) return "";
    return gridGeometrySignature({
        kind: spec.kind,
        axisDirection: spec.axisDirection,
        view,
        absMin: spec.absMin,
        absMax: spec.absMax,
        viewportWidthPx: s.viewportWidthPx,
        viewportHeightPx: s.viewportHeightPx,
        dpr: readDevicePixelRatio(),
        strongRgba: spec.strongRgba,
        weakRgba: spec.weakRgba,
        blackKeyRowBandRgba: spec.blackKeyRowBandRgba,
        scaleNotes: spec.scaleNotes,
        scaleSegments: projectScaleSegments(spec, () => currentAxis(ctx)),
        scaleHighlightRgba: spec.scaleHighlightRgba,
    });
}

/**
 * 把 spec 的**分段音阶**（时间域）投影成视口 x 区间。
 *
 * 【为什么在宿主侧投影而不是面板侧】面板的网格镜像 effect 只在低频输入变化时
 * 重跑（其中一步是 `parseRgbaColor` 的 DOM 探针）；把 `prAxis` 加进它的依赖数组
 * 会让**每一帧滚动**都做一次颜色解析。宿主持有实时轴（`currentAxis()`），每帧
 * 本来就在比签名字符串——投影放这里只多几次乘法，且只重建网格层几何（曲线层
 * 另有缓存，不受影响）。
 *
 * @param spec 网格输入。
 * @param getAxis 当前投影（只在有分段时读取）。
 * @returns 投影后的分段；无分段时为空数组（构建器据此退回均匀路径）。
 */
export function projectScaleSegments(
    spec: PianoRollGridSpec | null | undefined,
    getAxis: () => TimelineAxis,
): readonly GridScaleSegment[] {
    const segments = spec?.scaleSegments;
    if (segments === undefined || segments.length === 0) return [];
    const axis = getAxis();
    const projected: GridScaleSegment[] = [];
    for (const segment of segments) {
        projected.push({
            x0: secToViewportPx(axis, segment.startSec),
            x1: secToViewportPx(axis, segment.endSec),
            notes: segment.notes,
        });
    }
    return projected;
}

/**
 * 计算键盘几何的**内容签名**（变化才重建）。
 *
 * 特殊说明：含轴宽与视口高——两者都直接决定键体几何；**不含**横向滚动位置
 * （键盘不随横向滚动变化），因此横向滚动是零重建的。
 *
 * 注意：签名在**非 pitch 参数之间也必须互不相同**（`paramName` 参与签名）。
 * 早期版本对非 pitch 恒返回 `""`，导致 `volume → dyn` 切换时签名不变、
 * 轴几何永不重建，上一参数的刻度被原样 repaint。
 *
 * @param spec 当前网格输入（键盘复用它的值域信息）。
 * @returns 内容签名；pitch 为键盘签名，其余为数值轴签名。
 */
export function keyboardSignature(
    ctx: PianoRollHostContext,
    spec: PianoRollGridSpec | null | undefined,
): string {
    const s = ctx.state;
    const view = liveGridView(ctx, spec);
    if (spec == null || view === null) return "";
    return keyboardGeometrySignature({
        kind: spec.kind,
        paramName: spec.paramName,
        axisUnit: spec.axisUnit,
        axisDirection: spec.axisDirection,
        fontFamily: spec.fontFamily,
        view,
        absMin: spec.absMin,
        absMax: spec.absMax,
        viewportHeightPx: s.viewportHeightPx,
        axisWidthPx: s.axisWidthPx,
        dpr: readDevicePixelRatio(),
        strongRgba: spec.strongRgba,
        weakRgba: spec.weakRgba,
        whiteKeyRgba: spec.whiteKeyRgba,
        blackKeyRgba: spec.blackKeyRgba,
        blackKeyGradientRgba: spec.blackKeyGradientRgba,
        cSeparatorRgba: spec.cSeparatorRgba,
        keySeparatorRgba: spec.keySeparatorRgba,
        axisBorderRgba: spec.axisBorderRgba,
    });
}
