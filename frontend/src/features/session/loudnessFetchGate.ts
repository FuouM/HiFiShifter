/**
 * Commit-time gate for loudness snapshot fetching.
 * Every hold must be paired with a release in `finally`, followed by a fetch trigger.
 * Design notes: docs/frontend/features/session/loudnessFetchGate.md
 */

let held = false;
let dispatchHeld: ((held: boolean) => void) | null = null;

/**
 * 由 app/store.ts 在创建 store 后注入。只允许 store 层调用；组件直接调用会把
 * 状态写进错误的窗口实例。
 */
export function installLoudnessFetchGateDispatcher(
    dispatch: ((held: boolean) => void) | null,
): void {
    dispatchHeld = dispatch;
}

/** 由 app/store.ts 的订阅器调用：把 Redux 权威值同步到同步读取缓存。 */
export function syncLoudnessFetchGate(value: boolean): void {
    held = value;
}

/** 合上闸门：提交链起点（早于落库派发）调用。 */
export function holdLoudnessFetch(): void {
    held = true;
    dispatchHeld?.(true);
}

/** 打开闸门：曲线改写完成后调用（必须紧跟一次 bumpParamsEpoch()）。 */
export function releaseLoudnessFetch(): void {
    held = false;
    dispatchHeld?.(false);
}

/** 闸门是否合上（useLoudnessCurves 在发起取数与落地结果前读取）。 */
export function isLoudnessFetchHeld(): boolean {
    return held;
}
