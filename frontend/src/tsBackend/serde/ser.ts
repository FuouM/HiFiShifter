/**
 * Typed serialization tree and the two writers the kernel uses: serde_json and rmp-serde.
 *
 * Why a tree: JS numbers don't say whether they are `f32`, `f64` or an integer, but every
 * writer must. `codec.ts` encodes a value into this tree with the schema's widths, then a
 * writer turns it into bytes exactly as the Rust side would:
 *
 * - serde_json: integers as integers, floats through ryu (`1.0`, `0.1`, `1e-7`, `1e16`), f32
 *   at f32 precision (`0.8`), compact or pretty (two-space indent).
 * - serde_json `Value` (what `serde_json::to_value` / `json!` produce): keys sorted, f32 widened
 *   to f64 (`0.800000011920929`). Used for golden snapshots and content hashes.
 * - rmp-serde `to_vec_named`: maps with field names, f32 as float32, f64 as float64, integers in
 *   their most compact encoding.
 */

import { compareCodePoints } from "./order.ts";

export type SerFloat = { readonly f: "f32" | "f64"; readonly v: number };
export type SerInt = { readonly i: number | bigint };
export type SerMap = { readonly entries: ReadonlyArray<readonly [string, Ser]> };
export type Ser = null | boolean | string | SerFloat | SerInt | Ser[] | SerMap;

export const ser = {
    f32: (v: number): SerFloat => ({ f: "f32", v: Math.fround(v) }),
    f64: (v: number): SerFloat => ({ f: "f64", v }),
    int: (v: number | bigint): SerInt => ({ i: v }),
    map: (entries: ReadonlyArray<readonly [string, Ser]>): SerMap => ({ entries }),
};

function isFloat(s: Ser): s is SerFloat {
    return typeof s === "object" && s !== null && !Array.isArray(s) && "f" in s;
}

function isInt(s: Ser): s is SerInt {
    return typeof s === "object" && s !== null && !Array.isArray(s) && "i" in s;
}

function isMap(s: Ser): s is SerMap {
    return typeof s === "object" && s !== null && !Array.isArray(s) && "entries" in s;
}

// ── ryu float formatting (serde_json) ─────────────────────────────────────────────────────

/** Shortest round-trip decimal digits and exponent of a finite non-zero f64. */
function shortestF64(v: number): { digits: string; exp: number } {
    const [mant, e] = Math.abs(v).toExponential().split("e");
    const digits = mant.replace(".", "");
    return { digits, exp: Number(e) };
}

/** Shortest decimal that reads back as the same f32 (ryu's f32 output digits). */
function shortestF32(v: number): { digits: string; exp: number } {
    const a = Math.abs(v);
    for (let p = 1; p <= 9; p++) {
        const s = a.toExponential(p - 1);
        if (Math.fround(Number(s)) === a) {
            const [mant, e] = s.split("e");
            return { digits: mant.replace(".", "").replace(/0+$/, "") || "0", exp: Number(e) };
        }
    }
    return shortestF64(a);
}

/**
 * ryu's `format_finite` layout for digits `d1 d2 ... dn` times 10^(exp) where exp is the
 * exponent of the first digit (scientific form `d1.d2...e{exp}`).
 */
function ryuLayout(negative: boolean, digits: string, sciExp: number): string {
    const sign = negative ? "-" : "";
    const length = digits.length;
    const kk = sciExp + 1; // position of the decimal point relative to the digit string
    const e = kk - length; // exponent of the last digit
    if (e >= 0 && kk <= 16) {
        return `${sign}${digits}${"0".repeat(e)}.0`;
    }
    if (kk > 0 && kk <= 16) {
        return `${sign}${digits.slice(0, kk)}.${digits.slice(kk)}`;
    }
    if (kk > -5 && kk <= 0) {
        return `${sign}0.${"0".repeat(-kk)}${digits}`;
    }
    const exp = kk - 1;
    if (length === 1) {
        return `${sign}${digits}e${exp}`;
    }
    return `${sign}${digits[0]}.${digits.slice(1)}e${exp}`;
}

/** serde_json's text for a float of the given width. Non-finite values are `null`. */
export function formatFloat(v: number, width: "f32" | "f64"): string {
    if (!Number.isFinite(v)) return "null";
    if (v === 0) return Object.is(v, -0) ? "-0.0" : "0.0";
    // Small whole numbers (curve pads, frame counts) print as `N.0` in both widths; ryu only
    // switches to exponent form far above this bound.
    if (Number.isInteger(v) && Math.abs(v) < 1e7) return `${v}.0`;
    const { digits, exp } = width === "f32" ? shortestF32(v) : shortestF64(v);
    return ryuLayout(v < 0, digits, exp);
}

// ── serde_json writer ─────────────────────────────────────────────────────────────────────

export interface JsonOptions {
    /** Two-space indented, as `serde_json::to_string_pretty`. */
    pretty?: boolean;
    /**
     * `serde_json::Value` semantics: object keys sorted (no `preserve_order`) and f32 widened
     * to f64, as after `serde_json::to_value`.
     */
    asValue?: boolean;
}

/** Writes `node` as serde_json would. */
export function toJsonText(node: Ser, options: JsonOptions = {}): string {
    const out: string[] = [];
    write(node, 0);
    return out.join("");

    function newline(depth: number): void {
        if (options.pretty) out.push("\n", "  ".repeat(depth));
    }

    function write(s: Ser, depth: number): void {
        if (s === null) {
            out.push("null");
        } else if (typeof s === "boolean") {
            out.push(s ? "true" : "false");
        } else if (typeof s === "string") {
            out.push(JSON.stringify(s));
        } else if (Array.isArray(s)) {
            if (s.length === 0) {
                out.push("[]");
                return;
            }
            out.push("[");
            s.forEach((item, idx) => {
                if (idx > 0) out.push(",");
                newline(depth + 1);
                write(item, depth + 1);
            });
            newline(depth);
            out.push("]");
        } else if (isFloat(s)) {
            out.push(formatFloat(s.v, options.asValue ? "f64" : s.f));
        } else if (isInt(s)) {
            out.push(String(s.i));
        } else if (isMap(s)) {
            const entries = options.asValue
                ? [...s.entries].sort(([a], [b]) => compareCodePoints(a, b))
                : s.entries;
            if (entries.length === 0) {
                out.push("{}");
                return;
            }
            out.push("{");
            entries.forEach(([key, value], idx) => {
                if (idx > 0) out.push(",");
                newline(depth + 1);
                out.push(JSON.stringify(key), options.pretty ? ": " : ":");
                write(value, depth + 1);
            });
            newline(depth);
            out.push("}");
        }
    }
}

// ── rmp-serde writer (MessagePack, `to_vec_named`) ───────────────────────────────────────

class ByteWriter {
    private buf = new Uint8Array(1024);
    private view = new DataView(this.buf.buffer);
    length = 0;

    private reserve(n: number): void {
        if (this.length + n <= this.buf.length) return;
        let size = this.buf.length * 2;
        while (size < this.length + n) size *= 2;
        const next = new Uint8Array(size);
        next.set(this.buf.subarray(0, this.length));
        this.buf = next;
        this.view = new DataView(next.buffer);
    }

    u8(v: number): void {
        this.reserve(1);
        this.buf[this.length++] = v;
    }

    u16(v: number): void {
        this.reserve(2);
        this.view.setUint16(this.length, v);
        this.length += 2;
    }

    u32(v: number): void {
        this.reserve(4);
        this.view.setUint32(this.length, v);
        this.length += 4;
    }

    u64(v: bigint): void {
        this.reserve(8);
        this.view.setBigUint64(this.length, v);
        this.length += 8;
    }

    i64(v: bigint): void {
        this.reserve(8);
        this.view.setBigInt64(this.length, v);
        this.length += 8;
    }

    f32(v: number): void {
        this.reserve(4);
        this.view.setFloat32(this.length, v);
        this.length += 4;
    }

    f64(v: number): void {
        this.reserve(8);
        this.view.setFloat64(this.length, v);
        this.length += 8;
    }

    bytes(b: Uint8Array): void {
        this.reserve(b.length);
        this.buf.set(b, this.length);
        this.length += b.length;
    }

    result(): Uint8Array {
        return this.buf.slice(0, this.length);
    }
}

/** rmp's `write_sint` / `write_uint`: the most compact encoding of an integer. */
function writeInt(w: ByteWriter, value: number | bigint): void {
    const v = BigInt(value);
    if (v >= 0n) {
        if (v < 128n) w.u8(Number(v));
        else if (v < 256n) {
            w.u8(0xcc);
            w.u8(Number(v));
        } else if (v < 65536n) {
            w.u8(0xcd);
            w.u16(Number(v));
        } else if (v < 4294967296n) {
            w.u8(0xce);
            w.u32(Number(v));
        } else {
            w.u8(0xcf);
            w.u64(v);
        }
        return;
    }
    if (v >= -32n) w.u8(0x100 + Number(v));
    else if (v >= -128n) {
        w.u8(0xd0);
        w.u8(0x100 + Number(v));
    } else if (v >= -32768n) {
        w.u8(0xd1);
        w.u16(0x10000 + Number(v));
    } else if (v >= -2147483648n) {
        w.u8(0xd2);
        w.u32(0x100000000 + Number(v));
    } else {
        w.u8(0xd3);
        w.i64(v);
    }
}

const utf8 = new TextEncoder();

function writeLen(w: ByteWriter, len: number, fix: number, fixMax: number, m16: number): void {
    if (len <= fixMax) w.u8(fix | len);
    else if (len < 65536) {
        w.u8(m16);
        w.u16(len);
    } else {
        w.u8(m16 + 1);
        w.u32(len);
    }
}

/** Writes `node` as `rmp_serde::to_vec_named` would. */
export function toMsgpack(node: Ser): Uint8Array {
    const w = new ByteWriter();
    write(node);
    return w.result();

    function write(s: Ser): void {
        if (s === null) {
            w.u8(0xc0);
        } else if (typeof s === "boolean") {
            w.u8(s ? 0xc3 : 0xc2);
        } else if (typeof s === "string") {
            const b = utf8.encode(s);
            if (b.length < 32) w.u8(0xa0 | b.length);
            else if (b.length < 256) {
                w.u8(0xd9);
                w.u8(b.length);
            } else if (b.length < 65536) {
                w.u8(0xda);
                w.u16(b.length);
            } else {
                w.u8(0xdb);
                w.u32(b.length);
            }
            w.bytes(b);
        } else if (Array.isArray(s)) {
            writeLen(w, s.length, 0x90, 15, 0xdc);
            s.forEach(write);
        } else if (isFloat(s)) {
            if (s.f === "f32") {
                w.u8(0xca);
                w.f32(s.v);
            } else {
                w.u8(0xcb);
                w.f64(s.v);
            }
        } else if (isInt(s)) {
            writeInt(w, s.i);
        } else if (isMap(s)) {
            writeLen(w, s.entries.length, 0x80, 15, 0xde);
            for (const [key, value] of s.entries) {
                write(key);
                write(value);
            }
        }
    }
}
