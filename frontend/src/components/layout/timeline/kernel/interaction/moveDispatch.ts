/**
 * Timeline render kernel · per-frame gesture dispatch table (`resolveMoveDispatch`, `TimelineGestureKind`).
 * Rule: any new gesture kind must be registered here and in the table-driven test, so a forgotten dispatch fails loudly.
 * Design notes: docs/frontend/components/layout/timeline/kernel/interaction/moveDispatch.md
 */

/**
 * 左键手势种类全集。
 *
 * 与宿主内部的 `Gesture` 判别联合一一对应（宿主按 `kind` 字段取用）。
 * 取值语义：
 * - `none`：无手势（空闲）；
 * - `pending-select`：按下命中 clip、等待「抬起=选中 / 超阈值=拖拽」二选一；
 * - `seek`：按下命中空白，拖拽中持续 seek；
 * - `box-select`：右键框选；
 * - `clip-drag` / `clip-trim` / `clip-fade` / `gain-drag` /
 *   `crossfade-grip` / `snap-offset-drag`：已升级的编辑手势。
 */
export type TimelineGestureKind =
    | "none"
    | "pending-select"
    | "seek"
    | "box-select"
    | "clip-drag"
    | "clip-trim"
    | "clip-fade"
    | "gain-drag"
    | "crossfade-grip"
    | "snap-offset-drag";

/**
 * 逐帧分派目标。
 *
 * `null` 表示**本帧没有逐帧预览可做**，调用方不应调用任何预览器。
 * 取值与宿主内的 `apply*` 函数对应：
 * - `"seek"` → `onSeek`（seek 手势的逐帧语义）；
 * - `"box-select"` → `applyBoxSelect`；
 * - `"drag"` → `applyDragPreview`；
 * - `"trim"` → `applyTrimPreview`；
 * - `"fade"` → `applyFadePreview`；
 * - `"gain"` → `applyGainPreview`；
 * - `"crossfade-grip"` → `applyCrossfadeGripPreview`；
 * - `"snap-offset"` → `applySnapOffsetPreview`。
 */
export type MoveDispatch =
    | "seek"
    | "box-select"
    | "drag"
    | "trim"
    | "fade"
    | "gain"
    | "crossfade-grip"
    | "snap-offset"
    | null;

/**
 * 把当前手势种类解析为本次 pointermove 应执行的预览动作。
 *
 * 流程：显式 `switch` 逐一登记每种已升级手势；`none` 无动作。
 *
 * 特殊说明 1：`pending-select` 返回 `null` 是**刻意的**——它尚未升级，其
 * 「超过位移阈值后升级为具体手势」的逻辑在宿主内单独处理（升级时立即派发一次
 * 预览）。若不返回 `null`，同一帧会既走升级路径又走常规分派，造成重复派发。
 *
 * 特殊说明 2：默认分支返回 `null` 而不是抛错（宿主在渲染热路径上，抛错会中断
 * 整个手势链）；但 `TimelineGestureKind` 是封闭联合，TypeScript 仍能保证所有
 * 已登记种类被覆盖——真正的穷尽性由 `moveDispatch.test.ts` 的表驱动用例守住。
 *
 * @param kind 当前手势种类。
 * @returns 分派目标；无需逐帧预览时为 `null`。
 */
export function resolveMoveDispatch(kind: TimelineGestureKind): MoveDispatch {
    switch (kind) {
        case "seek":
            return "seek";
        case "box-select":
            return "box-select";
        case "clip-drag":
            return "drag";
        case "clip-trim":
            return "trim";
        case "clip-fade":
            return "fade";
        case "gain-drag":
            return "gain";
        case "crossfade-grip":
            return "crossfade-grip";
        case "snap-offset-drag":
            return "snap-offset";
        case "pending-select":
        case "none":
            return null;
        default:
            return null;
    }
}
