/**
 * "Content key" helper for explicit grid-line arrays (used by BackgroundGrid's redraw-skip check).
 * Rule: the key must be a full-sequence key sensitive to every line position; never sample.
 * Design notes: docs/frontend/components/layout/timeline/gridLineKey.md
 */

/** 完整内容键：null / 空数组 / 长度 + 全部位置（浮点精确序列化）。 */
export function explicitGridLinesKey(xs: number[] | null | undefined): string {
    if (!xs) return "-";
    if (xs.length === 0) return "0";
    return `${xs.length}|${xs.join(",")}`;
}
