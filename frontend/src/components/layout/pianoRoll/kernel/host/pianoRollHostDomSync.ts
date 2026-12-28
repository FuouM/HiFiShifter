/**
 * Piano-roll kernel host: per-frame DOM writes.
 * Scrollbar thumbs, ruler content translate, ruler playhead line / head, capture bands
 * and the background grid redraw — all deduplicated against host state.
 */

import { readDevicePixelRatio } from "../../../../../utils/devicePixelLine";
import type { TimelineViewportState } from "../../../renderKernel/scrollKernel";
import {
    createTimelineAxis,
    playheadLineLeftPx,
    rulerLayerTranslatePx,
} from "../../../renderKernel/timelineAxis";
import { invokeGridRedrawHandler } from "../../../timeline/gridRedrawBridge";
import { syncCaptureBandElements } from "../../../../../features/capture/captureBandDom";
import { gateCaptureBands } from "../../../../../features/capture/captureRange";
import { scrollbarGeometries } from "./pianoRollHostScrollbars";
import { horizontalOffsetPx, shouldWrite, type PianoRollHostContext } from "./pianoRollHostState";

/**
 * 更新两条滚动条 thumb 的几何（值变化才写 DOM）。
 *
 * @param view 当前视口真值（仅用于去重判定，几何经 `scrollbarGeometries` 统一计算）。
 */
export function updateScrollbars(ctx: PianoRollHostContext, view: TimelineViewportState): void {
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

/** 参数编辑器标尺里一段捕获带的外观（几何由共享写入器给出）。 */
const CAPTURE_BAND_STYLE = {
    attribute: "data-capture-band",
    baseStyle:
        "position:absolute;left:0;bottom:0;height:4px;background:var(--qt-danger-border);opacity:0.55;pointer-events:none;will-change:transform;",
};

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
export function syncDom(ctx: PianoRollHostContext, view: TimelineViewportState): void {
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
        // 几何与池化同时间轴共用一份实现；闸门保证视觉时钟纠偏时右缘不回退。
        const bands = ctx.data().overlay?.captureBands ?? null;
        syncCaptureBandElements(
            captureBands,
            gateCaptureBands(s.captureBandGate, bands)?.bands ?? null,
            {
                pxPerSec: view.pxPerSec,
                scrollLeftPx: drawingScrollLeft,
                viewportWidthPx: s.viewportWidthPx,
                dpr: readDevicePixelRatio(),
            },
            CAPTURE_BAND_STYLE,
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
