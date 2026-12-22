/**
 * Per-axis accumulator for the device-feel multiplier (pressure, touch ramp, touchpad compensation).
 * Scales only the newly travelled segment of this frame; composed in series before `fineAxisDrag`.
 * Design notes: docs/frontend/utils/axisGain.md
 */

export interface AxisGainState {
    /** 上一次的**原始**累计位移。 */
    raw: number;
    /** 累计的**已缩放**位移，与 `raw` 同量纲、同起点。 */
    adjusted: number;
}

/** 新建一份手势状态（`raw` 与 `adjusted` 必须同起点，否则首帧会凭空产生位移）。 */
export function createAxisGainState(): AxisGainState {
    return { raw: 0, adjusted: 0 };
}

/**
 * 推进一帧，返回**累计的已缩放位移**。
 *
 * @param state 手势期间持续复用的状态（就地更新）。
 * @param nextRaw 本帧的**原始累计**位移（相对手势起点）。
 * @param gain 本帧的倍率；非有限或非正值按 `1` 处理（宁可不动，不可反向）。
 */
export function advanceAxisGain(state: AxisGainState, nextRaw: number, gain: number): number {
    if (!Number.isFinite(nextRaw)) return state.adjusted;
    const safeGain = Number.isFinite(gain) && gain > 0 ? gain : 1;
    const delta = nextRaw - state.raw;
    state.adjusted += delta * safeGain;
    state.raw = nextRaw;
    return state.adjusted;
}

/** 两轴版本（预览画布的深度 / 相位同时受同一个标量倍率影响）。 */
export interface AxisGainState2D {
    x: AxisGainState;
    y: AxisGainState;
}

/** 新建两轴状态。 */
export function createAxisGainState2D(): AxisGainState2D {
    return { x: createAxisGainState(), y: createAxisGainState() };
}

/** 两轴推进：同一个倍率同时作用于两轴。 */
export function advanceAxisGain2D(
    state: AxisGainState2D,
    nextX: number,
    nextY: number,
    gain: number,
): { x: number; y: number } {
    return {
        x: advanceAxisGain(state.x, nextX, gain),
        y: advanceAxisGain(state.y, nextY, gain),
    };
}
