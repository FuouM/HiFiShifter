/**
 * Tempo Map queries: governing point, effective time signatures and scales at a time.
 * Part of the `utils/tempoMap.ts` barrel; import from there.
 */

import type { ScaleLike } from "../musicalScales.ts";
import { normalizeCustomScaleNotes } from "../musicalScales.ts";
import type { TempoAtSec, TempoMap, TempoPoint, TempoTimeSignature } from "./types.ts";
import { clampBpm, clampNumerator, scaleDataToScaleLike } from "./core.ts";

// ────────────────────────────────────────────────────────────────────────────
// 查询
// ────────────────────────────────────────────────────────────────────────────

/** 返回 governing `sec` 的变化点下标（最后一个 positionSec <= sec 的点）。 */
export function pointIndexAtSec(map: TempoMap, sec: number): number {
    const { points } = map;
    const target = Math.max(0, sec);
    let lo = 0;
    let hi = points.length - 1;
    while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        if (points[mid].positionSec <= target + 1e-9) lo = mid;
        else hi = mid - 1;
    }
    return lo;
}

/** 工程基准拍号（无 Tempo Map 时退化为该值；防御性默认 4/4）。 */
export const DEFAULT_TIME_SIGNATURE: TempoTimeSignature = { numerator: 4, denominator: 4 };

/**
 * 计算每个变化点“生效拍号”的一趟扫描结果（与 points 等长）：
 * 从前往后携带最近一个显式拍号；0 位置点必须显式（规范化保证），
 * 因此任何位置都有确定的值。
 *
 * 结果按 map 引用缓存（WeakMap）：TempoMap 是不可变更新（每次编辑产生新
 * 引用），而该函数被标尺/网格热路径每帧数百次调用，逐次 map 重建数组
 * 是纯浪费。
 */
const effectiveTimeSignaturesCache = new WeakMap<TempoMap, TempoTimeSignature[]>();

export function effectiveTimeSignatures(map: TempoMap): TempoTimeSignature[] {
    const cached = effectiveTimeSignaturesCache.get(map);
    if (cached) return cached;
    let carry: TempoTimeSignature | null = null;
    const result = map.points.map((point) => {
        if (point.timeSignature) carry = point.timeSignature;
        return carry ?? DEFAULT_TIME_SIGNATURE;
    });
    effectiveTimeSignaturesCache.set(map, result);
    return result;
}

/** 下标处变化点的生效拍号（跟随之前的拍号时解析为实际值）。 */
export function effectiveTimeSignatureAt(map: TempoMap, index: number): TempoTimeSignature {
    const safeIndex = Math.min(Math.max(0, index), map.points.length - 1);
    return effectiveTimeSignatures(map)[safeIndex];
}

export function tempoAtSec(
    map: TempoMap | null,
    sec: number,
    fallback: { bpm: number; beatsPerBar: number },
): TempoAtSec {
    if (!map || map.points.length === 0) {
        const beatsPerBar = clampNumerator(fallback.beatsPerBar || 4);
        return { bpm: clampBpm(fallback.bpm), numerator: beatsPerBar, denominator: 4 };
    }
    const idx = pointIndexAtSec(map, sec);
    const point = map.points[idx];
    const sig = effectiveTimeSignatures(map)[idx];
    return {
        bpm: point.bpm,
        numerator: sig.numerator,
        denominator: sig.denominator,
    };
}

export function pointAtSec(map: TempoMap, sec: number): TempoPoint {
    return map.points[pointIndexAtSec(map, sec)];
}
/**
 * 查询 sec 位置生效的音阶：
 * - 从该位置向前找最近一个携带音阶的变化点（音阶为 null 的变化点是透明的，
 *   表示“跟随之前的音阶”，不重置为工程音阶）；
 * - 找不到则返回工程音阶。
 */
export function effectiveScaleAtSec(
    map: TempoMap | null,
    sec: number,
    projectScale: ScaleLike | undefined,
): ScaleLike | undefined {
    if (!map || map.points.length === 0) return projectScale;
    const target = Math.max(0, sec);
    for (let i = pointIndexAtSec(map, target); i >= 0; i -= 1) {
        const scale = scaleDataToScaleLike(map.points[i].scale);
        if (scale) return scale;
    }
    return projectScale;
}

/**
 * 查询某个变化点“之前”生效的音阶（用于“跟随之前的音阶”文案）：
 * 0 位置初始点之前的音阶即工程音阶；其它位置返回其前一个点的生效音阶。
 */
export function previousScaleAtSec(
    map: TempoMap | null,
    positionSec: number,
    projectScale: ScaleLike | undefined,
): ScaleLike | undefined {
    if (positionSec <= 1e-9) return projectScale;
    return effectiveScaleAtSec(map, positionSec - 1e-6, projectScale);
}

/**
 * 查询 [startSec, endSec] 范围内生效过的音阶变化（位置 + 音阶）。
 *
 * 除范围内的显式变化点外，还包含“管辖范围起点”的变化点（起点之前最近一个
 * 显式音阶变化）—— 它虽然位于范围之外，但决定了范围起点的生效音阶，
 * 用于判断“工程音阶”选项是否受 Tempo Map 影响时不能遗漏。
 */
export function scaleChangesInRange(
    map: TempoMap | null,
    startSec: number,
    endSec: number,
): Array<{ positionSec: number; scale: ScaleLike }> {
    if (!map || endSec < startSec) return [];
    const out: Array<{ positionSec: number; scale: ScaleLike }> = [];
    for (const point of map.points) {
        if (point.positionSec > endSec + 1e-9) break;
        const scale = scaleDataToScaleLike(point.scale);
        if (!scale) continue;
        if (point.positionSec < startSec - 1e-9) {
            // 管辖范围起点的变化点：始终保留（放在结果首位）。
            if (out.length === 0) {
                out.push({ positionSec: point.positionSec, scale });
            } else {
                out[0] = { positionSec: point.positionSec, scale };
            }
            continue;
        }
        out.push({ positionSec: point.positionSec, scale });
    }
    return out;
}

/**
 * 音阶签名（用于缓存失效比较）：工程音阶 + 各音阶变化点的 (位置, 音阶)。
 */
export function tempoMapScaleSignature(
    map: TempoMap | null,
    projectScale: ScaleLike | undefined,
): string {
    const parts: string[] = [];
    parts.push(`proj:${scaleSignaturePart(projectScale)}`);
    if (map) {
        for (const point of map.points) {
            const scale = scaleDataToScaleLike(point.scale);
            if (scale) {
                parts.push(`${point.positionSec.toFixed(6)}:${scaleSignaturePart(scale)}`);
            }
        }
    }
    return parts.join("|");
}

function scaleSignaturePart(scale: ScaleLike | undefined): string {
    if (!scale) return "-";
    if (Array.isArray(scale)) return normalizeCustomScaleNotes(scale).join(",");
    return scale as string;
}
