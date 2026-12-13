/**
 * Long-press arbiter: only one long-press consumer at a time (context menu, drag reorder, two-finger gesture start).
 * Single slot: first to claim wins, the others give up.
 * Design notes: docs/frontend/utils/longPressArbiter.md
 */

/** 长按的消费方。 */
export type LongPressClaim = "menu" | "drag" | "gesture";

let owner: LongPressClaim | null = null;

/**
 * 尝试声明长按的所有权。
 *
 * @returns `true` = 声明成功（或本来就是自己），`false` = 已被别人占用。
 */
export function claimLongPress(kind: LongPressClaim): boolean {
    if (owner === null || owner === kind) {
        owner = kind;
        return true;
    }
    return false;
}

/** 释放所有权。只释放自己持有的那一份（别人的声明不受影响）。 */
export function releaseLongPress(kind: LongPressClaim): void {
    if (owner === kind) owner = null;
}

/** 当前持有者（诊断 / 测试用）。 */
export function longPressOwner(): LongPressClaim | null {
    return owner;
}

/**
 * 强制清空。
 *
 * 【为什么需要它】手势可能被系统打断（来电、通知下拉、WebView 崩溃恢复），那时
 * `pointerup` 永远不会到达。没有这个出口，仲裁器会永久停在"被占用"，此后所有
 * 长按都静默失效 —— 而这正是"用了一会儿之后右键菜单就不出来了"的成因。
 */
export function resetLongPressArbiter(): void {
    owner = null;
}
