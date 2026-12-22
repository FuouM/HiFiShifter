/**
 * Focus hand-off for the timeline panel root (rAF-deferred blur of inline inputs).
 */

import type React from "react";

/**
 * Panel-root pointer-down capture: blur the focused text input when the press lands on
 * a non-input area, so inline editors commit through their own `onBlur`.
 */
export function blurFocusedInputOnBackgroundPointerDown(e: React.PointerEvent): void {
    // 点击轨道背景等非输入区域时，主动失焦当前聚焦的输入框，
    // 让名称/速率/增益/轨道增益等行内编辑器走各自的 onBlur
    // 提交路径（背景 pointerdown 会 preventDefault，焦点不
    // 转移时 blur 不会自然触发，输入框将无法退出）。
    //
    // ★ 失焦延迟到 rAF：若点击落在编辑中的 Clip 内部，ClipItem
    //   捕获阶段的 controller.commit() 必须先获胜——同步 blur
    //   会经 onBlur 抢先提交一次，controller 再提交一次，造成
    //   双重提交。rAF 时编辑器已卸载/失焦，重复提交自然消失。
    //   浮层面板（data-hs-floating-menu）不参与失焦逻辑。
    const target = e.target as HTMLElement | null;
    if (
        target?.closest?.("input,textarea,select,[contenteditable='true'],[data-hs-floating-menu]")
    ) {
        return;
    }
    const active = document.activeElement as HTMLElement | null;
    if (active && active.tagName === "INPUT") {
        requestAnimationFrame(() => {
            if (document.activeElement === active) {
                active.blur();
            }
        });
    }
}
