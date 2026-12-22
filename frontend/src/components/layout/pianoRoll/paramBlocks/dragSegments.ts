/**
 * Block drag / transition math: value offsets, preview and commit write segments.
 * Split out of `../paramBlocks.ts`; importers keep using that module.
 */

import { isDynParam, DYN_VALUE_MAX, DYN_VALUE_MIN, clampParamWriteValue } from "../paramRanges";
import { modeCenterOfValues, paramBlockFrameSpan } from "./valueCenter";
import { type ParamBlockMember } from "../paramBlocks";

/**
 * 拖动时的**纵向值偏移**（唯一来源，预览与提交共用）。
 *
 * 音高 / 音分 / 度数 / 张力等是线性刻度，直接照指针位移。
 *
 * 对块拖动来说，`valueDelta` 本身就是指针在**值域纵轴**上的位移；把它再按
 * “锚点值”缩放会让块只移动一部分距离（锚点越小时越明显）。因此所有参数
 * 统一做线性偏移，保证块中心与指针同步；值域钳制仍由调用方的写入入口负责。
 */
export function clampParamBlockDragValue(args: {
    readonly param: string;
    readonly original: number;
    readonly valueDelta: number;
}): number {
    if (!Number.isFinite(args.original) || !Number.isFinite(args.valueDelta)) {
        return args.original;
    }
    const next = args.original + args.valueDelta;
    if (args.param === "pitch" && args.original === 0) return 0;
    if (isDynParam(args.param)) {
        // Negative dyn values are the "follow original" sentinel; a drag must
        // not materialize them. Positive targets clamp to the descriptor range
        // instead of collapsing below zero into the sentinel.
        if (args.original < 0) return args.original;
        return Math.min(DYN_VALUE_MAX, Math.max(DYN_VALUE_MIN, next));
    }
    return clampParamWriteValue(args.param, next);
}

function paramBlockDragValue(args: {
    readonly param: string;
    readonly original: number;
    readonly anchorValue: number;
    readonly valueDelta: number;
}): number {
    return clampParamBlockDragValue({
        param: args.param,
        original: args.original,
        valueDelta: args.valueDelta,
    });
}

/**
 * 块间圆滑：以相接点为对称中心，向左、右各作用 `transitionSec`。
 *
 * 过渡不是把原曲线替换成一条独立贝塞尔；它与相接点两侧的**原曲线**
 * 混合。左边界处权重 0（保留左块原走势），到相接点附近权重升高并平滑
 * 拉向目标值，再向右回落到右块原走势。两侧都改，但都不被覆盖。
 */
export function buildParamBlockTransitionSegments(args: {
    /** 相接点帧（左块右边界 = 右块左边界）。 */
    readonly boundaryFrame: number;
    /** 过渡宽度（帧），相接点左右各延展这么多帧。 */
    readonly widthFrames: number;
    readonly targetValue: number;
    /** 左块最左帧；过渡不能写出这个范围。 */
    readonly leftStartFrame: number;
    /** 右块最右帧；过渡不能写出这个范围。 */
    readonly rightEndFrame: number;
    /** 相接点两侧的原曲线；缺失时退回左 / 右块代表值。 */
    readonly sourceAt?: (frame: number) => number;
    readonly leftValue: number;
    readonly rightValue: number;
}): Array<{ startFrame: number; values: number[] }> {
    const width = Math.max(0, Math.floor(args.widthFrames));
    if (width <= 0) return [];
    const start = Math.max(args.leftStartFrame, args.boundaryFrame - width);
    const end = Math.min(args.rightEndFrame, args.boundaryFrame + width - 1);
    if (end < start) return [];
    const values: number[] = [];
    for (let frame = start; frame <= end; frame += 1) {
        /*
         * 以相接点为峰值的三角形权重：两端为 0、相接点为 1。
         * 目标值不是“覆盖”，只决定这一峰把原曲线拉多近。
         */
        const distance = Math.abs(frame - args.boundaryFrame);
        const t = Math.max(0, Math.min(1, 1 - distance / Math.max(1, width)));
        const smooth = t * t * (3 - 2 * t);
        const source = args.sourceAt?.(frame);
        const base = Number.isFinite(source)
            ? (source as number)
            : frame < args.boundaryFrame
              ? args.leftValue
              : args.rightValue;
        values.push(base + (args.targetValue - base) * smooth);
    }
    return values.length > 0 ? [{ startFrame: start, values }] : [];
}

/**
 * 手柄拖动时计算 live 预览：读取当前窗口的右块原曲线，按平滑权重拉向目标值。
 *
 * 与提交共用 `buildParamBlockTransitionSegments`，因此预览和最终写回后端
 * 是同一套数学；只写相接点右侧，左侧块永远不受影响。
 */
export function buildParamBlockTransitionPreview(args: {
    readonly boundaryFrame: number;
    readonly widthFrames: number;
    readonly targetValue: number;
    readonly leftStartFrame: number;
    readonly rightEndFrame: number;
    readonly leftValue: number;
    readonly rightValue: number;
    readonly paramView: {
        readonly startFrame: number;
        readonly stride: number;
        readonly edit: readonly number[];
    };
}): Array<{ startFrame: number; values: number[] }> {
    const pv = args.paramView;
    const stride = Math.max(1, Math.floor(pv.stride));
    const sourceAt = (frame: number): number => {
        const index = Math.round((frame - pv.startFrame) / stride);
        const value = pv.edit[index];
        return value !== undefined && Number.isFinite(value) ? value : args.targetValue;
    };
    return buildParamBlockTransitionSegments({ ...args, sourceAt });
}

/** 把全分辨率写入片段立即映射回当前参数窗口，供提交后的本地回显使用。 */
export function applyFullResSegmentsToParamView<
    T extends {
        readonly startFrame: number;
        readonly stride: number;
        readonly edit: readonly number[];
    },
>(args: {
    readonly paramView: T;
    readonly segments: readonly {
        readonly startFrame: number;
        readonly values: readonly number[];
    }[];
}): T & { readonly edit: number[] } {
    const next = args.paramView.edit.slice();
    const stride = Math.max(1, Math.round(args.paramView.stride) || 1);
    for (const segment of args.segments) {
        const startFrame = Math.floor(segment.startFrame);
        const firstIndex = Math.max(
            0,
            Math.ceil((startFrame - args.paramView.startFrame) / stride),
        );
        const lastIndex = Math.min(
            next.length - 1,
            Math.floor(
                (startFrame + segment.values.length - 1 - args.paramView.startFrame) / stride,
            ),
        );
        for (let targetIndex = firstIndex; targetIndex <= lastIndex; targetIndex += 1) {
            const frame = args.paramView.startFrame + targetIndex * stride;
            const value = segment.values[frame - startFrame];
            if (value === undefined) continue;
            next[targetIndex] = value;
        }
    }
    return { ...args.paramView, edit: next };
}

/** Compare committed values only at the frames actually sampled by the backend. */
export function paramViewContainsCommittedSegments(args: {
    readonly paramView: {
        readonly startFrame: number;
        readonly stride: number;
        readonly edit: readonly number[];
    };
    readonly segments: readonly {
        readonly startFrame: number;
        readonly values: readonly number[];
    }[];
    readonly tolerance?: number;
}): boolean {
    const stride = Math.max(1, Math.round(args.paramView.stride) || 1);
    const tolerance = Math.max(0, args.tolerance ?? 1e-5);
    let sampled = 0;
    for (const segment of args.segments) {
        if (segment.values.length === 0) return false;
        const startFrame = Math.floor(segment.startFrame);
        const endFrame = startFrame + segment.values.length - 1;
        const firstIndex = Math.max(
            0,
            Math.ceil((startFrame - args.paramView.startFrame) / stride),
        );
        const lastIndex = Math.min(
            args.paramView.edit.length - 1,
            Math.floor((endFrame - args.paramView.startFrame) / stride),
        );
        // Zero sampled frames means "not visible yet", not "already confirmed":
        // a committed segment can fall between two stride samples.
        if (firstIndex > lastIndex) return false;
        for (let index = firstIndex; index <= lastIndex; index += 1) {
            const frame = args.paramView.startFrame + index * stride;
            const value = segment.values[frame - startFrame];
            const current = args.paramView.edit[index];
            if (
                value === undefined ||
                current === undefined ||
                !Number.isFinite(current) ||
                !Number.isFinite(value) ||
                Math.abs(current - value) > tolerance
            ) {
                return false;
            }
            sampled += 1;
        }
    }
    return sampled > 0;
}

/** 快速拖动时 pointerup 可能没有对应的最后一条 pointermove；松手坐标必须优先。 */
export function resolveParamBlockDragRelease(args: {
    readonly didDrag: boolean;
    readonly startClientY: number;
    readonly lastMoveClientY: number;
    readonly releaseClientY: number;
    readonly startClientX?: number;
    readonly lastMoveClientX?: number;
    readonly releaseClientX?: number;
}): { readonly didDrag: boolean; readonly clientY: number } {
    const clientY = Number.isFinite(args.releaseClientY)
        ? args.releaseClientY
        : args.lastMoveClientY;
    const hasX =
        args.startClientX !== undefined &&
        Number.isFinite(args.startClientX) &&
        Number.isFinite(args.releaseClientX ?? args.lastMoveClientX);
    const clientX = hasX ? (args.releaseClientX ?? args.lastMoveClientX)! : args.startClientX;
    const moved = hasX
        ? Math.hypot(clientX! - args.startClientX!, clientY - args.startClientY) > 3
        : Math.abs(clientY - args.startClientY) > 3;
    return { didDrag: args.didDrag || (Number.isFinite(clientY) && moved), clientY };
}

/**
 * 拖动期间块的显示中心只由**手势起点 + 指针位移**决定。
 *
 * 在此之前，块的 y 位置由实时曲线主簇反算。即使最终曲线正确，低缩放的
 * stride、局部静音帧和异步窗口切换也会让每一帧算出的主簇略有不同，表现为
 * 块在上下两个像素位置之间闪烁；松手后的全分辨率曲线还会再算一次，造成
 * 最后一次回跳。拖动和交接期间直接投影这一个确定值，曲线仍独立实时更新。
 */
export function projectParamBlockDragDisplayValue(args: {
    readonly startValue: number | null;
    readonly valueDelta: number;
    readonly param: string;
    readonly snapToSemitone: boolean;
}): number | null {
    if (
        args.startValue === null ||
        !Number.isFinite(args.startValue) ||
        !Number.isFinite(args.valueDelta)
    ) {
        return null;
    }
    const value = clampParamWriteValue(args.param, args.startValue + args.valueDelta);
    return args.param === "pitch" && args.snapToSemitone ? Math.round(value) : value;
}

/**
 * 创建块时把对应曲线整体平移到目标值，保留原有起伏与滑音轮廓。
 * 音高 0 表示无声帧，保持不动。
 */
export function shiftParamBlockCurveValuesToTarget(args: {
    readonly values: readonly number[];
    readonly target: number;
    readonly param: string;
    readonly curveOwned?: boolean;
    readonly flatten?: boolean;
}): number[] {
    if (!Number.isFinite(args.target)) return args.values.slice();
    if (args.flatten) {
        return args.values.map((value) => {
            if (!Number.isFinite(value)) return value;
            if (args.param === "pitch") return value > 0 ? args.target : value;
            return args.target;
        });
    }
    const editable = args.values.filter(
        (value) => Number.isFinite(value) && (args.param !== "pitch" || value > 0),
    );
    if (editable.length === 0)
        return args.curveOwned ? args.values.map(() => args.target) : args.values.slice();
    const center =
        modeCenterOfValues(editable, {
            param: args.param,
            isPitch: args.param === "pitch",
        }) ?? editable[0];
    const delta = args.target - (center as number);
    return args.values.map((value) =>
        Number.isFinite(value) && (args.param !== "pitch" || value > 0) ? value + delta : value,
    );
}

/**
 * 把选中的块投影成逐帧写入片段。
 *
 * - 时间范围取块的真实区间（绘制用的缝隙不参与编辑）；
 * - 每个块独立取 `sourceAt`，所以多选时不会把别的块的曲线当基准；
 * - 重叠帧后写覆盖先写（稳定排序，可复现）；
 * - `valueDelta` 由 {@link paramBlockDragValue} 逐帧应用，pitch 的 0 哨兵保持 0。
 */
export function buildParamBlockDragSegments(args: {
    readonly blocks: readonly { readonly members: readonly ParamBlockMember[] }[];
    readonly framePeriodMs: number;
    readonly param: string;
    readonly anchorValue: number;
    readonly valueDelta: number;
    readonly sourceAt: (frame: number) => number;
    readonly fillEmptyPitch?: boolean;
}): Array<{ startFrame: number; values: number[] }> {
    const fp = Math.max(1e-6, args.framePeriodMs);
    const spans = args.blocks
        .flatMap((block) => block.members)
        .map((member) => {
            /*
             * 块时间区间必须转成**同一采样网格**的帧下标；预览的 stride 可能
             * 大于 1，写入函数会按 `(frame - startFrame) / stride` 反解。
             * 若这里按 1 帧对齐而预览按 stride 网格对齐，边缘会差一帧，
             * 拖动时块高度就会落在两个位置之间闪。
             */
            const span = paramBlockFrameSpan(member.startSec, member.endSec, fp);
            return { startFrame: span.startFrame, endFrame: span.endFrameExclusive - 1 };
        })
        .sort((a, b) => a.startFrame - b.startFrame);
    if (spans.length === 0) return [];

    const merged: Array<{ startFrame: number; endFrame: number }> = [];
    for (const span of spans) {
        const previous = merged[merged.length - 1];
        if (previous !== undefined && span.startFrame <= previous.endFrame) {
            previous.endFrame = Math.max(previous.endFrame, span.endFrame);
        } else {
            merged.push({ ...span });
        }
    }

    return merged
        .map((span) => {
            /*
             * 先把源值采一遍并缓存，再判断整段是否全静音。旧实现为了
             * `emptyPitch` 先跑一次 Array.from(sourceAt)，随后映射循环再跑
             * 一次；长块 / 高采样率下这是 O(2n) 加一份临时数组。
             */
            const length = span.endFrame - span.startFrame + 1;
            const sourceValues = new Array<number>(length);
            let hasAudiblePitch = false;
            for (let i = 0; i < length; i += 1) {
                const source = args.sourceAt(span.startFrame + i);
                sourceValues[i] = source;
                if (source > 0) hasAudiblePitch = true;
            }
            const emptyPitch =
                args.fillEmptyPitch === true && args.param === "pitch" && !hasAudiblePitch;
            const values: number[] = new Array<number>(length);
            for (let i = 0; i < length; i += 1) {
                const source = sourceValues[i];
                if (emptyPitch) {
                    values[i] = paramBlockDragValue({
                        param: args.param,
                        original: args.anchorValue,
                        anchorValue: args.anchorValue,
                        valueDelta: args.valueDelta,
                    });
                    continue;
                }
                if (args.param === "pitch" && source <= 0) {
                    values[i] = source;
                    continue;
                }
                values[i] = paramBlockDragValue({
                    param: args.param,
                    original: source,
                    anchorValue: args.anchorValue,
                    valueDelta: args.valueDelta,
                });
            }
            return { startFrame: span.startFrame, values };
        })
        .filter((segment) => segment.values.length > 0);
}

/**
 * 拖动块的**实时预览**：只返回受影响的逐帧值。
 *
 * 与提交使用同一 `paramBlockDragValue` 与同一区间合并逻辑；数据源固定为
 * **手势开始时的已提交曲线**（`pv.orig`），所以预览不会把上一帧结果再累加一次。
 * 降采样的预览与全分辨率提交只在采样密度上不同，公式不分叉。
 */
export function buildParamBlockPreviewSegments(args: {
    readonly blocks: readonly { readonly members: readonly ParamBlockMember[] }[];
    readonly framePeriodMs: number;
    readonly param: string;
    readonly anchorValue: number;
    readonly valueDelta: number;
    readonly fillEmptyPitch?: boolean;
    readonly pv: {
        readonly startFrame: number;
        readonly stride: number;
        readonly edit: readonly number[];
        readonly orig: readonly number[];
    };
}): Array<{ startFrame: number; values: number[] }> {
    const step = Math.max(1, Math.floor(args.pv.stride));
    return buildParamBlockDragSegments({
        blocks: args.blocks,
        framePeriodMs: args.framePeriodMs,
        param: args.param,
        anchorValue: args.anchorValue,
        valueDelta: args.valueDelta,
        fillEmptyPitch: args.fillEmptyPitch,
        sourceAt: (frame) => {
            const index = Math.round((frame - args.pv.startFrame) / step);
            /*
             * 预览必须一直以**手势起点**的已提交曲线为基准。若读 live edit，
             * 上一帧的预览会成为下一帧的原值，拖动会被累积放大；松手提交
             * 则从真实曲线重算，落点因此与控制路径不一致。
             */
            const base = args.pv.orig;
            return index >= 0 && index < base.length ? Number(base[index]) || 0 : 0;
        },
    });
}
