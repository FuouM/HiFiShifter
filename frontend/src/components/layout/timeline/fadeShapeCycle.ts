/**
 * fadeShapeCycle.ts: modifier-key check for cycling the fade shape.
 * Rule: bound modifiers are the union of single-key and combo fields; unrequired modifiers are ignored.
 * Design notes: docs/frontend/components/layout/timeline/fadeShapeCycle.md
 */

import { modifierView } from "../../../features/keybindings/modifierState";
import type { Keybinding } from "../../../features/keybindings/types";

/** 判定所需的事件字段（结构化子集：PointerEvent / React 合成事件都能直接传入）。 */
export interface FadeShapeCycleEventLike {
    readonly ctrlKey: boolean;
    readonly metaKey: boolean;
    readonly altKey: boolean;
    readonly shiftKey: boolean;
}

/**
 * 判定该次指针事件是否满足淡变形状循环的修饰键条件。
 *
 * @param kb 键位绑定（`modifier.fadeShapeCycleClick`）；缺省视为不触发。
 * @param event 指针事件（或其修饰键字段子集）。
 * @returns 满足条件时为 true。
 */
export function isFadeShapeCycleModifierHeld(
    kb: Keybinding | null | undefined,
    event: FadeShapeCycleEventLike,
): boolean {
    if (kb == null) return false;
    // 绑成「无」（`__none__`）时必须判定为**不触发**。
    //
    // 特殊说明：不能只靠下方的标志位判定——`modifierOnly` 为真而 `key` 是
    // `__none__` 时，四个标志位全是 false，`(!requiredX || …)` 会全部成立，
    // 于是**任何一次点击**都被当成"按住循环修饰键"，淡变形状会被点一下就换一次。
    // 旧实现正是靠 `isNoneBinding(kb)` 这道前置守卫避免该行为。
    if (kb.key === "__none__") return false;
    const modifierOnly = kb.modifierOnly === true;
    const requiredCtrl = modifierOnly && kb.key === "control" ? true : Boolean(kb.ctrl);
    const requiredAlt = modifierOnly && kb.key === "alt" ? true : Boolean(kb.alt);
    const requiredShift = modifierOnly && kb.key === "shift" ? true : Boolean(kb.shift);
    // 走 `modifierView`：移动端没有物理修饰键，屏幕上的芯片就是「按住」。
    // 少了这一层，「循环切换淡变形状」在触摸形态下永远判成未按住。
    const view = modifierView(event);
    return (
        (!requiredCtrl || view.ctrlKey || view.metaKey === true) &&
        (!requiredAlt || view.altKey) &&
        (!requiredShift || view.shiftKey)
    );
}
