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

/**
 * Rust `format!("{:.prec$}", v)` for an f64: the exact binary value rounded half to even, sign
 * kept for negative values (also `-0.0`). `Number.prototype.toFixed` rounds ties up and gives
 * up above 1e21, so it can't stand in.
 */
export function formatFixed(v: number, prec: number): string {
    if (Number.isNaN(v)) return "NaN";
    if (!Number.isFinite(v)) return v > 0 ? "inf" : "-inf";
    const view = new DataView(new ArrayBuffer(8));
    view.setFloat64(0, v);
    const hi = view.getUint32(0);
    const lo = view.getUint32(4);
    const negative = hi >>> 31 === 1;
    const biased = (hi >>> 20) & 0x7ff;
    let mant = (BigInt(hi & 0xfffff) << 32n) | BigInt(lo);
    let exp: number;
    if (biased === 0) {
        exp = -1074;
    } else {
        mant |= 1n << 52n;
        exp = biased - 1075;
    }
    const scale = 10n ** BigInt(prec);
    let q: bigint;
    if (exp >= 0) {
        q = (mant << BigInt(exp)) * scale;
    } else {
        const num = mant * scale;
        const den = 1n << BigInt(-exp);
        q = num / den;
        const twice = (num % den) * 2n;
        if (twice > den || (twice === den && q % 2n === 1n)) q += 1n;
    }
    let digits = q.toString();
    if (prec > 0) {
        digits = digits.padStart(prec + 1, "0");
        digits = `${digits.slice(0, -prec)}.${digits.slice(-prec)}`;
    }
    return negative ? `-${digits}` : digits;
}

/**
 * Rust `format!("{}", v)` for an f64: the shortest round-trip digits written out in plain
 * decimal (never an exponent), `-0` for negative zero, `NaN` / `inf` / `-inf`.
 */
export function displayF64(v: number): string {
    if (Number.isNaN(v)) return "NaN";
    if (!Number.isFinite(v)) return v > 0 ? "inf" : "-inf";
    if (v === 0) return Object.is(v, -0) ? "-0" : "0";
    const [mantissa, expText] = Math.abs(v).toExponential().split("e");
    const digits = mantissa.replace(".", "");
    const point = Number(expText) + 1;
    let text: string;
    if (point <= 0) text = `0.${"0".repeat(-point)}${digits}`;
    else if (point >= digits.length) text = digits + "0".repeat(point - digits.length);
    else text = `${digits.slice(0, point)}.${digits.slice(point)}`;
    return v < 0 ? `-${text}` : text;
}

/** Rust `f64::round` (half away from zero). */
export function roundHalfAway(v: number): number {
    return Math.sign(v) * Math.round(Math.abs(v));
}

/** Rust `v as u32` for an f64: saturating, NaN -> 0. */
export function asU32(v: number): number {
    if (Number.isNaN(v)) return 0;
    return Math.min(Math.max(Math.trunc(v), 0), 0xffffffff);
}
