/**
 * Timeline render kernel · how the right-click gesture "audio block range → parameter editor selection" is written.
 * Rule: Alt (`modifier.clipRangeToParamSelection`) + right-click = "toggle"; plain click = "replace"; pinned by a pure function and tests.
 * Design notes: docs/frontend/components/layout/timeline/kernel/interaction/clipParamSelectionMode.md
 */

import { isModifierActive } from "../../../../../features/keybindings/keybindingsSlice";
import type { Keybinding } from "../../../../../features/keybindings/types";

/** 音频块范围写入参数编辑器选区的方式。 */
export type ClipParamSelectionMode = "replace" | "toggle";

/** 修饰键状态快照（结构上兼容 `isModifierActive` 的 event 参数）。 */
export interface ParamSelectionModifiers {
    readonly ctrlKey: boolean;
    readonly shiftKey: boolean;
    readonly altKey: boolean;
    readonly metaKey?: boolean;
}

/**
 * 解析右键手势的选区写入方式。
 *
 * 流程：绑定为空 → 视为未请求（返回 `"replace"`，与不按修饰键同义）；否则用
 * 与其它修饰键判定**同一个** `isModifierActive`（保证「用户改绑」在内核各手势
 * 间表现一致，不会出现某个手势写死按键）。
 *
 * @param binding `modifier.clipRangeToParamSelection` 的当前绑定；缺省 / null
 *   表示该动作没有绑定。
 * @param event 本次 pointerdown 的修饰键状态。
 * @returns `"toggle"` = 按住该修饰键；`"replace"` = 其余一切情况（缺省行为，
 *   与旧实现的普通双击逐字一致）。
 */
export function resolveClipParamSelectionMode(
    binding: Keybinding | null | undefined,
    event: ParamSelectionModifiers,
): ClipParamSelectionMode {
    if (binding == null) return "replace";
    return isModifierActive(binding, event) ? "toggle" : "replace";
}
