/**
 * Tempo Map constants, clamps, formatting and normalization / backend (de)serialization.
 * Part of the `utils/tempoMap.ts` barrel; import from there.
 */

import type { ScaleLike } from "../musicalScales.ts";
import { isScaleKey, normalizeCustomScaleNotes } from "../musicalScales.ts";
import type { TempoMap, TempoMapScaleData, TempoPoint, TempoTimeSignature } from "./types.ts";

// ────────────────────────────────────────────────────────────────────────────
// 常量与基础工具
// ────────────────────────────────────────────────────────────────────────────

export const TEMPO_BPM_MIN = 10;
export const TEMPO_BPM_MAX = 960;
export const TEMPO_NUMERATOR_MAX = 32;
export const TEMPO_DENOMINATORS = [1, 2, 4, 8, 16, 32] as const;

let tempoPointIdCounter = 0;

export function createTempoPointId(): string {
    tempoPointIdCounter += 1;
    return `tp_${Date.now().toString(36)}_${tempoPointIdCounter}`;
}

export function clampBpm(bpm: number): number {
    if (!Number.isFinite(bpm)) return 120;
    return Math.min(TEMPO_BPM_MAX, Math.max(TEMPO_BPM_MIN, bpm));
}

/**
 * 两份 Tempo Map 是否**语义相同**（用于回声幂等：相同则保留旧引用）。
 *
 * 【为什么需要】后端回声会用一个**新的** `tempoMap` 对象替换状态里的引用，而标尺
 * 刻度的 memo 依赖该引用 —— 滚轮 / 拖拽这类连续手势里，每次提交都会因此多出一次
 * 全量重算（标尺"抽搐"的放大器之一）。后端没有真正改动地图时，保留旧引用即可。
 *
 * 比较**不含 `id`**：id 是前端内部标识，跨一次后端往返可能重新生成，用它比较会让
 * 守卫永远失效（那比没有守卫更糟：看起来有幂等，实际每次都判定为"变了"）。
 */
export function isSameTempoMap(a: TempoMap | null, b: TempoMap | null): boolean {
    if (a === b) return true;
    if (!a || !b) return false;
    if (a.points.length !== b.points.length) return false;
    for (let i = 0; i < a.points.length; i += 1) {
        const left = a.points[i];
        const right = b.points[i];
        if (Math.abs(left.positionSec - right.positionSec) > 1e-9) return false;
        if (Math.abs(left.bpm - right.bpm) > 1e-9) return false;
        const leftSig = left.timeSignature ?? null;
        const rightSig = right.timeSignature ?? null;
        if ((leftSig?.numerator ?? null) !== (rightSig?.numerator ?? null)) return false;
        if ((leftSig?.denominator ?? null) !== (rightSig?.denominator ?? null)) return false;
        if (JSON.stringify(left.scale ?? null) !== JSON.stringify(right.scale ?? null)) {
            return false;
        }
    }
    return true;
}

export function clampNumerator(numerator: number): number {
    if (!Number.isFinite(numerator)) return 4;
    return Math.min(TEMPO_NUMERATOR_MAX, Math.max(1, Math.round(numerator)));
}

export function clampDenominator(denominator: number): number {
    const rounded = Math.round(denominator);
    return (TEMPO_DENOMINATORS as readonly number[]).includes(rounded) ? rounded : 4;
}

export function isTempoMapEmpty(map: TempoMap | null | undefined): boolean {
    return !map || map.points.length === 0;
}

/** 每小节拍数（拍号为“分子个 4/分母 音符”，一小节 = numerator * 4 / denominator 拍）。 */
export function beatsPerBarOf(sig: TempoTimeSignature): number {
    const denominator = clampDenominator(sig.denominator);
    return (clampNumerator(sig.numerator) * 4) / denominator;
}

/** 构造已钳制的拍号。 */
export function makeTimeSignature(numerator: number, denominator: number): TempoTimeSignature {
    return {
        numerator: clampNumerator(numerator),
        denominator: clampDenominator(denominator),
    };
}

/** 从不可信数据构造拍号；分子/分母任一缺失或非法时返回 null。 */
export function normalizeTimeSignature(
    value:
        | {
              numerator?: number | null;
              denominator?: number | null;
          }
        | null
        | undefined,
): TempoTimeSignature | null {
    if (!value) return null;
    const numerator = Number(value.numerator);
    const denominator = Number(value.denominator);
    if (!Number.isFinite(numerator) || !Number.isFinite(denominator)) return null;
    return makeTimeSignature(numerator, denominator);
}

/** 格式化 BPM 显示（整数则无小数；其余保留最多 3 位小数，去除多余尾零）。 */
export function formatTempoBpm(bpm: number): string {
    const rounded = Math.round(bpm * 1000) / 1000;
    return String(rounded);
}

/**
 * 把滚轮步进应用到变化点文本的 **BPM 部分**，其余文本**原样保留**。
 *
 * 【为什么是"替换前导数字"而不是"解析后再序列化"】内联输入框里的文本可能包含
 * 用户手打的、解析器无法识别的片段（音阶别名、注释性文字）。若按解析结果重建
 * 文本，这些内容会被抹掉 —— 而用户的要求恰恰是"保留其他参数不变"。只替换开头
 * 那个数字 token，其余部分逐字符保留，"不变"是字面成立的。
 *
 * @param direction +1 增大、-1 减小。
 * @param step 步长（普通 1，精细调整修饰键下 0.1）。
 * @returns 新文本；文本不以数字开头、或已到 BPM 边界（值不变）时返回 `null`。
 */
export function applyWheelToTempoText(
    text: string,
    direction: 1 | -1,
    step: number,
): string | null {
    const match = /^(\s*)(\d+(?:\.\d+)?)([\s\S]*)$/.exec(text);
    if (!match) return null;
    const [, leading, numberText, rest] = match;
    const current = Number(numberText);
    if (!Number.isFinite(current)) return null;
    const next = clampBpm(Math.round((current + direction * step) * 1000) / 1000);
    if (Math.abs(next - current) < 1e-9) return null;
    return `${leading}${formatTempoBpm(next)}${rest}`;
}

/** 拍号显示文本，如 "4/4"、"3/4"。 */
export function formatTimeSignature(sig: TempoTimeSignature): string {
    return `${clampNumerator(sig.numerator)}/${clampDenominator(sig.denominator)}`;
}

// ────────────────────────────────────────────────────────────────────────────
// 规范化 / 序列化
// ────────────────────────────────────────────────────────────────────────────

/**
 * 规范化 TempoMap：
 * - 按位置排序；位置过近（< 1e-6s）的重复点只保留第一个；
 * - 第一个点必须位于 0（不足则用 fallback 值补一个，并携带工程音阶 —— 初始点即工程基准记录）；
 * - 第一个点必须显式携带拍号（它是工程基准记录，不存在“之前”可跟随）；
 *   其余点拍号为 null 时表示“跟随之前的拍号”。
 * - 无点返回 null。
 */
export function normalizeTempoMap(
    map: TempoMap | null | undefined,
    fallbackBpm: number,
    fallbackBeatsPerBar: number,
    opts?: {
        projectScale?: ScaleLike;
        projectScaleName?: string;
        /** 工程基准拍号分母（无 Tempo Map 时的工程记录值；默认 4）。 */
        projectDenominator?: number;
    },
): TempoMap | null {
    if (!map || !Array.isArray(map.points)) return null;

    const fallback = clampNumerator(fallbackBeatsPerBar || 4);
    const fallbackDenominator = clampDenominator(opts?.projectDenominator ?? 4);
    const raw: TempoPoint[] = [];
    for (const rawPoint of map.points) {
        if (!rawPoint || typeof rawPoint.id !== "string" || !rawPoint.id) continue;
        raw.push({
            id: rawPoint.id,
            positionSec: Math.max(0, Number(rawPoint.positionSec) || 0),
            bpm: clampBpm(Number(rawPoint.bpm)),
            timeSignature: normalizeTimeSignature(rawPoint.timeSignature),
            scale: normalizeScaleData(rawPoint.scale),
        });
    }
    // 先排序再去重：输入乱序时，相邻的重复位置（如 [5, 0, 0.0000005]）必须
    // 在排序后才能可靠合并，否则会同时保留，破坏“位置严格递增”的契约。
    raw.sort((a, b) => a.positionSec - b.positionSec);
    const points: TempoPoint[] = [];
    for (const p of raw) {
        if (
            points.length > 0 &&
            Math.abs(points[points.length - 1].positionSec - p.positionSec) < 1e-6
        ) {
            continue;
        }
        points.push(p);
    }
    if (points.length === 0) return null;

    if (points[0].positionSec > 1e-9) {
        points.unshift({
            id: createTempoPointId(),
            positionSec: 0,
            bpm: clampBpm(fallbackBpm),
            timeSignature: { numerator: fallback, denominator: fallbackDenominator },
            // 初始点即工程基准记录：携带工程音阶（键或自定义音级）。
            scale: scaleLikeToScaleData(opts?.projectScale, opts?.projectScaleName),
        });
    }
    points[0].positionSec = 0;
    // 初始点必须显式携带拍号：缺失（非法输入）时用工程基准值物化。
    if (!points[0].timeSignature) {
        points[0] = {
            ...points[0],
            timeSignature: { numerator: fallback, denominator: fallbackDenominator },
        };
    }
    return { points };
}

export function normalizeScaleData(
    scale: TempoMapScaleData | null | undefined,
): TempoMapScaleData | null {
    if (!scale) return null;
    const key = typeof scale.key === "string" && isScaleKey(scale.key) ? scale.key : undefined;
    const notes = Array.isArray(scale.notes) ? normalizeCustomScaleNotes(scale.notes) : undefined;
    if (!key && (!notes || notes.length === 0)) return null;
    return {
        key,
        name: typeof scale.name === "string" ? scale.name : undefined,
        notes,
    };
}

/**
 * 后端（camelCase）→ 前端 TempoMap。
 *
 * 后端 `TimelineStatePayload.tempo_map` 是变化点的“裸数组”
 * （`Option<Vec<TempoPointPayload>>` 直接序列化），不是 `{ points: [...] }` 包装对象；
 * 同时容忍旧的包装形状，保证任何后端版本都不被误判为“无 Tempo Map”。
 */
export function fromBackendTempoMap(
    data: unknown,
    fallbackBpm: number,
    fallbackBeatsPerBar: number,
    opts?: {
        projectScale?: ScaleLike;
        projectScaleName?: string;
        projectDenominator?: number;
    },
): TempoMap | null {
    const maybeWrapped = data as { points?: unknown } | null;
    const rawPoints: unknown = Array.isArray(data) ? data : maybeWrapped?.points;
    if (!Array.isArray(rawPoints)) return null;
    return normalizeTempoMap(
        {
            points: rawPoints.map((p) => {
                const item = p as {
                    id?: string;
                    positionSec?: number;
                    bpm?: number;
                    numerator?: number | null;
                    denominator?: number | null;
                    scale?: TempoMapScaleData | null;
                };
                const timeSignature =
                    item.numerator != null && item.denominator != null
                        ? makeTimeSignature(Number(item.numerator), Number(item.denominator))
                        : null;
                return {
                    id: String(item.id ?? createTempoPointId()),
                    positionSec: Number(item.positionSec ?? 0),
                    bpm: Number(item.bpm ?? fallbackBpm),
                    timeSignature,
                    scale: item.scale ?? null,
                };
            }),
        },
        fallbackBpm,
        fallbackBeatsPerBar,
        opts,
    );
}

/**
 * 前端 TempoMap → 后端（camelCase）载荷：变化点“裸数组”（null = 清除）。
 * 与后端 `set_timeline_tempo_map(tempoMap: Option<Vec<TempoPointPayload>>)` 参数一致。
 * 拍号跟随之前的拍号时 numerator/denominator 序列化为 null。
 */
export function toBackendTempoMap(map: TempoMap | null): Array<{
    id: string;
    positionSec: number;
    bpm: number;
    numerator: number | null;
    denominator: number | null;
    scale: {
        key: string | null;
        name: string | null;
        notes: number[] | null;
    } | null;
}> | null {
    if (!map) return null;
    return map.points.map((p) => ({
        id: p.id,
        positionSec: p.positionSec,
        bpm: p.bpm,
        numerator: p.timeSignature?.numerator ?? null,
        denominator: p.timeSignature?.denominator ?? null,
        scale: p.scale
            ? {
                  key: p.scale.key ?? null,
                  name: p.scale.name ?? null,
                  notes: p.scale.notes ? [...p.scale.notes] : null,
              }
            : null,
    }));
}

/** 将变化点的音阶数据转换为 ScaleLike；无法解析返回 null。 */
export function scaleDataToScaleLike(data: TempoMapScaleData | null | undefined): ScaleLike | null {
    if (!data) return null;
    if (typeof data.key === "string" && isScaleKey(data.key)) return data.key;
    if (Array.isArray(data.notes) && data.notes.length > 0) {
        return normalizeCustomScaleNotes(data.notes);
    }
    return null;
}

/** 将 ScaleLike（含自定义音阶名）转换为变化点音阶数据；无法解析返回 null。 */
export function scaleLikeToScaleData(
    scale: ScaleLike | null | undefined,
    name?: string,
): TempoMapScaleData | null {
    if (!scale) return null;
    if (Array.isArray(scale)) {
        return { name: name ?? "", notes: [...scale] };
    }
    return { key: scale as string };
}
