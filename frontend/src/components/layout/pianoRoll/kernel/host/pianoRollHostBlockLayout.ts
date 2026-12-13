/**
 * Piano-roll kernel host: parameter-block frame layout (pure).
 * Resolves each visible block's display value, center y and snapped rect for this frame;
 * the result feeds both the GL block scene and the block hit test.
 */

import type { ParamBlockRectInput } from "../scene/blockInstances";
import { snapParamBlockRect } from "../scene/blockInstances";
import {
    blockRowHeightPx,
    projectParamBlockCenterY,
    PARAM_BLOCK_ROW_HEIGHT_MULTIPLIER,
} from "../../paramBlocks";
import { resolveParamBlockFrameValue } from "../../paramBlockFrame";
import { resolveParamEditorBlockValue } from "../../paramEditorRenderFrame";
import { secToViewportPx, type TimelineAxis } from "../../../renderKernel/timelineAxis";
import type {
    PianoRollGridSpec,
    PianoRollKernelData,
    PianoRollParamBlockSpec,
} from "./pianoRollKernelData";
import type { ParamBlockHitRect } from "./pianoRollHostState";

/** Inputs of `resolveParamBlockLayout` (all read from the data mirror for this frame). */
export interface ParamBlockLayoutInput {
    readonly spec: PianoRollParamBlockSpec;
    readonly renderFrame: PianoRollKernelData["paramEditorFrame"];
    readonly samples: NonNullable<PianoRollKernelData["paramBlockSamples"]> | null;
    /** Live value viewport written by the host this frame (`data().valueViewport`). */
    readonly liveView: { readonly center: number; readonly span: number } | null;
    readonly axis: TimelineAxis;
    readonly viewportHeightPx: number;
    /** Grid projection fallback when the block spec carries no `valueToY`. */
    readonly gridValueToY: PianoRollGridSpec["valueToY"] | undefined;
}

/** Per-frame block layout. */
export interface ParamBlockLayout {
    /** Every visible-in-time block's geometry (before vertical culling); hit-test source. */
    readonly hitRects: ParamBlockHitRect[];
    /** Blocks that intersect the viewport vertically, ready for `buildParamBlockScene`. */
    readonly drawableBlocks: Array<ParamBlockRectInput & { averageValue: number }>;
}

/**
 * Resolve the frame layout of the parameter blocks.
 *
 * @param input frame inputs.
 * @returns hit rects and drawable blocks.
 */
export function resolveParamBlockLayout(input: ParamBlockLayoutInput): ParamBlockLayout {
    const { spec, renderFrame, samples, liveView, viewportHeightPx, gridValueToY } = input;
    const param = spec.param;
    const hitRects: ParamBlockHitRect[] = [];
    /*
     * 拖动期间，参与拖动的块已经由面板冻结成**各自的矩形**（见
     * `paramBlockSpecForDragSnapshot`）。宿主只按每个块自己的区间采样，
     * 不再把多选块合并成一个跨整个选区的矩形：否则两个不相邻的块会被
     * 画成一块横跨中间空白的大块。
     */
    const blockAxis = input.axis;
    const visibleStart = blockAxis.scrollLeftPx / blockAxis.pxPerSec;
    const visibleEnd = (blockAxis.scrollLeftPx + blockAxis.viewportWidthPx) / blockAxis.pxPerSec;
    /*
     * 【分配纪律】本函数在滚动 / 缩放 / 拖动的每一帧运行，属于 GC 关键路径
     * （见 geometry.ts 的实测注释）。旧实现三趟：filter+map（每可见块一次
     * 展开拷贝）、filter（又一次数组）、map（再一次展开拷贝）。这里融合成
     * 一趟：可见性判断前移（视口外的块不再付展开拷贝的成本），行高兜底与
     * fallback 派生直接在 pass 1 算出最终值，视口剔除用写指针就地压缩本帧
     * 临时数组 —— 最终交给 `buildParamBlockScene` 的字段值与旧实现逐项一致。
     */
    const defaultBlockHeightPx = blockRowHeightPx(
        spec.valueToY ?? gridValueToY,
        viewportHeightPx,
        param,
    );
    const liveBlocks: Array<ParamBlockRectInput & { averageValue: number }> = [];
    for (const block of spec.blocks) {
        if (!(block.endSec > visibleStart && block.startSec < visibleEnd)) continue;
        const value = renderFrame
            ? resolveParamEditorBlockValue(renderFrame, block)
            : resolveParamBlockFrameValue({
                  block,
                  samples,
                  param,
                  curveOwned: spec.curveOwned,
              });
        /*
         * A block in the derived view must always be drawn. Its own
         * source note, panel fallback or the live value center are
         * display-only fallbacks; never use the viewport midpoint and
         * never write a fallback into the parameter curve.
         */
        const fallbackValue =
            param === "pitch" && Number.isFinite(block.sourceNote)
                ? (block.sourceNote as number)
                : Number.isFinite(block.fallbackValue)
                  ? (block.fallbackValue as number)
                  : null;
        const boundsMidpoint =
            Number.isFinite(spec.valueMin) && Number.isFinite(spec.valueMax)
                ? (spec.valueMin + spec.valueMax) / 2
                : null;
        // A derived view block must always get geometry. The midpoint is
        // only a last-resort pixel position, never a curve value.
        const liveCenter =
            liveView !== null && Number.isFinite(liveView.center) ? liveView.center : null;
        const displayValue =
            value ?? block.averageValue ?? fallbackValue ?? liveCenter ?? boundsMidpoint ?? 0;
        const geometryFallback =
            value == null &&
            block.averageValue == null &&
            fallbackValue === null &&
            (liveView === null ||
                !Number.isFinite(liveView.center) ||
                !Number.isFinite(liveView.span) ||
                liveView.span <= 1e-9);
        const usedFallback =
            (value === null || value === undefined) &&
            (block.averageValue === null || block.averageValue === undefined) &&
            (fallbackValue !== null || geometryFallback);
        /*
         * 块中心的唯一投影口径：交给共用函数处理 pitch 的 +0.5，
         * 再走与曲线同一个 valueToY。这里不能自己展开 normalized：
         * 那样既会漏半键补偿，也会在非整数行高时和曲线错位。
         */
        const centerYPx = projectParamBlockCenterY({
            param,
            value: displayValue,
            heightPx: viewportHeightPx,
            valueToY: spec.valueToY ?? gridValueToY ?? (() => viewportHeightPx / 2),
            /* 实时拖动 / 过渡预览必须连续；普通显示吸附到行心。 */
            snapToSemitone:
                block.centerPolicy === "locked" || spec.curveOwned
                    ? false
                    : block.displayCenterSnapToSemitone !== false,
        });
        /*
         * 块高恒为当前参数一行的 1.2 倍，由**本帧**投影求值；纵向缩放
         * 会同时改变键高、曲线与块高。不沿用 React 快照里的 heightPx。
         */
        const heightPx = blockRowHeightPx(spec.valueToY ?? gridValueToY, viewportHeightPx, param);
        /*
         * 时间伸缩 / 过渡预览期间，面板传入手势起点的块高快照。
         * 它必须覆盖“按当前实时行高重算”，否则曲线预览改变代表值时
         * 块会随视觉重心上下漂移；持久化仍只保存时间区间。
         */
        const displayHeightPx =
            Number.isFinite(block.displayHeightPx) && (block.displayHeightPx as number) > 0
                ? (block.displayHeightPx as number)
                : Number.isFinite(spec.rowHeightPx) && (spec.rowHeightPx as number) > 0
                  ? (spec.rowHeightPx as number) * PARAM_BLOCK_ROW_HEIGHT_MULTIPLIER
                  : heightPx;
        /*
         * 只由 live 曲线的代表值决定纵向位置；不叠加指针像素位移。
         * 拖动已把预览写进 live 曲线，再叠加会与最终值错位。
         */
        const rawTopPx = centerYPx - displayHeightPx / 2;
        const snappedRect = snapParamBlockRect({
            x0: secToViewportPx(blockAxis, block.startSec),
            x1: secToViewportPx(blockAxis, block.endSec),
            rawTop: rawTopPx,
            rawBottom: rawTopPx + displayHeightPx,
            viewportWidthPx: blockAxis.viewportWidthPx,
            viewportHeightPx,
            dpr: blockAxis.dpr,
        });
        const topPx = snappedRect?.top ?? rawTopPx;
        const hitHeightPx = snappedRect?.height ?? displayHeightPx;
        hitRects.push({
            id: block.id,
            startSec: block.startSec,
            endSec: block.endSec,
            topPx,
            heightPx: hitHeightPx,
            averageValue: displayValue,
            selected: block.selected === true,
            hovered: (block as { hovered?: boolean }).hovered === true,
            centerYPx,
            transitionHandle: block.transitionHandle ?? null,
        });
        liveBlocks.push({
            ...block,
            averageValue: displayValue,
            // 最终可绘高度：快照无效时兜底当前行高（旧第三趟 map 的逻辑）。
            heightPx:
                Number.isFinite(hitHeightPx) && hitHeightPx > 0
                    ? hitHeightPx
                    : defaultBlockHeightPx,
            topPx,
            // 旧第三趟 map：centerPolicy 被覆写成 "fallback"，或本来
            // 就是 "fallback" 的块按 display-only 兜底样式绘制。
            fallback: usedFallback || block.centerPolicy === "fallback",
            ...(usedFallback ? { centerPolicy: "fallback" as const } : {}),
        });
    }
    /*
     * 块与曲线的纵向位置都取**本帧实时值域**。宿主重算之后再做一次视口拼接：
     * 完全离开上下视口的块直接丢掉，绝不把 top 夹到边缘画成假条。
     * 【就地压缩】写指针前移保留存活项，不再分配第二个数组。
     */
    let keptCount = 0;
    for (let i = 0; i < liveBlocks.length; i += 1) {
        const block = liveBlocks[i];
        if (block.topPx + block.heightPx > 0 && block.topPx < viewportHeightPx) {
            liveBlocks[keptCount] = block;
            keptCount += 1;
        }
    }
    liveBlocks.length = keptCount;
    return { hitRects, drawableBlocks: liveBlocks };
}
