/**
 * Timeline kernel host · pointer gesture thresholds (click vs drag, double click, box
 * select, gain knob) and the pure threshold checks the gestures share.
 */

/** 点击 / 拖拽的位移阈值（CSS px）。 */
export const DRAG_THRESHOLD_PX = 4;
/**
 * 重叠区内控件的拖拽阈值（CSS px）。
 *
 * 旧实现在重叠区里用的是**更大**的阈值：`OverlapEditLayer` 判 `dx²+dy² < 81`
 * （9px），而 `ClipItem` / `ClipEdgeHandles` / `FadeHitLayer` 都是 `9`（3px）。
 * 重叠区里控件彼此挤得很近，阈值太小会把"想点一下"误判成"拖动边缘/淡变"。
 */
export const OVERLAP_DRAG_THRESHOLD_PX = 9;

/**
 * 音量旋钮的起手阈值（CSS px）。
 *
 * 与旧实现 `ClipHeader` 一致（3px）：阈值内的按下/抬起是单击，不产生任何编辑。
 */
export const GAIN_DRAG_THRESHOLD_PX = 3;

/**
 * 双击判定参数（与旧实现 `ClipItem` 完全一致）。
 *
 * 用手动判定而不是原生 `dblclick`：clip 的 `pointerdown` 会 `preventDefault`，
 * 原生 dblclick 不可靠；且第一次按下后若发生拖拽，待定记录必须失效，否则
 * "拖拽后落点回位"会被误判成双击。
 */
export const DOUBLE_CLICK_MOVE_PX = 6;
export const DOUBLE_CLICK_INTERVAL_MS = 500;

/** 框选阈值（CSS px）：与旧实现 `TIMELINE_SELECTION_DRAG_THRESHOLD_PX` 一致。 */
export const BOX_SELECT_THRESHOLD_PX = 5;

/**
 * Whether a pointer offset is still inside a circular drag threshold.
 *
 * @param dx Horizontal offset from the press point (CSS px).
 * @param dy Vertical offset from the press point (CSS px).
 * @param thresholdPx Threshold radius (CSS px).
 * @returns true while the gesture should still count as a click.
 */
export function isWithinDragThreshold(dx: number, dy: number, thresholdPx: number): boolean {
    return dx * dx + dy * dy < thresholdPx * thresholdPx;
}

/**
 * Drag threshold for a pending clip press.
 *
 * 阈值按命中来源分档：重叠区内用旧实现 `OverlapEditLayer` 的 9px，
 * 其余分区用 `ClipItem` / `ClipEdgeHandles` / `FadeHitLayer` 的 3px
 * （内核原先一律 4px，两侧都不对）。
 *
 * @param fromOverlapRegion Whether the press was rewritten by overlap resolution.
 * @returns Threshold radius (CSS px).
 */
export function pendingDragThresholdPx(fromOverlapRegion: boolean | undefined): number {
    return fromOverlapRegion === true ? OVERLAP_DRAG_THRESHOLD_PX : DRAG_THRESHOLD_PX;
}
