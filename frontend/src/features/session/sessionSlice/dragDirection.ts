/**
 * The two reducers of drag direction (cycle / set directly).
 * Separate file to keep `sessionSlice.ts` within its line budget.
 * Design notes: docs/frontend/features/session/sessionSlice/dragDirection.md
 */
import type { PayloadAction } from "@reduxjs/toolkit";
import type { ParamEditorPrefsState } from "../slices/paramEditorPrefsSlice";

import { isDragDirectionForTool, nextDragDirection } from "../dragDirection";
import type { DragDirection, DragDirectionTool, DrawDragDirection } from "../sessionTypes";

/** 读某个工具当前的方向（三份字段只有存放位置不同）。 */
function readDirection(state: ParamEditorPrefsState, tool: DragDirectionTool): DragDirection {
    if (tool === "select") return state.selectDragDirection;
    if (tool === "draw") return state.drawDragDirection;
    return state.lineVibratoDragDirection;
}

/**
 * 写某个工具的方向。
 *
 * 【收窄由调用方保证】绘制 / 颤音的方向字段是 `DrawDragDirection`（只有 `free` /
 * `x-only`），而这里是统一入口 —— 两个调用方给出的值分别来自本工具的模式表
 * （`nextDragDirection`）与已过白名单的 `setDragDirection`，因此不会写进非法值。
 */
function writeDirection(
    state: ParamEditorPrefsState,
    tool: DragDirectionTool,
    direction: DragDirection,
) {
    if (tool === "select") {
        state.selectDragDirection = direction;
    } else if (tool === "draw") {
        state.drawDragDirection = direction as DrawDragDirection;
    } else {
        state.lineVibratoDragDirection = direction as DrawDragDirection;
    }
}

/** 循环到下一个方向（工具栏左键、全局 `D` 键、拖拽中右键 / `D`）。 */
export function cycleDragDirectionReducer(
    state: ParamEditorPrefsState,
    action: PayloadAction<DragDirectionTool>,
) {
    const tool = action.payload;
    writeDirection(state, tool, nextDragDirection(tool, readDirection(state, tool)));
}

/**
 * 直接设置（工具栏右键菜单）。
 *
 * 【为什么静默忽略非法值】与 `setAutoScrollMode` / `setRippleScope` 同约定：reducer 是
 * "写入前的最后一道白名单"。非法值只可能来自代码写错或旧测试夹具 —— 抛错会把整个
 * dispatch 链路炸掉，而丢弃只会让界面停在原方向。
 */
export function setDragDirectionReducer(
    state: ParamEditorPrefsState,
    action: PayloadAction<{ tool: DragDirectionTool; direction: DragDirection }>,
) {
    const { tool, direction } = action.payload;
    if (!isDragDirectionForTool(tool, direction)) return;
    writeDirection(state, tool, direction);
}
