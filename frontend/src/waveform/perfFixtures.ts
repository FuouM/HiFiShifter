/**
 * Synthetic data source and scene-row builder for waveform perf benchmarks; benchmark/test use only, never referenced by production code.
 * Design notes: docs/frontend/waveform/perfFixtures.md
 */

import type { WaveformPeakResolver, WaveformPeakView } from "./geometry.js";
import type { WaveformSceneClip, WaveformSceneRow } from "./sceneBuilder.js";

/** 合成数据的采样率，与主流音频素材一致。 */
const DEFAULT_SAMPLE_RATE = 44100;

/**
 * 默认 mipmap 除数因子：L2（最粗档）。
 *
 * 与 mipmap L2 档的除数因子（4096）同值。小缩放下
 * `selectLevel(samplesPerPixel)` 对 spp > 1024 一律返回 2，故基准用这一档。
 */
const DEFAULT_DIVISION_FACTOR = 4096;

export interface SyntheticPeakSourceOptions {
    sampleRate?: number;
    divisionFactor?: number;
    /** 每个源文件的媒体时长（秒）。默认 60。 */
    mediaDurationSec?: number;
}

export interface SyntheticPeakSource {
    /** 可直接传给 `buildWaveformGeometry` 的解析器。 */
    getPeaks: WaveformPeakResolver;
    /**
     * 已被请求的次数。
     *
     * 用于验证「per-clip 固定开销」假设：`buildWaveformGeometry` 对每个
     * segment 恰好调用一次，因此该计数应等于可见 segment 数。
     */
    callCount(): number;
    resetCount(): void;
}

/**
 * 线性同余伪随机数发生器。
 *
 * 基准必须**可复现**：跨运行、跨机器得到同一份峰值数据，否则耗时的抖动会
 * 淹没优化效果。故不用 `Math.random()`。
 */
function createRng(seed: number): () => number {
    let state = seed >>> 0;
    return () => {
        state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
        return state / 0x1_0000_0000;
    };
}

/** 由字符串派生 32 位种子（FNV-1a 变体），保证同一路径得到同一份数据。 */
function seedFromPath(sourcePath: string): number {
    let hash = 0x811c9dc5;
    for (let i = 0; i < sourcePath.length; i += 1) {
        hash ^= sourcePath.charCodeAt(i);
        hash = Math.imul(hash, 0x01000193) >>> 0;
    }
    return hash >>> 0;
}

/**
 * 创建合成峰值源。
 *
 * 流程：按 `sourcePath` 惰性生成一份 min/max 数组并缓存（每个源文件只生成
 * 一次，模拟 mipmap 缓存命中后的稳态）；每次 `getPeaks` 按请求的时间区间
 * 切出 subarray 视图返回。
 *
 * 切片公式与 `waveformMipmapStore.getBestSliceView()` 保持一致：
 *   startIdx = floor(startSec * sampleRate / divisionFactor)
 *   endIdx   = min(length, ceil((startSec + durationSec) * sampleRate / divisionFactor))
 *   dataStartSec    = startIdx * divisionFactor / sampleRate
 *   dataDurationSec = (endIdx - startIdx) * divisionFactor / sampleRate
 */
export function createSyntheticPeakSource(
    options: SyntheticPeakSourceOptions = {},
): SyntheticPeakSource {
    const sampleRate = options.sampleRate ?? DEFAULT_SAMPLE_RATE;
    const divisionFactor = options.divisionFactor ?? DEFAULT_DIVISION_FACTOR;
    const mediaDurationSec = options.mediaDurationSec ?? 60;

    const peakCount = Math.max(1, Math.ceil((mediaDurationSec * sampleRate) / divisionFactor));
    const cache = new Map<string, { min: Float32Array; max: Float32Array }>();
    let calls = 0;

    /**
     * 生成一条带包络的伪音频峰值。
     *
     * 纯均匀随机会让每列的 min/max 都接近满量程，导致 `geometry.ts` 的聚合
     * 结果与真实音频不同（真实音频大部分区域远低于峰值）。这里叠一层缓慢
     * 变化的包络，使峰值分布更接近实际素材。
     */
    const create = (sourcePath: string) => {
        const rng = createRng(seedFromPath(sourcePath));
        const min = new Float32Array(peakCount);
        const max = new Float32Array(peakCount);
        for (let i = 0; i < peakCount; i += 1) {
            const envelope = 0.2 + 0.75 * Math.abs(Math.sin(i * 0.017));
            const peak = envelope * (0.35 + 0.65 * rng());
            max[i] = peak;
            min[i] = -peak * (0.55 + 0.45 * rng());
        }
        return { min, max };
    };

    const getPeaks: WaveformPeakResolver = (
        sourcePath,
        _sourceSampleRate,
        sourceStartSec,
        sourceDurationSec,
    ): WaveformPeakView | null => {
        calls += 1;
        let peaks = cache.get(sourcePath);
        if (peaks === undefined) {
            peaks = create(sourcePath);
            cache.set(sourcePath, peaks);
        }

        const startIdx = Math.max(0, Math.floor((sourceStartSec * sampleRate) / divisionFactor));
        const endIdx = Math.min(
            peaks.min.length,
            Math.ceil(((sourceStartSec + sourceDurationSec) * sampleRate) / divisionFactor),
        );
        if (endIdx <= startIdx) return null;

        return {
            min: peaks.min.subarray(startIdx, endIdx),
            max: peaks.max.subarray(startIdx, endIdx),
            dataStartSec: (startIdx * divisionFactor) / sampleRate,
            dataDurationSec: ((endIdx - startIdx) * divisionFactor) / sampleRate,
        };
    };

    return {
        getPeaks,
        callCount: () => calls,
        resetCount: () => {
            calls = 0;
        },
    };
}

/** 场景行构造所需的最小 clip 信息。 */
export interface SceneRowClip {
    id: string;
    trackId: string;
    startSec: number;
    lengthSec: number;
}

export interface SceneRowBuildArgs {
    tracks: ReadonlyArray<{ id: string }>;
    clips: ReadonlyArray<SceneRowClip>;
    /** 轨道行高（CSS 像素）。 */
    rowHeight: number;
    /** 波形带相对行顶的偏移，对应 `CLIP_HEADER_HEIGHT`。 */
    waveformTopPx?: number;
    /** 波形带高度；未指定时按 `rowHeight - 顶部偏移 - 底部留白` 计算。 */
    waveformHeightPx?: number;
    /** clip 的源路径；默认每个 clip 一个独立源文件。 */
    sourcePathOf?: (clip: { id: string; trackId: string }) => string;
    /**
     * 每侧淡变时长（秒），缺省 0（无淡变）。
     *
     * 【为什么要能造淡变】`buildWaveformGeometry` 的「恒定增益」快路径在段与
     * 淡变区相交时按**逐列**退让：淡变区之外的列仍走快路径，区内的列走切片。
     * 缺省 fixture 的淡变恒为 0，这条混合路径在基准里完全看不见。
     */
    fadeSec?: number;
}

/**
 * 把纯数据 clip 组装成 `WaveformSceneRow[]`。
 *
 * 与 `TimelineWaveformSurface` 的运行时构造保持一致：一个轨道一行，
 * `topPx` 为内容绝对坐标，波形带位于 header 之下。
 *
 * 说明：这里**不**走 `clipToSceneClip()`，因为那需要完整的 `ClipInfo`
 * （含 Redux 里的淡变、增益、loop 等字段）；基准只需最小可用投影，
 * 其余字段取生产默认值即可。
 */
export function buildSceneRows(args: SceneRowBuildArgs): WaveformSceneRow[] {
    const waveformTopPx = args.waveformTopPx ?? 18;
    const waveformHeightPx =
        args.waveformHeightPx ?? Math.max(1, args.rowHeight - waveformTopPx - 2);
    const sourcePathOf = args.sourcePathOf ?? ((clip) => `/media/${clip.id}.wav`);
    const fadeSec = args.fadeSec ?? 0;

    const byTrack = new Map<string, SceneRowClip[]>();
    for (const clip of args.clips) {
        const bucket = byTrack.get(clip.trackId);
        if (bucket) bucket.push(clip);
        else byTrack.set(clip.trackId, [clip]);
    }

    return args.tracks.map((track, trackIndex) => {
        const clips = byTrack.get(track.id) ?? [];
        const sceneClips: WaveformSceneClip[] = clips.map((clip) => ({
            id: clip.id,
            sourcePath: sourcePathOf(clip),
            startSec: clip.startSec,
            lengthSec: clip.lengthSec,
            sourceStartSec: 0,
            sourceEndSec: clip.lengthSec,
            durationSec: clip.lengthSec,
            sourceSampleRate: DEFAULT_SAMPLE_RATE,
            playbackRate: 1,
            reversed: false,
            loopEnabled: false,
            amplitudeGain: 1,
            muted: false,
            fadeInSec: fadeSec,
            fadeOutSec: fadeSec,
            fadeInShape: 0,
            fadeInDir: 0,
            fadeOutShape: 0,
            fadeOutDir: 0,
        }));

        return {
            topPx: trackIndex * args.rowHeight,
            waveformTopPx,
            waveformHeightPx,
            clips: sceneClips,
        };
    });
}
