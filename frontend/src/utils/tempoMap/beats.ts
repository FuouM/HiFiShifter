/**
 * Tempo Map seconds <-> beats conversion and bar.beat decomposition.
 * Part of the `utils/tempoMap.ts` barrel; import from there.
 */

import type { BarBeat, TempoMap } from "./types.ts";
import { beatsPerBarOf, clampBpm } from "./core.ts";
import { effectiveTimeSignatures, pointIndexAtSec } from "./query.ts";

// ────────────────────────────────────────────────────────────────────────────
// 秒 ↔ 拍 双向转换
// ────────────────────────────────────────────────────────────────────────────

/** 每个变化点的全局拍位置缓存（由 sec 积分得到）。 */
export interface TempoMapBeatCache {
    map: TempoMap;
    fallbackBpm: number;
    /** 与 points 等长；第 i 个变化点位置对应的全局拍。 */
    pointBeats: number[];
    /** 每段拍速（拍/秒）。 */
    beatRates: number[];
}

export function buildBeatCache(map: TempoMap, fallbackBpm: number): TempoMapBeatCache {
    const safeBpm = Math.max(1, clampBpm(fallbackBpm));
    const pointBeats: number[] = [0];
    const beatRates: number[] = [];
    for (let i = 0; i < map.points.length; i += 1) {
        const point = map.points[i];
        // 与 snapSecToTempoGrid / buildTempoGridLines 一致：BPM 必须钳制，
        // 否则 0/负 BPM 会产生 0/负拍速（除零 → NaN/Infinity，负值 → 拍数递减）。
        const rate = Math.max(1, clampBpm(point.bpm)) / 60;
        beatRates.push(rate);
        if (i + 1 < map.points.length) {
            const next = map.points[i + 1];
            const spanSec = Math.max(0, next.positionSec - point.positionSec);
            pointBeats.push(pointBeats[i] + spanSec * rate);
        }
    }
    return { map, fallbackBpm: safeBpm, pointBeats, beatRates };
}

// 进程级 memo：secToBeat / beatToSec / beatToBarBeat 会被标尺刻度格式化
// 每帧调用上百次，直接调 buildBeatCache 意味着每帧 O(N)×数百次的数组
// 分配。TempoMap 在编辑时走不可变更新（新建 map/points），因此按
// map + points 引用 + fallbackBpm 缓存是安全的。
const beatCacheMemo = new WeakMap<TempoMap, TempoMapBeatCache>();

function getBeatCache(map: TempoMap, fallbackBpm: number): TempoMapBeatCache {
    const cached = beatCacheMemo.get(map);
    if (cached && cached.fallbackBpm === fallbackBpm && cached.map.points === map.points) {
        return cached;
    }
    const built = buildBeatCache(map, fallbackBpm);
    beatCacheMemo.set(map, built);
    return built;
}

/** 秒 → 全局拍。无 Tempo Map 时退化为恒定 BPM。 */
export function secToBeat(map: TempoMap | null, sec: number, fallbackBpm: number): number {
    const safeSec = Math.max(0, sec);
    if (!map || map.points.length === 0) {
        return (safeSec * Math.max(1, fallbackBpm || 120)) / 60;
    }
    const cache = getBeatCache(map, fallbackBpm);
    const idx = pointIndexAtSec(map, safeSec);
    const point = map.points[idx];
    return cache.pointBeats[idx] + (safeSec - point.positionSec) * cache.beatRates[idx];
}

/** 全局拍 → 秒。无 Tempo Map 时退化为恒定 BPM。 */
export function beatToSec(map: TempoMap | null, beat: number, fallbackBpm: number): number {
    const safeBeat = Math.max(0, beat);
    if (!map || map.points.length === 0) {
        return (safeBeat * 60) / Math.max(1, fallbackBpm || 120);
    }
    const cache = getBeatCache(map, fallbackBpm);
    const { points } = map;
    for (let i = points.length - 1; i >= 0; i -= 1) {
        if (safeBeat >= cache.pointBeats[i] - 1e-9) {
            return points[i].positionSec + (safeBeat - cache.pointBeats[i]) / cache.beatRates[i];
        }
    }
    return points[0].positionSec + safeBeat / cache.beatRates[0];
}

// ────────────────────────────────────────────────────────────────────────────
// 小节.拍 分解
// ────────────────────────────────────────────────────────────────────────────

/**
 * 全局拍 → 小节.拍.余量（bar/beat 1 起始）。
 *
 * 小节对齐规则（与 REAPER 的拍号变化语义一致）：
 * - 每段内部按该段拍号均匀分小节；
 * - 段末尾不足一小节的余拍计为“不完整小节”，小节号继续累加；
 * - 拍号变化点处重新开始小节对齐。
 */
export function beatToBarBeat(
    map: TempoMap | null,
    beat: number,
    fallbackBpm: number,
    fallbackBeatsPerBar: number,
): BarBeat {
    const safeBeat = Math.max(0, beat);
    if (!map || map.points.length === 0) {
        const bpb = Math.max(
            1,
            beatsPerBarOf({ numerator: fallbackBeatsPerBar || 4, denominator: 4 }),
        );
        const barIndex = Math.floor(safeBeat / bpb);
        const inBar = safeBeat - barIndex * bpb;
        const beatIndex = Math.floor(inBar);
        return { bar: barIndex + 1, beat: beatIndex + 1, sub: inBar - beatIndex };
    }

    const cache = getBeatCache(map, fallbackBpm);
    const { points } = map;
    // 每段生效拍号（跟随之前的拍号时解析为实际值）。
    const segmentSigs = effectiveTimeSignatures(map);
    let bar = 1;

    for (let i = 0; i < points.length; i += 1) {
        const segStartBeat = cache.pointBeats[i];
        const segEndBeat = i + 1 < points.length ? cache.pointBeats[i + 1] : Infinity;
        const bpb = Math.max(1, beatsPerBarOf(segmentSigs[i]));

        if (safeBeat < segEndBeat || !Number.isFinite(segEndBeat)) {
            const rel = safeBeat - segStartBeat;
            let fullBars = Math.floor(rel / bpb);
            const inBar = rel - fullBars * bpb;
            let beatIndex = Math.floor(inBar);
            let sub = inBar - beatIndex;
            // 消除浮点误差：拍内余量无限接近 1 时进位到下一拍
            // （否则标尺会出现 "4.2.1000" 这类不存在的格式）。
            if (sub > 1 - 1e-9) {
                beatIndex += 1;
                sub = 0;
                if (beatIndex >= bpb) {
                    fullBars += 1;
                    beatIndex = 0;
                }
            }
            return {
                bar: bar + fullBars,
                beat: beatIndex + 1,
                sub,
            };
        }

        const segLen = segEndBeat - segStartBeat;
        const fullBars = Math.floor(segLen / bpb);
        const leftover = segLen - fullBars * bpb;
        bar += fullBars + (leftover > 1e-9 ? 1 : 0);
    }
    // 末段的 segEndBeat 为 Infinity，循环必然在末段内 return ——
    // 此处不可达（旧版在这里有一段"超出工程末尾外推"的死代码）。
    return { bar, beat: 1, sub: 0 };
}

/** 秒 → 小节.拍.余量。 */
export function barBeatAtSec(
    map: TempoMap | null,
    sec: number,
    fallbackBpm: number,
    fallbackBeatsPerBar: number,
): BarBeat {
    return beatToBarBeat(map, secToBeat(map, sec, fallbackBpm), fallbackBpm, fallbackBeatsPerBar);
}
