/**
 * Axis drag accumulator for the "fine adjust" modifier: scales only per-frame increments, so toggling the modifier never jumps the value.
 * Design notes: docs/frontend/utils/fineAxisDrag.md
 */

export type FineAxisDragState = {
    /** 上一次的原始输入（坐标或累计位移）。 */
    raw: number;
    /** 累计的**已缩放**输入，与 `raw` 同量纲、同起点。 */
    adjusted: number;
    /** 上一帧精细调整是否生效。 */
    fineActive: boolean;
};

/** 精细调整生效时，位移缩到这个比例。 */
const FINE_AXIS_DRAG_SCALE = 0.2;

/**
 * 修饰键**刚按下**的那一帧，位移按这个比例走。
 *
 * 比 `FINE_AXIS_DRAG_SCALE` 更接近 1：比例从 1 直接掉到 0.2 会让指针"突然拽不动
 * 了"，这一帧先走 65%，下一帧起才进入 0.2 —— 手感上是"顺滑地减速"而不是"卡住"。
 */
const FINE_AXIS_DRAG_TRANSITION_SCALE = 0.65;

/**
 * 推进一帧，返回**累计的已缩放位移**。
 *
 * @param state 手势期间持续复用的状态（就地更新）。
 * @param nextRaw 本帧的原始输入，与 `state.raw` 同量纲。
 * @param fineActive 本帧精细调整是否生效。
 * @returns 从手势起点累计的已缩放位移。
 */
export function advanceFineAxisDrag(
    state: FineAxisDragState,
    nextRaw: number,
    fineActive: boolean,
): number {
    const delta = nextRaw - state.raw;
    if (fineActive && !state.fineActive) {
        state.adjusted += delta * FINE_AXIS_DRAG_TRANSITION_SCALE;
    } else {
        const scale = fineActive ? FINE_AXIS_DRAG_SCALE : 1;
        state.adjusted += delta * scale;
    }
    state.raw = nextRaw;
    state.fineActive = fineActive;
    return state.adjusted;
}

/** 新建一份手势状态：`raw` 与 `adjusted` 必须同起点，否则首帧会凭空产生位移。 */
export function createFineAxisDragState(start: number, fineActive: boolean): FineAxisDragState {
    return { raw: start, adjusted: start, fineActive };
}
