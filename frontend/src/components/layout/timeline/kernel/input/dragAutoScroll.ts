/**
 * Timeline render kernel · edge auto-scroll while dragging.
 * Rule: resolves the pointer-at-edge position into a per-frame horizontal step and drives `ScrollKernel`; geometry is shared with the parameter editor.
 * Design notes: docs/frontend/components/layout/timeline/kernel/input/dragAutoScroll.md
 */

import type { MarqueeMode } from "../../../../../features/selection/marqueeMode";
import {
    EDGE_SCROLL_BAND_PX,
    resolveAxisEdgeScrollDeltaPx,
    resolveEdgeScrollDeltaPx,
} from "../../../shared/edgeAutoScroll";

/** 边缘触发带宽（CSS px）：指针进入距视口边缘这么近时开始自动滚屏。 */
export const DRAG_EDGE_SCROLL_BAND_PX = EDGE_SCROLL_BAND_PX;

/**
 * 自动滚屏的最大速度（CSS px/秒）。
 *
 * 取值参考：约等于"60Hz 下每帧 12px"，比参数编辑器内核的 18px/帧 略保守
 * ——时间轴的 clip 更宽（全览时一个 clip 可能横跨半个视口），滚太快难以精确落点。
 */
export const DRAG_EDGE_SCROLL_MAX_SPEED_PX_PER_SEC = 720;
/** 竖直滚动的最大速度（轨道列表比时间轴窄，手感与水平一致）。 */
export const DRAG_EDGE_SCROLL_MAX_SPEED_Y_PX_PER_SEC = 720;

/**
 * 把「指针相对视口边缘的位置」解析为**本帧**的水平滚屏步长。
 *
 * 完整语义（带宽内线性加速、比例上限 1.5、方向符号、帧时长钳制与回退）见
 * `shared/edgeAutoScroll.ts` 的 `resolveEdgeScrollDeltaPx` —— 本函数是它在时间轴
 * 侧的入口，只额外绑定本面板的最大速度。
 *
 * @param args.clientX 指针的视口坐标 X。
 * @param args.leftPx 视口左边界（`getBoundingClientRect().left`）。
 * @param args.rightPx 视口右边界（`getBoundingClientRect().right`）。
 * @param args.frameMs 本帧时长（毫秒）；非法值回退 1/60 秒，上限 100ms。
 * @returns 本帧滚屏步长（CSS px，左负右正）；不在边缘带内时为 0。
 */
export function resolveDragEdgeScroll(args: {
    readonly clientX: number;
    readonly leftPx: number;
    readonly rightPx: number;
    readonly frameMs: number;
}): number {
    return resolveEdgeScrollDeltaPx({
        ...args,
        maxSpeedPxPerSec: DRAG_EDGE_SCROLL_MAX_SPEED_PX_PER_SEC,
    });
}

/** 二维拖拽边缘步长；没有竖直边界时 dy=0。 */
export function resolveDragEdgeScroll2D(args: {
    readonly clientX: number;
    readonly clientY: number;
    readonly leftPx: number;
    readonly rightPx: number;
    readonly topPx: number;
    readonly bottomPx: number;
    readonly frameMs: number;
}): { dx: number; dy: number } {
    return {
        dx: resolveEdgeScrollDeltaPx({
            clientX: args.clientX,
            leftPx: args.leftPx,
            rightPx: args.rightPx,
            frameMs: args.frameMs,
            maxSpeedPxPerSec: DRAG_EDGE_SCROLL_MAX_SPEED_PX_PER_SEC,
        }),
        dy: resolveAxisEdgeScrollDeltaPx({
            pointerPx: args.clientY,
            minPx: args.topPx,
            maxPx: args.bottomPx,
            frameMs: args.frameMs,
            maxSpeedPxPerSec: DRAG_EDGE_SCROLL_MAX_SPEED_Y_PX_PER_SEC,
        }),
    };
}

/**
 * 手势的轴能力：Clip 位置类手势两轴都可滚，框选按模式决定轴，播放头拖拽只滚水平轴。
 *
 * `seek` 在按下空白时即成立，但单纯的左键点击不是拖拽：宿主只在检测到真实拖拽
 * 位移后才把 `dragging` 传 true 启动边缘自动滚屏；且播放头只有水平移动语义，
 * 因此 `dragging` 的 seek 只开放水平轴，不滚竖直方向。
 */
export function dragAutoScrollAxesForGesture(
    kind: string,
    marqueeMode?: MarqueeMode,
    dragging = false,
): {
    readonly x: boolean;
    readonly y: boolean;
} {
    if (kind === "seek") {
        return dragging ? { x: true, y: false } : { x: false, y: false };
    }
    if (kind === "box-select") {
        switch (marqueeMode ?? "normal") {
            case "horizontal":
                return { x: true, y: false };
            case "vertical":
                return { x: false, y: true };
            case "normal":
                return { x: true, y: true };
        }
    }
    return shouldAutoScrollForGesture(kind) ? { x: true, y: true } : { x: false, y: false };
}

/**
 * 判断某个手势种类是否应该在拖拽到边缘时自动滚屏。
 *
 * 【为什么要限定种类】只有"位置/长度随指针横向移动"的手势才需要滚屏：
 * `clip-drag`（移动）、`clip-trim`（改长度）、`clip-fade`（改淡变）、
 * `snap-offset-drag`（改吸附偏移）——它们的语义都与"更远的时间位置"有关。
 * `gain-drag`（增益只跟纵向有关）与 `crossfade-grip`（同轨相邻边缘，横向极短）
 * 不滚屏，否则会在用户只想调增益时把视口带走。
 *
 * 框选也在范围内：右键拖到边缘时框与命中集合必须继续扩展，否则"框选
 * 只能选到当前视口内的 clip"。
 *
 * @param kind 手势种类（与 `interaction/moveDispatch` 的联合一致）。
 * @returns 需要边缘自动滚屏时为 true。
 */
export function shouldAutoScrollForGesture(kind: string): boolean {
    return (
        kind === "clip-drag" ||
        kind === "clip-trim" ||
        kind === "clip-fade" ||
        kind === "snap-offset-drag" ||
        kind === "box-select"
    );
}
