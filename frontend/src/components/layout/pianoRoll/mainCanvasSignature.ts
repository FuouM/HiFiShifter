/**
 * Parameter editor: content signature of the main canvas (pure), deciding whether to repaint.
 * Compares items with `Object.is` by reference; in-place-updated sources need an explicit version.
 * Design notes: docs/frontend/components/layout/pianoRoll/mainCanvasSignature.md
 */

/**
 * 主画布内容签名。
 *
 * 元素可以是原始值（数值 / 字符串 / 布尔）或**任意对象引用**；对象一律按引用
 * 参与比较，不做深比较（深比较会进入每帧热路径）。
 */
export type MainCanvasSignature = readonly unknown[];

/**
 * 比较两个主画布内容签名是否等价。
 *
 * 流程：任一侧缺失 → 不等价；长度不同 → 不等价；逐项 `Object.is` 比较。
 *
 * 特殊说明：用 `Object.is` 而不是 `===`，因为它对 `NaN` 的处理符合本场景需要
 * （`NaN` 视为与自身相同，避免某个输入恒为 NaN 时每帧刷帧；`-0` / `+0` 的区分
 * 在本场景无影响）。
 *
 * @param next 本帧签名。
 * @param previous 上一帧签名；`undefined` 表示尚未绘制过。
 * @returns 等价（可走缓存、跳过重绘）时为 true。
 */
export function isSameMainCanvasSignature(
    next: MainCanvasSignature | undefined,
    previous: MainCanvasSignature | undefined,
): boolean {
    if (next === undefined || previous === undefined) return false;
    if (next.length !== previous.length) return false;
    for (let index = 0; index < next.length; index += 1) {
        if (!Object.is(next[index], previous[index])) return false;
    }
    return true;
}
