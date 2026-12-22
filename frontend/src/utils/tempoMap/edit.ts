/**
 * Tempo Map editing helpers: insert, update, clamp, remove and create change points.
 * Part of the `utils/tempoMap.ts` barrel; import from there.
 */

import type { ScaleLike } from "../musicalScales.ts";
import type { TempoMap, TempoPoint } from "./types.ts";
import {
    clampBpm,
    clampDenominator,
    clampNumerator,
    createTempoPointId,
    makeTimeSignature,
    normalizeScaleData,
    scaleLikeToScaleData,
} from "./core.ts";
import { effectiveTimeSignatureAt, tempoAtSec } from "./query.ts";

// ────────────────────────────────────────────────────────────────────────────
// 编辑辅助
// ────────────────────────────────────────────────────────────────────────────

/** 插入变化点（自动排序、去除与已有点过近的点）。 */
export function insertTempoPoint(map: TempoMap, point: TempoPoint): TempoMap {
    const points = [...map.points];
    // 与已有点过近（< 1e-6s）时不插入（规范化契约：不允许重复位置）。
    if (points.some((p) => Math.abs(p.positionSec - point.positionSec) < 1e-6)) {
        return { points };
    }
    const idx = points.findIndex((p) => p.positionSec > point.positionSec + 1e-6);
    if (idx < 0) points.push(point);
    else points.splice(idx, 0, point);
    return { points };
}

/**
 * 解析补丁后的位置秒数。
 *
 * 非有限值（NaN / ±Infinity）时**保留原值**，而不是折叠成 0。旧实现写作
 * `Number(x) || 0`，一旦上游吸附算出 NaN，标记会被静默瞬移到工程起点；接着它
 * 与 0 位置的工程基准点重合，被 `normalizeTempoMap` 的相邻去重直接删除，表现
 * 为"拖动一下标记就飞到最左边，然后消失、再也拖不动"。
 */
function resolvePatchedPositionSec(patched: number | undefined, current: number): number {
    const candidate = Number(patched ?? current);
    const base = Number.isFinite(candidate) ? candidate : Number(current);
    return Math.max(0, Number.isFinite(base) ? base : 0);
}

export function updateTempoPoint(
    map: TempoMap,
    id: string,
    patch: Partial<Omit<TempoPoint, "id">>,
): TempoMap {
    const positionPatched = patch.positionSec !== undefined;
    const points = map.points.map((p) => {
        if (p.id !== id) return p;
        return {
            ...p,
            ...patch,
            positionSec: resolvePatchedPositionSec(patch.positionSec, p.positionSec),
            bpm: clampBpm(Number(patch.bpm ?? p.bpm)),
            timeSignature:
                patch.timeSignature === undefined
                    ? p.timeSignature
                    : patch.timeSignature == null
                      ? null
                      : makeTimeSignature(
                            patch.timeSignature.numerator,
                            patch.timeSignature.denominator,
                        ),
            scale: patch.scale === undefined ? p.scale : normalizeScaleData(patch.scale),
        };
    });
    if (positionPatched) {
        // 位置变化可能破坏“按 positionSec 升序”的不变量（拖拽快速跨越相邻点等），
        // 重新排序并钉住 0 位置点 —— 下游 pointIndexAtSec（二分查找）、
        // buildBeatCache（积分）等都依赖严格升序。
        points.sort((a, b) => a.positionSec - b.positionSec);
        if (points.length > 0 && points[0].positionSec > 1e-9) {
            points[0] = { ...points[0], positionSec: 0 };
        }
    }
    return { points };
}

/**
 * 把变化点的目标位置钳制到相邻点之间（拖拽用）。
 *
 * 【为什么不简单写成 `min(max(prev, sec), max(next, prev))`】
 * 旧式写法在 `next <= prev`（相邻点过近，或末点的工程上限低于前一个点）时会把
 * 上界退化成 `prev`，于是点被**永久钉死**在 `prev` 上：此后无论怎么拖都只能得
 * 到同一个值。这正是"拖一下就飞到最左边、之后再也拖不动"的成因。
 *
 * 这里保证：下界恒为 `prevSec`；上界仅在其严格大于下界时生效，否则视为无上界。
 * 因此点永远不会进入"上下界重合、动弹不得"的退化状态。
 *
 * @param maxSec 末点的位置上限（工程/视口末尾）。仅当大于下限时生效；
 *               传 `Infinity` 表示不设上限。
 */
export function clampTempoPointSec(args: {
    points: readonly TempoPoint[];
    pointId: string;
    desiredSec: number;
    /** 相邻点最小间距（秒），避免两点重合后被规范化去重。 */
    minGapSec: number;
    maxSec: number;
}): number {
    const { points, pointId, desiredSec, minGapSec, maxSec } = args;
    const index = points.findIndex((point) => point.id === pointId);
    if (index < 0) return desiredSec;

    const gap = Number.isFinite(minGapSec) ? Math.max(0, minGapSec) : 0;
    // 0 位置点是工程基准记录（调用方已禁止拖动），这里仍给出安全下界。
    const prevSec = index > 0 ? points[index - 1].positionSec + gap : 0;
    const hasNext = index + 1 < points.length;
    const rawUpperSec = hasNext ? points[index + 1].positionSec - gap : maxSec;

    const upperSec =
        Number.isFinite(rawUpperSec) && rawUpperSec > prevSec
            ? rawUpperSec
            : Number.POSITIVE_INFINITY;

    const candidate = Number.isFinite(desiredSec) ? desiredSec : prevSec;
    const clamped = Math.min(Math.max(prevSec, candidate), upperSec);
    // 数值兜底：任何异常都退回到下界，绝不返回 NaN（会瞬移到 0）。
    return Number.isFinite(clamped) ? Math.max(prevSec, clamped) : prevSec;
}

/** 删除变化点；删除最后一个点或第一个点（map 只剩它）时返回 null。 */
export function removeTempoPoint(map: TempoMap, id: string): TempoMap | null {
    const points = map.points.filter((p) => p.id !== id);
    if (points.length === 0) return null;
    // 第一个点必须位于 0：若删除了 0 位置的点，把下一个点钉到 0。
    if (points[0].positionSec > 1e-9) {
        points[0] = { ...points[0], positionSec: 0 };
        // 钉到 0 的点成为工程基准记录：必须显式携带拍号。
        if (!points[0].timeSignature) {
            const sig = effectiveTimeSignatureAt(
                map,
                map.points.findIndex((p) => p.id === points[0].id),
            );
            points[0] = { ...points[0], timeSignature: sig };
        }
    }
    return { points };
}

/**
 * 创建位于 sec 的新变化点：
 * - BPM 继承该位置当前生效值；拍号默认“跟随之前的拍号”（timeSignature: null）；
 * - 音阶默认“跟随工程音阶”（scale: null）。
 * 首次创建（map 为 null）时，0 位置初始点即工程基准记录：携带工程 BPM/拍号/音阶。
 *
 * 返回 `created` 表示是否真的插入了新点：当目标位置与既有过近点
 * （< 1e-6s）冲突时，`point` 为该**既有点**且 `created` 为 false ——
 * 调用方应选中/编辑返回的 point，而不是拿一个未插入的“幽灵点”进入
 * 选中/内联编辑状态（旧实现会让 UI 呈现一个不存在的新点）。
 */
export function createTempoPointAt(
    map: TempoMap | null,
    sec: number,
    fallback: { bpm: number; beatsPerBar: number; denominator?: number },
    opts?: { projectScale?: ScaleLike; projectScaleName?: string },
): { map: TempoMap; point: TempoPoint; created: boolean } {
    const at = tempoAtSec(map, sec, fallback);
    const point: TempoPoint = {
        id: createTempoPointId(),
        positionSec: Math.max(0, sec),
        bpm: at.bpm,
        // 新添加的变化点默认“跟随之前的拍号”。
        timeSignature: null,
        scale: null,
    };
    if (!map) {
        const first: TempoPoint = {
            id: createTempoPointId(),
            positionSec: 0,
            bpm: clampBpm(fallback.bpm),
            // 初始点即工程基准记录：显式携带工程拍号。
            timeSignature: {
                numerator: clampNumerator(fallback.beatsPerBar || 4),
                denominator: clampDenominator(fallback.denominator ?? 4),
            },
            // 初始点即工程基准记录：携带工程音阶（键或自定义音级）。
            scale: scaleLikeToScaleData(opts?.projectScale, opts?.projectScaleName),
        };
        if (point.positionSec <= 1e-9) {
            // 新建位置即 0：直接以工程基准点作为初始点（必须显式携带拍号/音阶，
            // 否则后续序列化会把 numerator/denominator 写成 null，后端按 4/4 物化，
            // 与工程基准（如 3/4）不一致）。
            return { map: { points: [first] }, point: first, created: true };
        }
        return { map: { points: [first, point] }, point, created: true };
    }
    const nextMap = insertTempoPoint(map, point);
    if (nextMap.points.includes(point)) {
        return { map: nextMap, point, created: true };
    }
    // 插入被拒（与既有过近点冲突）：返回既有点本身。
    const existing =
        map.points.find((p) => Math.abs(p.positionSec - point.positionSec) < 1e-6) ?? point;
    return { map: nextMap, point: existing, created: false };
}
