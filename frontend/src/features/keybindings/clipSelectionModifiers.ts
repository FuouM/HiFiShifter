/**
 * clipSelectionModifiers.ts - resolves click-select modifier keys for timeline audio blocks.
 * The two selection modifiers are mutually exclusive; physical Alt bypasses both.
 * Design notes: docs/frontend/features/keybindings/clipSelectionModifiers.md
 */

import { isModifierActive } from "./keybindingsSlice";
import type { Keybinding } from "./types";

/** PointerEvent / 原生事件的修饰键子集（含可选的物理键查询） */
interface SelectionModifierEvent {
    ctrlKey: boolean;
    shiftKey: boolean;
    altKey: boolean;
    metaKey?: boolean;
    nativeEvent?: { getModifierState?: (key: string) => boolean };
}

export interface ClipSelectionModifierState {
    /** 物理 Alt 是否按下（选择修饰键的总旁路） */
    altKeyDown: boolean;
    /** 多选切换修饰键原始状态（未做互斥/Alt 旁路） */
    multiSelectToggleRaw: boolean;
    /** 范围选择修饰键原始状态（未做互斥/Alt 旁路） */
    rangeSelectRaw: boolean;
    /** 多选切换修饰键生效（原始状态 且 未被 Alt 旁路/范围选择互斥） */
    multiSelectToggleActive: boolean;
    /** 范围选择修饰键生效（原始状态 且 未被 Alt 旁路/多选切换互斥） */
    rangeSelectActive: boolean;
    /** 普通点击：应预备/替换单选 */
    shouldPrimeSelection: boolean;
}

export function resolveClipSelectionModifiers(input: {
    event: SelectionModifierEvent;
    multiSelectToggleKb: Keybinding;
    rangeSelectKb: Keybinding;
}): ClipSelectionModifierState {
    const altKeyDown = Boolean(
        input.event.altKey || input.event.nativeEvent?.getModifierState?.("Alt"),
    );
    const multiSelectToggleRaw = isModifierActive(input.multiSelectToggleKb, input.event);
    const rangeSelectRaw = isModifierActive(input.rangeSelectKb, input.event);

    const multiSelectToggleActive = multiSelectToggleRaw && !altKeyDown && !rangeSelectRaw;
    const rangeSelectActive = rangeSelectRaw && !altKeyDown && !multiSelectToggleRaw;

    return {
        altKeyDown,
        multiSelectToggleRaw,
        rangeSelectRaw,
        multiSelectToggleActive,
        rangeSelectActive,
        shouldPrimeSelection: !multiSelectToggleActive && !rangeSelectActive,
    };
}
