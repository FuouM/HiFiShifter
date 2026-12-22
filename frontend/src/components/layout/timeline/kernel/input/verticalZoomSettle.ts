/**
 * Timeline kernel · "in-flight settle" decision for vertical zoom (fallback path only).
 * Rule: skip mirroring scrollTop into the track header DOM until React's row height lands or a timeout fires; it is not the main anti-twitch mechanism.
 * Design notes: docs/frontend/components/layout/timeline/kernel/input/verticalZoomSettle.md
 */

/** 一次竖直缩放的"在途"记录。 */
export interface VerticalZoomFlight {
    /** 本次缩放请求的行高（内核已钳制、取整后的值）。 */
    readonly rowHeight: number;
    /** 提交时刻（`performance.now()` 量纲，毫秒）。 */
    readonly startedAt: number;
}

/** 创建一条在途记录。 */
export function createVerticalZoomFlight(rowHeight: number, nowMs: number): VerticalZoomFlight {
    return { rowHeight, startedAt: nowMs };
}

/** 结算判定入参。 */
export interface ShouldSettleVerticalZoomArgs {
    /** 在途记录。 */
    readonly flight: VerticalZoomFlight;
    /** 当前 React 侧镜像到的行高（= 行高是否已落地）。 */
    readonly landedRowHeight: number;
    /** 当前时刻（与 `flight.startedAt` 同量纲）。 */
    readonly nowMs: number;
    /** 兜底超时（毫秒）。 */
    readonly timeoutMs: number;
}

/**
 * 是否应当结算在途的竖直缩放。
 *
 * 行高落地用**近似相等**（1e-6）：行高在内核与 React 两侧都经过取整，浮点值应逐位
 * 相同，容差只为防御未来引入的中间计算。
 *
 * @param args 见 {@link ShouldSettleVerticalZoomArgs}。
 * @returns 满足"行高已落地"或"已超时"时为 true。
 */
export function shouldSettleVerticalZoom(args: ShouldSettleVerticalZoomArgs): boolean {
    const landed = Math.abs(args.landedRowHeight - args.flight.rowHeight) < 1e-6;
    const timedOut = args.nowMs - args.flight.startedAt >= args.timeoutMs;
    return landed || timedOut;
}
