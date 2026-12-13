/**
 * Drag edge auto-scroll geometry (pure functions shared across kernels); speed is a caller parameter, tune feel only via the speed constants.
 * Design notes: docs/frontend/components/layout/shared/edgeAutoScroll.md
 */

/** 边缘触发带宽（CSS px）：指针进入距视口边缘这么近时开始自动滚屏。 */
export const EDGE_SCROLL_BAND_PX = 32;

/** 指针与视口的横向边界（`getBoundingClientRect()` 的左右缘）。 */
export interface EdgeScrollBounds {
    readonly left: number;
    readonly right: number;
    /** 竖直边缘（可选；只做水平滚动的旧调用不传）。 */
    readonly top?: number;
    readonly bottom?: number;
}

/** 比例上限：指针拖出视口后不再继续加速（否则越拖越快，难以停在想看的位置）。 */
export const EDGE_SCROLL_MAX_RATIO = 1.5;

/** 本帧时长的合法区间（毫秒）。上限的理由见 `resolveAxisEdgeScrollDeltaPx`。 */
const MIN_FRAME_MS = 1;
const MAX_FRAME_MS = 100;

/** 默认帧时长（60Hz），用于非法帧时长的回退。 */
const DEFAULT_FRAME_MS = 1000 / 60;

/** 数值夹取。 */
function clampNumber(value: number, min: number, max: number): number {
    if (!Number.isFinite(value)) return min;
    return Math.min(max, Math.max(min, value));
}

/**
 * 指针 → 带内比例的几何策略。
 *
 * 与 `pianoRoll/kernel/edgeScrollAxis.ts` 的 `EdgeScrollAxisPolicy` 结构兼容
 * （那边字段是必填，这边是可缺省 + 默认值），这样轴抽象可以直接把策略对象传进来，
 * 而时间轴的旧调用（只传部分字段）也无需改动。
 */
export interface EdgeScrollRatioPolicy {
    readonly bandPx?: number;
    readonly maxRatio?: number;
    readonly rampExponent?: number;
}

/**
 * 指针位置 → **带内归一化比例**（`-maxRatio .. maxRatio`）。
 *
 * 这是「边缘滚动」里唯一一处几何：带内线性、带外为 0、拖出视口后按 `maxRatio`
 * 饱和、可选软启动指数。把它单独暴露出来，是因为两个消费方的**单位不同**：
 * 时间轴 / 水平轴要的是像素步长（再乘速度与帧时长），参数编辑器的值轴要的是
 * 值域步长。让它们各自乘自己的单位，就不必再把值轴绕进 scrollTop 代理域。
 *
 * 【符号约定】正 = 指针靠近「后」侧边界（右 / 下），与 `scrollLeft` 增大、
 * 「看到更晚的时间 / 更低的值」一致。
 *
 * 【退化输入】视口非正（`maxPx <= minPx`）或任一坐标非有限 → 0。
 */
export function resolveEdgeScrollRatio(args: {
    readonly pointerPx: number;
    readonly minPx: number;
    readonly maxPx: number;
    readonly policy: EdgeScrollRatioPolicy;
}): number {
    const { pointerPx, minPx, maxPx, policy } = args;
    if (!Number.isFinite(pointerPx) || !Number.isFinite(minPx) || !Number.isFinite(maxPx)) {
        return 0;
    }
    // 视口宽为 0 / 反向（布局未就绪）：没有可用的边缘语义。
    if (!(maxPx > minPx)) return 0;

    const bandPx =
        policy.bandPx !== undefined && Number.isFinite(policy.bandPx) && policy.bandPx > 0
            ? policy.bandPx
            : EDGE_SCROLL_BAND_PX;
    const maxRatio =
        policy.maxRatio !== undefined && Number.isFinite(policy.maxRatio) && policy.maxRatio >= 0
            ? policy.maxRatio
            : EDGE_SCROLL_MAX_RATIO;
    const rampExponent =
        policy.rampExponent !== undefined &&
        Number.isFinite(policy.rampExponent) &&
        policy.rampExponent > 0
            ? policy.rampExponent
            : 1;

    let ratio = 0;
    if (pointerPx < minPx + bandPx) {
        ratio = -clampNumber((minPx + bandPx - pointerPx) / bandPx, 0, maxRatio);
    } else if (pointerPx > maxPx - bandPx) {
        ratio = clampNumber((pointerPx - (maxPx - bandPx)) / bandPx, 0, maxRatio);
    }
    if (ratio === 0) return 0;
    if (rampExponent !== 1) {
        ratio = Math.sign(ratio) * Math.pow(Math.abs(ratio), rampExponent);
    }
    return ratio;
}

/**
 * 把「指针相对视口边缘的位置」解析为**本帧**的滚动步长（CSS px）。
 *
 * 流程：
 * 1. 比例交给 `resolveEdgeScrollRatio`（带内线性 / 上限 / 软启动）；
 * 2. 比例 × 最大速度 → 每秒速度；
 * 3. 每秒速度 × 本帧时长（秒）→ 本帧步长。
 *
 * 特殊说明 1：**方向符号**——左缘为负（内容左移 = 看到更早的时间）、右缘为正，
 * 与 `scrollLeft` 增大方向一致，调用方直接相加即可。
 *
 * 特殊说明 2：非有限输入一律返回 0。滚动位置被 NaN 污染后无法恢复，而"这一帧
 * 不滚"只是让自动滚屏晚一帧启动。
 *
 * 特殊说明 3：帧时长非法（0 / 负 / NaN）时按 1/60 秒回退，而不是返回 0 ——
 * 宁可步长略不精确，也不要让自动滚屏在个别脏帧上完全停住。
 *
 * 特殊说明 4：帧时长**上限 100ms**（约 10fps）。长于它的间隔通常是"标签页被挂起
 * 后恢复"这类非真实帧，按真实时长补步会一次性跳过很远的位置；夹到 100ms 相当于
 * 「补一帧、不补一段」。
 *
 * @param args.pointerPx 指针的视口坐标（X 或 Y）。
 * @param args.minPx 视口近端边界（左 / 上）。
 * @param args.maxPx 视口远端边界（右 / 下）。
 * @param args.frameMs 本帧时长（毫秒）；非法值回退 1/60 秒，上限 100ms。
 * @param args.maxSpeedPxPerSec 该面板的最大滚屏速度（CSS px/秒），见模块头说明。
 * @returns 本帧滚动步长（CSS px，向"前"为负、向"后"为正）；不在边缘带内时为 0。
 */
export function resolveAxisEdgeScrollDeltaPx(args: {
    readonly pointerPx: number;
    readonly minPx: number;
    readonly maxPx: number;
    readonly frameMs: number;
    readonly maxSpeedPxPerSec: number;
    readonly bandPx?: number;
    readonly maxRatio?: number;
    readonly rampExponent?: number;
}): number {
    if (!Number.isFinite(args.maxSpeedPxPerSec) || args.maxSpeedPxPerSec <= 0) return 0;
    const ratio = resolveEdgeScrollRatio({
        pointerPx: args.pointerPx,
        minPx: args.minPx,
        maxPx: args.maxPx,
        policy: {
            bandPx: args.bandPx,
            maxRatio: args.maxRatio,
            rampExponent: args.rampExponent,
        },
    });
    if (ratio === 0) return 0;
    const frameMs =
        Number.isFinite(args.frameMs) && args.frameMs > 0
            ? clampNumber(args.frameMs, MIN_FRAME_MS, MAX_FRAME_MS)
            : DEFAULT_FRAME_MS;
    const perSecond = ratio * args.maxSpeedPxPerSec;
    return (perSecond * frameMs) / 1000;
}

/** 水平轴兼容包装；时间轴与参数编辑器既有调用保持不变。 */
export function resolveEdgeScrollDeltaPx(args: {
    readonly clientX: number;
    readonly leftPx: number;
    readonly rightPx: number;
    readonly frameMs: number;
    readonly maxSpeedPxPerSec: number;
}): number {
    return resolveAxisEdgeScrollDeltaPx({
        pointerPx: args.clientX,
        minPx: args.leftPx,
        maxPx: args.rightPx,
        frameMs: args.frameMs,
        maxSpeedPxPerSec: args.maxSpeedPxPerSec,
    });
}

/**
 * 视口能滚到的**最右**位置（`scrollLeft` 的上界）。
 *
 * 内容宽度由「工程末帧 × 每帧像素」给出（内容不可能比工程更长）；同步时间轴时
 * 内容层整体右移一个偏移量，上界随之平移。
 *
 * 特殊说明 1：**结果不为负**。上界为负意味着"连内容起点都滚不到"，那是无意义的
 * 状态，写入它会让原生 `scrollLeft` 落到非法区间。
 *
 * 特殊说明 2：任一输入非有限 → 返回 0（视为不可滚）。自动滚屏停住比把视口写到
 * 未定义位置安全得多。
 *
 * 特殊说明 3：**不减视口宽**。`scrollLeft` 的上界是内容宽，而不是「内容宽 − 视口宽」
 * —— 两个内核的 `ScrollKernel` 都把上界定义成**内容宽**（原生容器比视口宽出一整屏，
 * 视口只是窗口）。曾经这里减去视口宽，于是自动滚屏的右界比内核真值小了一整个视口：
 * 指针停在右缘时每帧写 `max`、内核回写更大的值，视图在两处往复 —— 即"闪现"。
 * `viewportWidthPx` 现在只用于"内容比视口还窄时归零"。
 *
 * 【偏移的符号】`nativeOffsetPx` 按「原生 = 绘制 + 偏移」投影（与
 * `timelineViewportStateToNative` 同一约定）：原生上界 = 内容宽，故**绘制**上界 =
 * 内容宽 − 偏移。写成 `+ 偏移` 会让右界超出内核真值一个偏移量，触发同一类往复。
 *
 * @param args.pxPerSec 当前横向缩放（像素/秒）。
 * @param args.framePeriodMs 帧周期（毫秒）。
 * @param args.maxFrame 工程末帧（帧号，半开区间右端）。
 * @param args.viewportWidthPx 视口宽度（`clientWidth`），仅用于"内容比视口窄时归零"。
 * @param args.nativeOffsetPx 内容层偏移（同步时间轴时非 0，否则 0）。
 * @returns `scrollLeft` 的上界（CSS px，≥ 0）。
 */
export function edgeScrollMaxLeftPx(args: {
    readonly pxPerSec: number;
    readonly framePeriodMs: number;
    readonly maxFrame: number;
    readonly viewportWidthPx: number;
    readonly nativeOffsetPx: number;
}): number {
    const { pxPerSec, framePeriodMs, maxFrame, viewportWidthPx, nativeOffsetPx } = args;
    if (
        !Number.isFinite(pxPerSec) ||
        !Number.isFinite(framePeriodMs) ||
        !Number.isFinite(maxFrame) ||
        !Number.isFinite(viewportWidthPx) ||
        !Number.isFinite(nativeOffsetPx)
    ) {
        return 0;
    }
    // 负缩放 / 负帧周期没有物理意义，按 0 处理而不是让内容宽度变成负数。
    const pxPerFrame = (Math.max(0, pxPerSec) * Math.max(0, framePeriodMs)) / 1000;
    const contentWidthPx = Math.max(0, maxFrame) * pxPerFrame;
    // 内容比视口还窄（或缩放尚未就绪）→ 没有可滚余地，上界归 0。
    // 其余情况：`scrollLeft` 上界 = 内容宽（与两个内核 ScrollKernel 同口径，见
    // 函数文档的特殊说明 3），再按 `nativeOffsetPx` 投影到调用方所在的坐标系。
    if (contentWidthPx <= Math.max(0, viewportWidthPx)) return 0;
    return Math.max(0, contentWidthPx - nativeOffsetPx);
}
