/**
 * Block value statistics and vertical projection: frame spans, mode centers, row height, labels.
 * Split out of `../paramBlocks.ts`; importers keep using that module.
 */

export const PARAM_BLOCK_ROW_HEIGHT_MULTIPLIER = 1.2;

/**
 * 块内参数值的**高密度簇中心**（默认块位置算法）。
 *
 * 不再是算术均值：先按 `binWidth` 分箱，取样本权重最高的主簇；相邻箱按半权
 * 计入，避免值恰好落在箱边界时被拆成两簇。簇内以实际样本取均值，因此多峰
 * 材料落在“大部分帧所在的位置”，长颤音的对称极值也不会抬高块。
 * 密度接近（差值在 1/8 内）时取更靠近中位数的簇，保持视觉稳定。
 *
 * @param binWidth 显式箱宽；缺省由 {@link inferBlockBinWidth} 按参数量级推断。
 */
/**
 * 块秒区间 → 统一采样帧跨度。所有预览 / 提交 / 反算都走这里，
 * 避免 ceil/round 混用导致边缘样本不一致。
 */
export function paramBlockFrameSpan(
    startSec: number,
    endSec: number,
    framePeriodMs: number,
): { startFrame: number; endFrameExclusive: number } {
    const fp = Math.max(1e-6, framePeriodMs);
    const startFrame = Math.max(0, Math.round((startSec * 1000) / fp));
    const endFrameExclusive = Math.max(startFrame + 1, Math.round((endSec * 1000) / fp));
    return { startFrame, endFrameExclusive };
}

export function averageParamValueInSpan(args: {
    readonly startSec: number;
    readonly endSec: number;
    readonly values: readonly number[];
    readonly startFrame: number;
    readonly stride: number;
    readonly framePeriodMs: number;
    /** 参数是否为音高：跳过 <= 0 的无声帧，避免把静音拉低块高。 */
    readonly isPitch: boolean;
    /** 参数名，用于选择箱宽 / 静音判定。 */
    readonly param?: string;
    /** 显式箱宽（参数值单位）；缺省按参数推断。 */
    readonly binWidth?: number;
}): number | null {
    const fp = Math.max(1e-6, args.framePeriodMs);
    const stride = Math.max(1, Math.floor(args.stride));
    if (!Array.isArray(args.values) || args.values.length === 0) return null;
    const { startFrame, endFrameExclusive: endFrame } = paramBlockFrameSpan(
        args.startSec,
        args.endSec,
        fp,
    );
    /*
     * The block start is not necessarily on the paramView sample grid. Start at
     * the first sample at or after the block start; iterating from blockStart
     * would read a sample before the block and miss the block's last sample.
     */
    const firstFrame =
        args.startFrame + Math.ceil((startFrame - args.startFrame) / stride) * stride;
    const samples: number[] = [];
    for (let frame = firstFrame; frame < endFrame; frame += stride) {
        const index = (frame - args.startFrame) / stride;
        if (index < 0 || index >= args.values.length) continue;
        const value = Number(args.values[index]);
        if (!Number.isFinite(value)) continue;
        if (args.isPitch && value <= 0) continue;
        samples.push(value);
    }
    if (samples.length === 0) {
        /*
         * 块短于一个采样步长时 firstFrame >= endFrame，严格循环一个样本都取不到。
         * 回退到块内最近的一个采样（而不是返回 null 让块没有高度）。
         */
        const index = Math.max(
            0,
            Math.min(args.values.length - 1, Math.round((startFrame - args.startFrame) / stride)),
        );
        const sampleFrame = args.startFrame + index * stride;
        // Never borrow a sample outside the block; a missing value belongs to
        // the display-only fallback chain, not to this sampled center.
        if (sampleFrame >= startFrame && sampleFrame < endFrame) {
            const value = Number(args.values[index]);
            if (Number.isFinite(value) && !(args.isPitch && value <= 0)) samples.push(value);
        }
    }
    return modeCenterOfValues(samples, {
        param: args.param,
        isPitch: args.isPitch,
        binWidth: args.binWidth,
    });
}

/**
 * 一组参数值的密度众数中心（纯函数，宿主与面板共用）。
 *
 * 返回主簇的**样本均值**：箱只用于找出主簇，最终位置仍由真实样本决定，
 * 不会出现半音格的量化跳变。
 */
export function modeCenterOfValues(
    values: readonly number[],
    opts?: {
        readonly param?: string;
        readonly isPitch?: boolean;
        readonly binWidth?: number;
    },
): number | null {
    if (values.length === 0) return null;
    const sorted = values
        .filter((value) => Number.isFinite(value))
        .slice()
        .sort((a, b) => a - b);
    if (sorted.length === 0) return null;
    if (sorted.length === 1) return sorted[0] as number;
    const middle = Math.floor(sorted.length / 2);
    const median =
        sorted.length % 2 === 0
            ? ((sorted[middle - 1] as number) + (sorted[middle] as number)) / 2
            : (sorted[middle] as number);
    const q1 = sorted[Math.floor(sorted.length * 0.25)] as number;
    const q3 = sorted[Math.floor(sorted.length * 0.75)] as number;
    const spread = q3 - q1;
    const fallback = inferBlockBinWidth(opts?.param, opts?.isPitch === true, median);
    const binWidth = Math.max(
        1e-9,
        Number.isFinite(opts?.binWidth) && (opts?.binWidth as number) > 0
            ? (opts?.binWidth as number)
            : spread > fallback * 0.25
              ? Math.max(fallback, spread / 12)
              : fallback,
    );

    const counts = new Map<number, number[]>();
    for (const value of sorted) {
        // 相对中位数分箱：整组值平移 delta 后 median 与 bin 归属同步平移，
        // 主簇不会因绝对分箱边界改变而换一个峰。
        const bin = Math.floor((value - median) / binWidth);
        const bucket = counts.get(bin);
        if (bucket === undefined) counts.set(bin, [value]);
        else bucket.push(value);
    }
    const bins = [...counts.keys()].sort((a, b) => a - b);
    let best: { weight: number; center: number; distance: number } | null = null;
    for (const bin of bins) {
        const own = counts.get(bin) ?? [];
        const prev = counts.get(bin - 1) ?? [];
        const next = counts.get(bin + 1) ?? [];
        // 主箱必须非空；相邻箱只加权，不与主箱争夺“峰”的身份。
        if (own.length === 0) continue;
        const merged = [...prev, ...own, ...next];
        const weight = own.length + prev.length * 0.5 + next.length * 0.5;
        const center = merged.reduce((sum, value) => sum + value, 0) / merged.length;
        const candidate = {
            weight,
            center,
            distance: Math.abs(center - median),
        };
        /*
         * 只接受**明显更密**的簇；密度接近时保留第一个峰，并优先更靠近中位数的
         * 那个。不能让“后遍历到的峰”凭 1 个样本的差就替换，否则稳定音上零星
         * 的滑音会把整块拖走。
         */
        if (
            best === null ||
            candidate.weight > best.weight * 1.125 ||
            (candidate.weight >= best.weight * 0.875 && candidate.distance < best.distance - 1e-9)
        ) {
            best = candidate;
        }
    }
    return best === null ? (sorted[0] as number) : best.center;
}

/**
 * 从宿主镜像的逐帧采样中求某时间段的代表值。
 *
 * 采样窗口与块不相交时返回 null（宿主回退到 spec 的快照值），而不是伪造 0。
 */
export function modeCenterOfValuesInSamples(
    startSec: number,
    endSec: number,
    samples: {
        readonly values: readonly number[];
        readonly startFrame: number;
        readonly stride: number;
        readonly framePeriodMs: number;
        readonly isPitch: boolean;
        readonly param: string;
        readonly binWidth?: number;
    },
): number | null {
    if (samples.values.length === 0) return null;
    const fp = Math.max(1e-6, samples.framePeriodMs);
    const stride = Math.max(1, Math.floor(samples.stride));
    const { startFrame, endFrameExclusive: endFrame } = paramBlockFrameSpan(startSec, endSec, fp);
    const firstFrame =
        samples.startFrame + Math.ceil((startFrame - samples.startFrame) / stride) * stride;
    const values: number[] = [];
    for (let frame = firstFrame; frame < endFrame; frame += stride) {
        const index = (frame - samples.startFrame) / stride;
        if (index < 0 || index >= samples.values.length) continue;
        const value = Number(samples.values[index]);
        if (!Number.isFinite(value)) continue;
        if (samples.isPitch && value <= 0) continue;
        values.push(value);
    }
    if (values.length === 0 && endFrame - startFrame <= stride) {
        // Only a one-frame / sub-stride block borrows a nearest sample. A wide
        // block with no samples in the fetched window must keep its own value.
        const index = Math.max(
            0,
            Math.min(
                samples.values.length - 1,
                Math.round((startFrame - samples.startFrame) / stride),
            ),
        );
        const value = Number(samples.values[index]);
        const sampleFrame = samples.startFrame + index * stride;
        if (sampleFrame >= startFrame && sampleFrame < endFrame) {
            if (Number.isFinite(value) && !(samples.isPitch && value <= 0)) values.push(value);
        }
    }
    return modeCenterOfValues(values, {
        param: samples.param,
        isPitch: samples.isPitch,
        binWidth: samples.binWidth,
    });
}

/** 当前参数的一行像素高；块高 = 它的 1.2 倍。 */
export function blockRowHeightPx(
    valueToY: ((value: number, heightPx: number) => number) | undefined,
    viewportHeightPx: number,
    param: string,
): number {
    if (param !== "pitch" || valueToY === undefined) return 16 * PARAM_BLOCK_ROW_HEIGHT_MULTIPLIER;
    const row = Math.abs(valueToY(60, viewportHeightPx) - valueToY(61, viewportHeightPx));
    return (Number.isFinite(row) && row > 1e-6 ? row : 16) * PARAM_BLOCK_ROW_HEIGHT_MULTIPLIER;
}

/**
 * 块中心对应的**曲线坐标**。
 *
 * 曲线用 `valueToY(midi + 0.5)` 把 MIDI N 画在 N 键中心；块中心必须走同一
 * 口径。非 pitch 参数没有半键概念，直接使用参数值。
 */
function paramBlockCenterValue(
    param: string,
    value: number,
    opts?: { readonly snapToSemitone?: boolean },
): number {
    if (param !== "pitch") return value;
    const snap = opts?.snapToSemitone !== false;
    return (snap ? Math.round(value) : value) + 0.5;
}

/**
 * 块中心 → 视口 y 的**唯一**投影。
 *
 * `valueToY` 必须与曲线共用同一个实时视口闭包。不能在调用方另外展开
 * `(value - min) / span`：那会漏掉 `+0.5`，并且非整数行高时会与曲线错位。
 */
export function projectParamBlockCenterY(args: {
    readonly param: string;
    readonly value: number;
    readonly heightPx: number;
    readonly valueToY: (value: number, heightPx: number) => number;
    /** pitch 默认吸附到行心；自由拖动显式中心时传 false。 */
    readonly snapToSemitone?: boolean;
}): number {
    return args.valueToY(
        paramBlockCenterValue(args.param, args.value, {
            snapToSemitone: args.snapToSemitone,
        }),
        Math.max(1, args.heightPx),
    );
}

/** 块的短标签：音高用音名，其余参数显示一位小数。 */
export function formatParamBlockLabel(value: number | null, param: string): string {
    if (value === null || !Number.isFinite(value)) return "";
    return param === "pitch" ? midiLabel(Math.round(value)) : value.toFixed(1);
}

/** 纯函数音名（避免 paramBlocks 在 node 单测里引入渲染模块）。 */
function midiLabel(midi: number): string {
    const names = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    return `${names[((midi % 12) + 12) % 12]}${Math.floor(midi / 12) - 1}`;
}

/** 按参数量级推断块位置直方图的箱宽。 */
function inferBlockBinWidth(param: string | undefined, isPitch: boolean, value: number): number {
    if (isPitch || param === "pitch") return 1;
    if (
        param === "tension" ||
        param?.endsWith("_cents") === true ||
        param?.endsWith("_degrees") === true
    ) {
        return 50;
    }
    if (param === "volume" || param === "dyn" || param === "dyn_edit") return 0.04;
    return Math.max(1e-6, Math.abs(value) * 0.02);
}
