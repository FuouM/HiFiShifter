/**
 * Timeline render kernel: capacity policy for the instance buffer (`Float32Array`).
 * Keep if large enough, else grow to `max(needed, current × 2)`.
 * Design notes: docs/frontend/components/layout/renderKernel/gl/instanceBuffer.md
 */

/**
 * 计算实例缓冲的目标容量（float 数）。
 *
 * 流程：非法输入归零 → 容量已足够则原样返回 → 否则取 `max(needed, current × 2)`。
 *
 * 特殊说明：倍增而非精确分配，且新容量至少为 `needed`（保证一次调用后一定能容纳）；
 * `current = 0` 时直接返回 `needed`（首次分配不做无意义的翻倍）。
 *
 * @param currentFloats 当前缓冲容量（float 数）。
 * @param neededFloats 本次需要容纳的 float 数。
 * @returns 目标容量（float 数）；不会小于 `currentFloats`。
 */
export function resolveBufferFloats(currentFloats: number, neededFloats: number): number {
    const current =
        Number.isFinite(currentFloats) && currentFloats > 0 ? Math.floor(currentFloats) : 0;
    const needed = Number.isFinite(neededFloats) && neededFloats > 0 ? Math.ceil(neededFloats) : 0;
    if (needed <= current) return current;
    return Math.max(needed, current * 2);
}
