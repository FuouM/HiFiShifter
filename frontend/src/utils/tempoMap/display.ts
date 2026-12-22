/**
 * Tempo Map display helpers: flag labels, floating label, hit test, text parsing and segments.
 * Part of the `utils/tempoMap.ts` barrel; import from there.
 */

import type { ScaleLike } from "../musicalScales.ts";
import { SCALE_KEYS, SCALE_LABELS, normalizeCustomScaleNotes } from "../musicalScales.ts";
import type { TempoMap, TempoMapScaleData, TempoPoint, TempoTimeSignature } from "./types.ts";
import {
    TEMPO_DENOMINATORS,
    TEMPO_NUMERATOR_MAX,
    beatsPerBarOf,
    clampBpm,
    clampDenominator,
    clampNumerator,
    formatTempoBpm,
    formatTimeSignature,
    scaleDataToScaleLike,
} from "./core.ts";
import { effectiveTimeSignatures, pointIndexAtSec } from "./query.ts";

// ────────────────────────────────────────────────────────────────────────────
// 变化点旗帜文本与“悬浮标签”（viewport 左侧的黏性参数标签）
// ────────────────────────────────────────────────────────────────────────────

/**
 * 变化点旗帜的展示文本：
 * - 拍号与音阶都跟随：`120`；
 * - 仅拍号显式：`120 4/4`；
 * - 仅音阶显式：`120 - C / Am`；
 * - 都显式：`120 4/4 - C / Am`。
 * 标尺行旗帜与视口左侧悬浮标签共用，保证内容一致。
 */
export function tempoPointFlagLabel(point: TempoPoint): string {
    let label = formatTempoBpm(point.bpm);
    if (point.timeSignature) {
        label += ` ${formatTimeSignature(point.timeSignature)}`;
    }
    const scaleLabel = tempoPointScaleShortLabel(point.scale);
    if (scaleLabel) {
        label += ` - ${scaleLabel}`;
    }
    return label;
}

/** 变化点音阶的短标签（无音阶数据时返回 null）。 */
export function tempoPointScaleShortLabel(
    scale: TempoMapScaleData | null | undefined,
): string | null {
    if (!scale) return null;
    if (scale.key) {
        return SCALE_LABELS[scale.key as keyof typeof SCALE_LABELS] ?? scale.key;
    }
    if (scale.name) return scale.name;
    return "…";
}

/** 旗帜文本宽度估算（px，9px 字号等宽近似：每字符 6px + 内边距 16px）。 */
export function tempoFlagLabelWidthPx(label: string): number {
    return label.length * 6 + 16;
}

export interface TempoFloatingLabelState {
    /** 悬浮标签应展示的文本（画面最左侧可见位置所在段的参数）。 */
    label: string;
    /** 管辖画面最左侧的旗帜是否已完全滚出画面左侧（此时才需要悬浮标签）。 */
    governingOffscreen: boolean;
    /** 是否有任何旗帜与悬浮标签显示区域重叠（重叠时隐藏悬浮标签）。 */
    blocked: boolean;
}
/**
 * 计算视口左侧“悬浮标签”的显示状态。
 *
 * 时间轴是连续的画布，而画面只是其中一个小窗口：当管辖画面最左侧的
 * 变化点旗帜（蓝色标签）滚出画面左侧后，用户无从得知该段的参数，
 * 因此在标尺行最左侧显示一个悬浮标签。规则：
 * - 管辖旗帜完全在画面左侧之外时才显示；
 * - 任何旗帜（尤其是从左侧进入画面的下一个旗帜）与悬浮标签区域
 *   重叠时隐藏，避免互相遮挡。
 */
export function computeTempoFloatingLabelState(args: {
    tempoMap: TempoMap;
    scrollLeft: number;
    pxPerSec: number;
    chipExtraWidthPx?: number;
    marginPx?: number;
}): TempoFloatingLabelState {
    const { tempoMap, scrollLeft, pxPerSec, chipExtraWidthPx = 14, marginPx = 10 } = args;
    const safePx = Math.max(1e-9, pxPerSec);
    const leftSec = Math.max(0, scrollLeft / safePx);
    // 空 map 防御：无变化点时不存在管辖旗帜（调用方通常已过滤，但这里不能越界）。
    if (tempoMap.points.length === 0) {
        return { label: "", governingOffscreen: false, blocked: false };
    }
    const idx = pointIndexAtSec(tempoMap, leftSec);
    const governing = tempoMap.points[idx];
    const label = tempoPointFlagLabel(governing);
    const chipWidthEst = tempoFlagLabelWidthPx(label) + chipExtraWidthPx;
    const gx = governing.positionSec * safePx - scrollLeft;
    const governingOffscreen = gx + tempoFlagLabelWidthPx(label) < -2;
    let blocked = false;
    for (const p of tempoMap.points) {
        const x = p.positionSec * safePx - scrollLeft;
        if (x < chipWidthEst + marginPx && x + tempoFlagLabelWidthPx(tempoPointFlagLabel(p)) > -2) {
            blocked = true;
            break;
        }
    }
    return { label, governingOffscreen, blocked };
}

/**
 * 判断某个内容坐标点击（秒）是否命中一个变化点旗帜的可视范围
 * （从点的位置向右延伸整个旗帜文本的宽度）。返回命中点的下标，未命中返回 null。
 */
export function tempoPointHitTest(
    map: TempoMap,
    clickedSec: number,
    pxPerSec: number,
): number | null {
    const clickPx = Math.max(0, clickedSec) * Math.max(1e-9, pxPerSec);
    let bestIndex: number | null = null;
    let bestDist = Infinity;
    for (let i = 0; i < map.points.length; i += 1) {
        const p = map.points[i];
        const left = p.positionSec * Math.max(1e-9, pxPerSec);
        const width = tempoFlagLabelWidthPx(tempoPointFlagLabel(p));
        const hitRight = left + width + 8;
        if (clickPx < left - 4 || clickPx > hitRight) continue;
        // 命中的点：与旗帜边缘的最小距离（用于多个旗帜重叠时选择最近者）。
        const dist = Math.min(Math.abs(clickPx - left), Math.abs(clickPx - hitRight));
        if (dist < bestDist) {
            bestDist = dist;
            bestIndex = i;
        }
    }
    return bestIndex;
}

/**
 * 解析变化点旗帜文本，供旗帜内联编辑使用。解析失败返回 null（调用方静默放弃、不应用）。
 *
 * 支持的格式与旗帜展示完全一致：
 * - `120`                    → 仅 BPM（拍号、音阶都跟随之前）；
 * - `120 4/4`                → BPM + 显式拍号（音阶跟随）；
 * - `120 - C / Am`           → BPM + 显式音阶（拍号跟随）；
 * - `120 4/4 - C / Am`       → BPM + 拍号 + 音阶。
 *
 * 规则：
 * - BPM：浮点数（钳制 10-960）；
 * - 拍号：`分子/分母`，分子 1-32、分母限 {1,2,4,8,16,32}；
 * - 音阶（可选，` - ` 之后）：匹配内置音阶显示标签（如 "C / Am"）、
 *   裸键名（如 "C"）或自定义音阶预设名；无法识别时整体解析失败；
 * - 无音阶部分 → scale = null（跟随工程音阶）；无拍号部分 → timeSignature = null（跟随之前的拍号）。
 */
export function parseTempoPointText(
    text: string,
    customPresets: ReadonlyArray<{ id: string | number; name: string; notes: number[] }>,
): {
    bpm: number;
    timeSignature: TempoTimeSignature | null;
    scale: TempoMapScaleData | null;
} | null {
    const raw = text.trim();
    if (!raw) return null;

    // `BPM [拍号][ - 音阶]`（BPM 可能带小数；音阶部分用第一个 ` - ` 分隔，
    // 音阶名自身可以包含 `-`；拍号部分仅在以数字开头时识别，避免误吞
    // `120 - C / Am` 这种“拍号跟随、音阶显式”的输入）。
    const headMatch = /^(\d+(?:\.\d+)?)(?:\s+(\d+)\s*\/\s*(\d+))?(?:\s*-\s*(.*))?$/.exec(raw);
    if (!headMatch) return null;
    const bpm = clampBpm(Number(headMatch[1]));
    const sigText = headMatch[2];
    const denText = headMatch[3];
    const scaleText = (headMatch[4] ?? "").trim();

    let timeSignature: TempoTimeSignature | null = null;
    if (sigText !== undefined && denText !== undefined) {
        const numerator = Number(sigText);
        const denominator = Number(denText);
        if (!Number.isFinite(numerator) || !Number.isFinite(denominator)) return null;
        if (numerator < 1 || numerator > TEMPO_NUMERATOR_MAX) return null;
        if (!(TEMPO_DENOMINATORS as readonly number[]).includes(denominator)) return null;
        timeSignature = {
            numerator: clampNumerator(numerator),
            denominator: clampDenominator(denominator),
        };
    }

    if (!scaleText) {
        return { bpm, timeSignature, scale: null };
    }

    // 内置键（直接键名）。
    if ((SCALE_KEYS as readonly string[]).includes(scaleText)) {
        return { bpm, timeSignature, scale: { key: scaleText } };
    }
    // 内置音阶显示标签（"C / Am" 等，反向查表）。
    for (const key of SCALE_KEYS) {
        if (SCALE_LABELS[key] === scaleText) {
            return { bpm, timeSignature, scale: { key } };
        }
    }
    // 自定义音阶预设名。
    const preset = customPresets.find((p) => p.name === scaleText);
    if (preset) {
        return {
            bpm,
            timeSignature,
            scale: { name: preset.name, notes: [...preset.notes] },
        };
    }
    return null;
}

export interface TempoSegment {
    startSec: number;
    endSec: number;
    point: TempoPoint;
    /** 该段生效音阶（null = 跟随工程音阶）。 */
    scale: ScaleLike | null;
    /** 该段生效拍号（跟随之前的拍号时已解析为实际值）。 */
    timeSignature: TempoTimeSignature;
    /** 该段生效每小节拍数。 */
    beatsPerBar: number;
}

/** 把 TempoMap 展开为显示段（截断到 [0, projectSec]）。 */
export function tempoMapSegments(map: TempoMap | null, projectSec: number): TempoSegment[] {
    const endSec = Math.max(0, projectSec);
    if (!map || map.points.length === 0) {
        return [];
    }
    const segmentSigs = effectiveTimeSignatures(map);
    const segments: TempoSegment[] = [];
    for (let i = 0; i < map.points.length; i += 1) {
        const startSec = map.points[i].positionSec;
        const nextSec = i + 1 < map.points.length ? map.points[i + 1].positionSec : endSec;
        if (startSec > endSec) break;
        const timeSignature = segmentSigs[i];
        segments.push({
            startSec,
            endSec: Math.max(startSec, Math.min(nextSec, endSec)),
            point: map.points[i],
            // 仅当该变化点显式携带音阶覆盖时才非 null（null = 跟随工程音阶）。
            scale: scaleDataToScaleLike(map.points[i].scale),
            timeSignature,
            beatsPerBar: Math.max(1, beatsPerBarOf(timeSignature)),
        });
    }
    return segments;
}

/**
 * 计算 [startSec, endSec] 内逐段生效的音阶（合并相邻同音阶段）。
 * 返回 null 表示无 Tempo Map 音阶数据（调用方可退回单音阶渲染路径）。
 * 段内 scale 为 null 表示该段跟随工程音阶（不高亮）。
 */
export function buildScaleSegments(
    map: TempoMap | null,
    projectScale: ScaleLike | undefined,
    startSec: number,
    endSec: number,
): Array<{ startSec: number; endSec: number; scale: ScaleLike | null }> | null {
    if (!map || map.points.length === 0) return null;
    const segments = tempoMapSegments(map, endSec);
    if (segments.length === 0) return null;

    const out: Array<{ startSec: number; endSec: number; scale: ScaleLike | null }> = [];
    let current: ScaleLike | null | undefined = undefined;
    for (const seg of segments) {
        if (seg.endSec <= startSec + 1e-9) continue;
        if (seg.startSec >= endSec - 1e-9) continue;
        const explicit = scaleDataToScaleLike(seg.point.scale);
        if (explicit) current = explicit;
        else if (current === undefined) current = projectScale ?? null;
        const clampedStart = Math.max(seg.startSec, startSec);
        const clampedEnd = Math.min(seg.endSec, endSec);
        const effective = current ?? null;
        const last = out[out.length - 1];
        if (
            last &&
            Math.abs(last.endSec - clampedStart) < 1e-6 &&
            scaleLikeEquals(last.scale, effective)
        ) {
            last.endSec = clampedEnd;
            continue;
        }
        out.push({ startSec: clampedStart, endSec: clampedEnd, scale: effective });
    }
    return out;
}

/** 两个音阶是否等价（内置键按名比较；自定义音阶按规范化音级集合比较）。 */
export function scaleLikeEquals(
    a: ScaleLike | null | undefined,
    b: ScaleLike | null | undefined,
): boolean {
    if (a === b) return true;
    if (!a || !b) return false;
    if (Array.isArray(a) && Array.isArray(b)) {
        const na = normalizeCustomScaleNotes(a);
        const nb = normalizeCustomScaleNotes(b);
        return na.length === nb.length && na.every((v, i) => v === nb[i]);
    }
    return !Array.isArray(a) && !Array.isArray(b) && a === b;
}
