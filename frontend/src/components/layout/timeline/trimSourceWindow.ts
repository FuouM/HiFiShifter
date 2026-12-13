/**
 * Source-window conversion for trim / extend (the only definition).
 * Rule: the changed field is always the source field matching the dragged timeline edge; the displacement sign flips when reversed.
 * Design notes: docs/frontend/components/layout/timeline/trimSourceWindow.md
 */

/** 裁切的边。 */
export type TrimEdge = "left" | "right";

export interface TrimSourceWindowArgs {
    /** 被拖拽的边。 */
    readonly edge: TrimEdge;
    /** Clip 是否倒放。 */
    readonly reversed: boolean;
    /** Clip 是否启用 Loop（源字段是回绕锚点 ⇒ 不改）。 */
    readonly loopEnabled: boolean;
    /**
     * 时间轴位移（秒）。
     *
     * 语义与 `resolveTrimEdge` 的 `deltaSec` 一致：**拖右缘为正 = 变长**；
     * **拖左缘为负 = 变长**（`resolveTrimEdge` 的 `deltaSec` 在左缘是
     * `nextStart − startSec`，向左拖为负）。
     */
    readonly deltaSec: number;
    /**
     * **组合**消费速率（源秒 / 时间轴秒）：
     * `clipPlaybackRate × activeTake.playbackRate`，与 `state.rs:121` 的
     * `span = length × clip.playback_rate` 同一口径。
     *
     * 【为什么不能传 clip 级倍率】Take 速率 ≠ 1 时源位移会被算错（正放倒放都错）。
     */
    readonly rate: number;
    /**
     * Loop 的回绕周期 D（秒）；`0` = 未知。
     *
     * 仅用于把 Loop 的相位锚点取模环绕到 `[0, D)`（防多次拖拽后数值无界漂移）。
     * 非 Loop 不使用。
     */
    readonly mediaDurationSec: number;
    readonly sourceStartSec: number;
    readonly sourceEndSec: number;
}

export interface TrimSourceWindow {
    readonly sourceStartSec: number;
    readonly sourceEndSec: number;
}

/** 速率净化：非有限 / 过小按 1 处理（与后端 `pr_valid` 同口径）。 */
function sanitizeRate(rate: number): number {
    return Number.isFinite(rate) && rate > 1e-6 ? rate : 1;
}

/**
 * 把边缘拖拽位移换算为新的源窗口。
 *
 * @returns 新的 `{sourceStartSec, sourceEndSec}`；**Loop 的右缘或输入非法时返回
 *   `null`**（调用方只改 `lengthSec`，跳过源窗口写入）。
 */
export function resolveTrimSourceWindow(args: TrimSourceWindowArgs): TrimSourceWindow | null {
    if (!Number.isFinite(args.deltaSec)) return null;

    const rate = sanitizeRate(args.rate);
    // 源域方向与时间轴方向在倒放时相反（见文件头）。
    const sourceDelta = args.deltaSec * rate * (args.reversed ? -1 : 1);

    const sourceStartSec = Number.isFinite(args.sourceStartSec) ? args.sourceStartSec : 0;
    const sourceEndSec = Number.isFinite(args.sourceEndSec) ? args.sourceEndSec : 0;

    // Loop 的**右缘**：相位锚点决定时间轴左端播放位置，右缘移动只应改长度。
    // （非 Loop 的右缘相反：必须移动"右缘对应的源端点"才能固定左端。）
    if (args.loopEnabled && args.edge === "right") return null;

    // Loop 的锚点取模环绕到 [0, D)，保持字段规范、防止多次拖拽后无界漂移。
    const wrap = (value: number): number =>
        args.loopEnabled && args.mediaDurationSec > 1e-9
            ? ((value % args.mediaDurationSec) + args.mediaDurationSec) % args.mediaDurationSec
            : value;

    // 被改的字段 = **被拖的那条时间轴边缘**所对应的源字段：
    //   正放：左缘 ↔ sourceStart、右缘 ↔ sourceEnd
    //   倒放：左缘 ↔ sourceEnd、右缘 ↔ sourceStart（镜像）
    // 另一端保持逐值不变（这正是"固定的是另一边"）。
    if (args.edge === "left") {
        return args.reversed
            ? { sourceStartSec, sourceEndSec: wrap(sourceEndSec + sourceDelta) }
            : { sourceStartSec: wrap(sourceStartSec + sourceDelta), sourceEndSec };
    }
    return args.reversed
        ? { sourceStartSec: wrap(sourceStartSec + sourceDelta), sourceEndSec }
        : { sourceStartSec, sourceEndSec: wrap(sourceEndSec + sourceDelta) };
}

/**
 * 裁切时**吸附偏移**的新相对值。
 *
 * 吸附偏移的语义是"素材内的一个点"：手柄的绝对时间线位置 = `clipStart + offset`。
 * 因此拖**左缘**改变 `clipStart` 时必须反向调整相对值，该点才会留在同一处素材上：
 *
 * ```text
 * offset_new = offset_old − δ        （δ = 时间轴起点位移）
 * ```
 *
 * 这同时满足两种等价说法 —— 手柄的**绝对时间线位置**不变，且它在**素材内**的位置
 * 不变（正放与倒放都成立：倒放的源窗口端点按 `−δ·rate` 移动，相对值同样按 `−δ` 抵消）。
 *
 * 【修复前】裁切完全不动 `snapOffsetSec`，于是它作为"相对 clip 起点的偏移"被保留，
 * 手柄跟着 clip 起点一起平移 —— 换了一段素材。用户报告为"应当保持素材内绝对位置
 * 不变，实际保持的是相对偏移不变"。
 *
 * 拖**右缘**起点不动 ⇒ 相对值不变（缩短到偏移以内时钳到新长度）。
 *
 * ## 偏移为 0 是特例：跟随 Clip 起点
 *
 * `snapOffsetSec === 0` 对用户而言就是"**未启用吸附偏移**"（手柄贴在 Clip 起点、
 * 与起点重合）。此时它必须**跟着起点走**，而不是钉在素材内的某一点 —— 否则向左
 * 延伸左缘会让手柄凭空离开起点、落进 Clip 内部（`0 → |δ|`），用户会看到一个自己
 * 从未设置过的吸附点。因此偏移为 0 时直接返回 0，不做 `−δ` 调整。
 *
 * @returns 钳制到 `[0, newLengthSec]` 的新相对偏移。
 */
export function resolveTrimSnapOffset(args: {
    readonly edge: TrimEdge;
    readonly deltaSec: number;
    readonly snapOffsetSec: number;
    /** 拖拽后的新 clip 长度（秒），用于钳制。 */
    readonly newLengthSec: number;
}): number {
    const offset = Number.isFinite(args.snapOffsetSec) ? Math.max(0, args.snapOffsetSec) : 0;
    // 0 = 未启用吸附偏移 ⇒ 跟随 Clip 起点（见上方说明）。
    if (!(offset > 1e-9)) return 0;
    const delta = Number.isFinite(args.deltaSec) ? args.deltaSec : 0;
    const next = args.edge === "left" ? offset - delta : offset;
    const maxLen = Number.isFinite(args.newLengthSec) ? Math.max(0, args.newLengthSec) : 0;
    return Math.min(Math.max(next, 0), maxLen);
}
