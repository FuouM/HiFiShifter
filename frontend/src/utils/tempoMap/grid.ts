/**
 * Tempo Map grid lines, snapping and viewport grid x positions for the ruler/background.
 * Part of the `utils/tempoMap.ts` barrel; import from there.
 */

import type { TempoGridLine, TempoMap } from "./types.ts";
import { beatsPerBarOf } from "./core.ts";
import { pointIndexAtSec } from "./query.ts";
import { beatToSec, secToBeat } from "./beats.ts";
import { tempoMapSegments } from "./display.ts";

// ────────────────────────────────────────────────────────────────────────────
// 网格与吸附
// ────────────────────────────────────────────────────────────────────────────

/**
 * 吸附到网格：把秒位置吸附到最近的网格线。
 *
 * 有 Tempo Map 时，网格线按“每段内局部对齐”生成（每个变化点处重新对齐小节/节拍，
 * 与时间标尺和背景网格完全一致），因此吸附也必须在当前生效段内做局部取整：
 * 以段起点为原点，把段内拍数吸附到 stepBeats 的整数倍。
 */
export function snapSecToTempoGrid(
    sec: number,
    map: TempoMap | null,
    stepBeats: number,
    fallbackBpm: number,
): number {
    const safeStep = Math.max(1e-9, stepBeats);
    const safeSec = Math.max(0, sec);
    if (!map || map.points.length === 0) {
        const stepSec = (safeStep * 60) / Math.max(1, fallbackBpm || 120);
        return Math.max(0, Math.round(safeSec / stepSec) * stepSec);
    }
    const idx = pointIndexAtSec(map, safeSec);
    const point = map.points[idx];
    const bpm = Math.max(1, point.bpm);
    const localBeat = (safeSec - point.positionSec) * (bpm / 60);
    let snappedLocal = Math.max(0, Math.round(localBeat / safeStep) * safeStep);
    // 就近取整可能越过段末（落进下一段的地界），而可见网格线只在段内
    // 生成 —— 钳到段末保证吸附落点始终落在一条可见网格线上。
    const nextPoint = map.points[idx + 1];
    if (nextPoint) {
        const segEndBeat = ((nextPoint.positionSec - point.positionSec) * bpm) / 60;
        snappedLocal = Math.min(snappedLocal, segEndBeat);
    }
    return point.positionSec + (snappedLocal * 60) / bpm;
}

/**
 * 生成 [startSec, endSec] 范围内的网格线（弱网格 + 小节强网格）。
 *
 * 有 Tempo Map 时，每个变化点处重新对齐小节/节拍（与标尺标签、barBeatAtSec 一致）：
 * - 弱网格线：每段内以段起点为原点、按 stepBeats 等距生成；
 * - 强网格线：每段内按该段拍号（beatsPerBar）取小节边界，段起点本身也是小节对齐点。
 */
export function buildTempoGridLines(args: {
    startSec: number;
    endSec: number;
    map: TempoMap | null;
    stepBeats: number;
    fallbackBpm: number;
    fallbackBeatsPerBar: number;
    /** Swing 强度（0-100）：弱网格奇数格向后偏移半步的最大百分比。 */
    swingPercent?: number;
    /** 强网格（小节线）抽取步长：仅绘制 k % strongStride === 0 的小节线（密度上限优化）。 */
    strongStride?: number;
}): TempoGridLine[] {
    const { startSec, endSec, map, stepBeats, fallbackBpm, fallbackBeatsPerBar } = args;
    if (endSec < startSec) return [];
    const safeStep = Math.max(1e-9, stepBeats);
    const swingPercent = Math.max(0, Math.min(100, args.swingPercent ?? 0));
    const strongStride = Math.max(1, Math.floor(args.strongStride ?? 1));
    const lines: TempoGridLine[] = [];

    const add = (sec: number, isBar: boolean, index?: number) => {
        if (!Number.isFinite(sec) || sec < startSec - 1e-9 || sec > endSec + 1e-9) return;
        lines.push(index === undefined ? { sec, isBar } : { sec, isBar, index });
    };
    /**
     * 某个拍位若恰好落在弱线栅格上，返回它的弱线索引；否则 `undefined`。
     *
     * 小节线用：让"同时是小节起点"的弱线在合并后仍携带索引（标签栅格只认索引），
     * 同时不让落在栅格之外的小节线混进标签序列。
     */
    const weakIndexOfBeat = (beat: number, step: number): number | undefined => {
        const ratio = beat / step;
        const rounded = Math.round(ratio);
        return Math.abs(ratio - rounded) < 1e-9 ? rounded : undefined;
    };
    const swingAt = (segBpm: number, index: number) => {
        if (swingPercent <= 0 || index % 2 === 0) return 0;
        return (swingPercent / 100) * 0.5 * safeStep * (60 / Math.max(1, segBpm));
    };

    if (!map || map.points.length === 0) {
        // 无 Tempo Map：均匀网格（全局拍坐标）。
        const startBeat = secToBeat(null, startSec, fallbackBpm);
        const endBeat = secToBeat(null, endSec, fallbackBpm);
        const firstIndex = Math.floor(startBeat / safeStep - 1e-9);
        const lastIndex = Math.ceil(endBeat / safeStep + 1e-9);
        for (let index = firstIndex; index <= lastIndex; index += 1) {
            if (index < 0) continue;
            const beat = index * safeStep;
            add(beatToSec(null, beat, fallbackBpm) + swingAt(fallbackBpm, index), false, index);
        }
        const bpb = Math.max(
            1,
            beatsPerBarOf({ numerator: fallbackBeatsPerBar || 4, denominator: 4 }),
        );
        const firstBarIndex = Math.floor(startBeat / bpb + 1e-9);
        const lastBarIndex = Math.ceil(endBeat / bpb - 1e-9);
        for (let k = firstBarIndex; k <= lastBarIndex; k += 1) {
            const barBeat = k * bpb;
            add(beatToSec(null, barBeat, fallbackBpm), true, weakIndexOfBeat(barBeat, safeStep));
        }
        lines.sort((a, b) => a.sec - b.sec);
        return lines;
    }

    // ── Tempo Map 路径：逐段局部对齐 ──
    const segments = tempoMapSegments(
        map,
        Math.max(endSec, map.points[map.points.length - 1].positionSec),
    );
    for (let i = 0; i < segments.length; i += 1) {
        const segment = segments[i];
        const segBpm = Math.max(1, segment.point.bpm);
        const segSecPerBeat = 60 / segBpm;
        const segBpb = Math.max(1, segment.beatsPerBar);
        const clampedStart = Math.max(segment.startSec, startSec);
        const clampedEnd = Math.min(segment.endSec, endSec);
        if (clampedEnd < clampedStart - 1e-9) continue;

        const localStartBeat = (clampedStart - segment.startSec) / segSecPerBeat;
        const localEndBeat = (clampedEnd - segment.startSec) / segSecPerBeat;
        // 段起点在**全局拍**坐标上的位置。网格按段内局部对齐（每个变化点处重新
        // 起拍），但索引必须全局单调 —— 若每段都从 0 重新编号，标尺标签判定
        // `index % stride === 0` 会让每个段起点（index 恒为 0）无条件获得标签，
        // 栅格在变化点处断裂（见 `TempoGridLine.index`）。
        const segStartBeat = secToBeat(map, segment.startSec, fallbackBpm);
        const segWeakOffset = Math.round(segStartBeat / safeStep);

        // 弱网格线（段内 stepBeats 的整数倍）。
        const firstWeak = Math.ceil(localStartBeat / safeStep - 1e-9);
        const lastWeak = Math.floor(localEndBeat / safeStep + 1e-9);
        for (let k = firstWeak; k <= lastWeak; k += 1) {
            if (k < 0) continue;
            add(
                segment.startSec + k * safeStep * segSecPerBeat + swingAt(segBpm, k),
                false,
                segWeakOffset + k,
            );
        }

        // 强网格线（段内小节边界；段起点本身也是对齐点）。
        const firstBar = Math.ceil(localStartBeat / segBpb - 1e-9);
        const lastBar = Math.floor(localEndBeat / segBpb + 1e-9);
        for (let k = firstBar; k <= lastBar; k += 1) {
            if (k < 0) continue;
            if (k % strongStride !== 0) continue;
            const barBeat = k * segBpb;
            add(
                segment.startSec + barBeat * segSecPerBeat,
                true,
                weakIndexOfBeat(segStartBeat + barBeat, safeStep),
            );
        }
    }

    lines.sort((a, b) => a.sec - b.sec);
    return lines;
}

// ────────────────────────────────────────────────────────────────────────────
// 标尺行渲染辅助
// ────────────────────────────────────────────────────────────────────────────

/**
 * 生成当前可见范围（带缓冲）内的显式网格线 x 像素坐标（内容坐标系），
 * 供 BackgroundGrid 直接绘制。无 Tempo Map 时返回 null（走均匀网格路径）。
 */
export function buildTempoGridLineXsForViewport(args: {
    tempoMap: TempoMap | null;
    scrollLeft: number;
    viewportWidth: number;
    pxPerSec: number;
    projectSec: number;
    stepBeats: number;
    fallbackBpm: number;
    fallbackBeatsPerBar: number;
    /** Swing 强度（0-100）。 */
    swingPercent?: number;
    /** 用户配置的最小网格线像素间距（弱线）。 */
    minSpacingPx?: number;
}): { weak: number[]; strong: number[] } | null {
    const {
        tempoMap,
        scrollLeft,
        viewportWidth,
        pxPerSec,
        projectSec,
        stepBeats,
        fallbackBpm,
        fallbackBeatsPerBar,
        swingPercent = 0,
        minSpacingPx = 8,
    } = args;
    if (!tempoMap || tempoMap.points.length === 0) return null;
    // 工程末尾之后继续填充：右边界取可见范围，不再钳到 projectSec。
    void projectSec;
    const bufferPx = Math.max(240, (Number.isFinite(viewportWidth) ? viewportWidth : 0) * 0.5);
    const startSec = Math.max(0, (scrollLeft - bufferPx) / Math.max(1e-9, pxPerSec));
    const endSec = Math.max(
        startSec,
        (scrollLeft + viewportWidth + bufferPx) / Math.max(1e-9, pxPerSec),
    );

    // 密度上限与均匀网格一致：弱网格 ~160 条、强网格 ~48 条，
    // 用户自定义最小像素间距时按其换算（仍保留绝对上限防卡死）。
    const maxWeak = Math.max(
        1,
        Math.min(
            160,
            Math.floor(
                (Number.isFinite(viewportWidth) ? Math.max(0, viewportWidth) : 0) /
                    Math.max(1, minSpacingPx),
            ) || 160,
        ),
    );
    const MAX_WEAK = maxWeak;
    const MAX_STRONG = Math.max(1, Math.ceil(maxWeak / 3));
    // ★ 先用“视口跨度”估算所需步长，再开始生成 —— 若以最细网格全量生成，
    // 长工程 + 细网格（如 2 小时 @960BPM、1/64）会先分配数百万条网格线，
    // 与“消除卡死”的目标背道而驰。
    // 工程末尾之后仍继续填充网格，因此跨度不能取“生成范围”（会随右侧空白
    // 区无限变长、把工程内的网格越估越粗）；以真实视口跨度估步长，样式才能
    // 与工程长度内的网格保持一致。
    const viewportSpanSec = Math.max(
        1e-9,
        (Number.isFinite(viewportWidth) ? Math.max(0, viewportWidth) : 0) /
            Math.max(1e-9, pxPerSec),
    );
    const spanBeats = Math.max(
        1e-9,
        secToBeat(tempoMap, startSec + viewportSpanSec, fallbackBpm) -
            secToBeat(tempoMap, startSec, fallbackBpm),
    );
    let weakStep = Math.max(1e-9, stepBeats);
    while (spanBeats / weakStep > MAX_WEAK) {
        weakStep *= 2;
    }
    // 强网格（小节线）抽取步长：按工程拍号近似估算每小节拍数。
    const bpbEst = Math.max(
        1,
        beatsPerBarOf({
            numerator: fallbackBeatsPerBar || 4,
            denominator: 4,
        }),
    );
    let strongStride = Math.max(1, Math.ceil(spanBeats / bpbEst / MAX_STRONG));

    const buildLines = () =>
        buildTempoGridLines({
            startSec,
            endSec,
            map: tempoMap,
            stepBeats: weakStep,
            fallbackBpm,
            fallbackBeatsPerBar,
            swingPercent,
            strongStride,
        });

    let weakLines = buildLines();
    // 兜底：分段对齐可能让估算偏少，仍保留按实际条数加倍的逻辑。
    while (weakLines.filter((l) => !l.isBar).length > MAX_WEAK) {
        weakStep *= 2;
        weakLines = buildLines();
    }
    // 不同段拍号/速度会让强线估算失准，同样按实际条数加粗抽取步长。
    while (weakLines.filter((l) => l.isBar).length > MAX_STRONG) {
        strongStride *= 2;
        weakLines = buildLines();
    }
    const weak = dedupeSorted(weakLines.filter((l) => !l.isBar).map((l) => l.sec * pxPerSec));
    const strong = dedupeSorted(weakLines.filter((l) => l.isBar).map((l) => l.sec * pxPerSec));
    return { weak, strong };
}

/** 去重（保留升序），消除相邻段边界处重复生成的网格线。 */
function dedupeSorted(values: number[]): number[] {
    const out: number[] = [];
    for (const v of values) {
        if (out.length === 0 || Math.abs(out[out.length - 1] - v) > 0.5) {
            out.push(v);
        }
    }
    return out;
}
