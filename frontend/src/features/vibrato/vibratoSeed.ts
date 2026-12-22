/**
 * Deterministic seed for irregularity.
 * Stored as the `VibratoPreset.seed` field; never `Math.random()`.
 * Design notes: docs/frontend/features/vibrato/vibratoSeed.md
 */

/** 种子的合法区间（与 `VIBRATO_LIMITS.seed` 同源）。 */
export const VIBRATO_SEED_MAX = 99999;

/** 整数哈希：字符串 → 32 位无符号整数。与 `vibratoCurve.ts` 的哈希同族，避免引入依赖。 */
function hashString(value: string): number {
    let hash = 0x811c9dc5;
    for (let i = 0; i < value.length; i += 1) {
        hash ^= value.charCodeAt(i);
        hash = Math.imul(hash, 0x01000193);
    }
    return hash >>> 0;
}

/**
 * 由预设取一个稳定的种子。
 *
 * 优先读字段；字段缺失或非有限时回落到按 id 派生 —— 旧配置里没有 `seed`，
 * 回落到 id 哈希既保证它们仍能加载，又保持"每个预设各有各的随机味"。
 */
export function vibratoSeedForPreset(preset: { id: string; seed?: number }): number {
    if (Number.isFinite(preset.seed)) {
        const value = Math.round(preset.seed as number);
        return Math.min(VIBRATO_SEED_MAX, Math.max(0, value));
    }
    return hashString(preset.id) % (VIBRATO_SEED_MAX + 1);
}

/** 掷一次骰子：一个 `0..VIBRATO_SEED_MAX` 的随机种子。 */
export function randomVibratoSeed(): number {
    return Math.floor(Math.random() * (VIBRATO_SEED_MAX + 1));
}
