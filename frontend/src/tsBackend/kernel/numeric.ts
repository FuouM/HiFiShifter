/**
 * Rust numeric semantics the kernel port relies on.
 *
 * f32 arithmetic: Rust computes `a op b` on f32 operands in single precision. One f64
 * operation followed by `Math.fround` gives the same result for + - * / (f64 has more than
 * twice f32's precision), so every f32 expression in the port is written as one rounded step
 * per operator: `f32(f32(a * b) + c)`.
 */

/** Round to f32 (Rust `as f32`, or the result of one f32 operation). */
export const f32 = Math.fround;

/** `f32::EPSILON`. */
export const F32_EPSILON = 2 ** -23;

/** Rust `f64::clamp` / `f32::clamp` (NaN stays NaN). */
export function clamp(v: number, lo: number, hi: number): number {
    if (Number.isNaN(v)) return v;
    return v < lo ? lo : v > hi ? hi : v;
}

/** Rust `f64::max`: NaN loses to a number. */
export function fmax(a: number, b: number): number {
    if (Number.isNaN(a)) return b;
    if (Number.isNaN(b)) return a;
    return Math.max(a, b);
}

/** Rust `f64::min`: NaN loses to a number. */
export function fmin(a: number, b: number): number {
    if (Number.isNaN(a)) return b;
    if (Number.isNaN(b)) return a;
    return Math.min(a, b);
}

/** Rust `total_cmp` for floats: -NaN < -inf < ... < -0 < +0 < ... < +inf < NaN. */
export function totalCmp(a: number, b: number): number {
    if (Number.isNaN(a) || Number.isNaN(b)) {
        if (Number.isNaN(a) && Number.isNaN(b)) return 0;
        return Number.isNaN(a) ? 1 : -1;
    }
    if (a < b) return -1;
    if (a > b) return 1;
    if (a === 0 && b === 0) {
        const na = Object.is(a, -0);
        const nb = Object.is(b, -0);
        return na === nb ? 0 : na ? -1 : 1;
    }
    return 0;
}

/** Rust `partial_cmp(..).unwrap_or(Equal)`. */
export function partialCmp(a: number, b: number): number {
    return a < b ? -1 : a > b ? 1 : 0;
}

/** Rust `Vec::dedup_by(|a, b| same(a, b))`: keeps the first of each run of equal neighbours. */
export function dedupBy<T>(items: T[], same: (current: T, kept: T) => boolean): T[] {
    const out: T[] = [];
    for (const item of items) {
        if (out.length > 0 && same(item, out[out.length - 1])) continue;
        out.push(item);
    }
    return out;
}

export { compareCodePoints } from "../serde/order.ts";
