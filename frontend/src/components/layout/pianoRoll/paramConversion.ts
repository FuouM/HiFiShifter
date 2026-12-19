/**
 * Volume ↔ dynamics (dyn) curve conversion: UI-side direction planning and availability.
 * The conversion math lives in the backend command `convert_mix_param`, not here.
 * Design notes: docs/frontend/components/layout/pianoRoll/paramConversion.md
 */

import type { ParamName } from "./types";

/** 互转方向（与后端 `MixConversionDirection` 对应）。 */
export type ParamConversionDirection = "volume_to_dyn" | "dyn_to_volume";

/** 一次互转的计划：传给后端命令的方向 + 完成后切换显示的目标参数。 */
export interface ParamConversionPlan {
    /** 互转方向（命令入参 `from`）。 */
    direction: ParamConversionDirection;
    /** 完成后切换显示的参数（= 迁入方，用户立刻看到搬迁结果）。 */
    targetParam: ParamName;
    /** 发起互转的参数（= 迁出方，已在选区内归位）。 */
    sourceParam: ParamName;
}

/**
 * 生成互转计划（纯函数，便于单测与在 UI 中预览）。
 *
 * @param from 当前正在编辑的参数（`volume` 或 `dyn`）。
 * @returns 计划；`from` 不是这两个参数时返回 null（调用方据此隐藏菜单项）。
 */
export function planParamConversion(from: ParamName): ParamConversionPlan | null {
    if (from === "volume") {
        return {
            direction: "volume_to_dyn",
            targetParam: "dyn",
            sourceParam: "volume",
        };
    }
    if (from === "dyn") {
        return {
            direction: "dyn_to_volume",
            targetParam: "volume",
            sourceParam: "dyn",
        };
    }
    return null;
}

/**
 * 判断互转在当前选区下是否可用。
 *
 * 唯一约束是"必须有选区"：没有选区时无从搬迁（那等价于"整条曲线互换"，
 * 语义上应该用两参数的初始化，而不是一个菜单项）。帧数上限由选区层
 * （`MAX_SELECTION_FRAMES`）统一钳制，这里不再重复判定。
 */
export function canConvertParam(args: {
    editParam: ParamName;
    selectionFrameCount: number;
}): boolean {
    const { editParam, selectionFrameCount } = args;
    if (planParamConversion(editParam) === null) return false;
    return selectionFrameCount > 0;
}
