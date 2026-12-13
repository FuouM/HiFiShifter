/**
 * Pure text/geometry helpers for tempo-map flags: labels, effective "previous" values,
 * tooltip rows and the visible-flag window. No React.
 */

import type { ScaleLike } from "../../../../utils/musicalScales";
import { SCALE_LABELS } from "../../../../utils/musicalScales";
import {
    clampDenominator,
    effectiveScaleAtSec,
    effectiveTimeSignatureAt,
    formatTempoBpm,
    formatTimeSignature,
    tempoFlagLabelWidthPx,
    tempoPointFlagLabel,
} from "../../../../utils/tempoMap";
import type { TempoMap, TempoPoint } from "../../../../utils/tempoMap";
import { formatPositionText, type TimeValueFormatContext } from "../timeValueText";

/** ScaleLike → 显示文本（键音阶显示 "C / Am"，自定义音阶显示名称）。 */
export function scaleLikeLabel(scale: ScaleLike | null | undefined, name?: string): string | null {
    if (!scale) return null;
    if (Array.isArray(scale)) {
        return name || null;
    }
    return SCALE_LABELS[scale as keyof typeof SCALE_LABELS] ?? scale;
}

/** Project base values used when creating a change point. */
export interface TempoBaseFallback {
    bpm: number;
    beatsPerBar: number;
    denominator: number;
}

/** 新建变化点用的工程基准值：有 Tempo Map 时取 0 位置点，否则取工程记录。 */
export function resolveTempoBaseFallback(
    base: TempoMap | null,
    fallback: TempoBaseFallback,
): TempoBaseFallback {
    if (base && base.points.length > 0) {
        const sig = base.points[0].timeSignature ?? { numerator: 4, denominator: 4 };
        return {
            bpm: base.points[0].bpm,
            beatsPerBar: sig.numerator,
            denominator: sig.denominator,
        };
    }
    return fallback;
}

/** 某位置“之前”生效的拍号（用于“跟随之前的拍号”展示/解析；初始点之前即工程基准记录）。 */
export function previousTimeSignatureAt(
    tempoMap: TempoMap | null,
    positionSec: number,
    fallbackBeatsPerBar: number,
    fallbackDenominator: number | undefined,
): { numerator: number; denominator: number } {
    if (positionSec <= 1e-9) {
        return {
            numerator: Math.max(1, Math.min(32, Math.round(fallbackBeatsPerBar || 4))),
            denominator: clampDenominator(fallbackDenominator ?? 4),
        };
    }
    if (!tempoMap || tempoMap.points.length === 0) {
        return {
            numerator: Math.max(1, Math.min(32, Math.round(fallbackBeatsPerBar || 4))),
            denominator: clampDenominator(fallbackDenominator ?? 4),
        };
    }
    const idx = tempoMap.points.findIndex((p) => p.positionSec >= positionSec - 1e-6);
    // 新点位于最后一个点之后时 findIndex 返回 -1：此时“之前的拍号”
    // 是末点的生效值 —— 原实现 Math.max(0, -2)=0 会把末段拍号误显示
    // 为第一个点的拍号。
    const prevIndex = idx === -1 ? tempoMap.points.length - 1 : Math.max(0, idx - 1);
    return effectiveTimeSignatureAt(tempoMap, prevIndex);
}

/**
 * 变化点提示的四行（标签, 值）：位置按用户主/副时间单位显示；拍号/音阶为“跟随”时
 * 展示实际生效值。纯文本提示与富提示共用这一份数据。Returns null for a missing point.
 */
export function tempoFlagTooltipRows(
    tempoMap: TempoMap,
    pointIndex: number,
    args: {
        positionFormatCtx: TimeValueFormatContext;
        projectScale: ScaleLike | null;
        projectScaleName?: string;
        t: (key: string) => string;
    },
): Array<[string, string]> | null {
    const { positionFormatCtx, projectScale, projectScaleName, t } = args;
    const point = tempoMap.points[pointIndex];
    if (!point) return null;
    const positionLine = formatPositionText(point.positionSec, positionFormatCtx);
    const sig = effectiveTimeSignatureAt(tempoMap, pointIndex);
    const effScale = effectiveScaleAtSec(tempoMap, point.positionSec, projectScale ?? undefined);
    const effScaleLabel = scaleLikeLabel(effScale, projectScaleName) ?? "—";
    return [
        [t("tempo_map_tooltip_position"), positionLine],
        [t("tempo_map_tooltip_bpm"), formatTempoBpm(point.bpm)],
        [t("tempo_map_tooltip_time_signature"), formatTimeSignature(sig)],
        [t("tempo_map_tooltip_scale"), effScaleLabel],
    ];
}

/** A change-point flag inside the rendered window (content x in px). */
export interface VisibleTempoFlag {
    point: TempoPoint;
    left: number;
    isFirst: boolean;
    index: number;
}

/** Flags within the viewport plus a buffer (labels extend right of their anchor). */
export function collectVisibleTempoFlags(
    tempoMap: TempoMap,
    scrollLeft: number,
    viewportWidth: number,
    pxPerSec: number,
): VisibleTempoFlag[] {
    const bufferPx = Math.max(120, viewportWidth * 0.3);
    const leftPx = scrollLeft - bufferPx;
    const rightPx = scrollLeft + viewportWidth + bufferPx;
    const flags: VisibleTempoFlag[] = [];
    for (let i = 0; i < tempoMap.points.length; i += 1) {
        const left = tempoMap.points[i].positionSec * pxPerSec;
        if (left >= leftPx - 220 && left <= rightPx + 220) {
            flags.push({ point: tempoMap.points[i], left, isFirst: i === 0, index: i });
        }
    }
    return flags;
}

/** True when the flag's whole label is scrolled out past the viewport's left edge. */
export function isTempoFlagFullyOffscreen(
    point: TempoPoint,
    left: number,
    scrollLeft: number,
): boolean {
    return left + tempoFlagLabelWidthPx(tempoPointFlagLabel(point)) < scrollLeft;
}
