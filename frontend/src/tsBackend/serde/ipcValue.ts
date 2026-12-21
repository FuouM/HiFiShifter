/**
 * What the WebView receives for a command reply: the JS value `JSON.parse` gives for the text
 * Tauri sends (`serde_json::to_string` of the reply).
 *
 * The TS backend hands replies to the frontend without a JSON round trip, so it builds that
 * value directly from the typed tree `codec.encode` makes. Two details make it differ from the
 * value the kernel port works on:
 *
 * - an f32 arrives as the shortest decimal that reads back as the same f32 (`0.8`, not
 *   `0.800000011920929`), so the JS number is the f64 nearest that decimal;
 * - fields serde skips (`skip_serializing_if`) are absent, `None` is `null`, non-finite floats
 *   are `null`, and integers beyond 2^53 lose precision exactly as `JSON.parse` loses it.
 */

import { encode } from "./codec.ts";
import { formatFloat, type Ser } from "./ser.ts";

/**
 * `JSON.parse(serde_json::to_string(v))`, built from the typed tree. With `widened`, f32
 * values arrive as their exact f64 value, as when the reply went through
 * `serde_json::to_value` / `json!` first (replies such as `{ timeline, createdTrackIds }`).
 */
export function serToIpcValue(s: Ser, widened = false): unknown {
    if (s === null || typeof s === "boolean" || typeof s === "string") return s;
    if (Array.isArray(s)) return s.map((x) => serToIpcValue(x, widened));
    if ("f" in s) {
        if (!Number.isFinite(s.v)) return null;
        return s.f === "f32" && !widened ? Number(formatFloat(s.v, "f32")) : s.v;
    }
    if ("i" in s) return typeof s.i === "bigint" ? Number(s.i) : s.i;
    const out: Record<string, unknown> = {};
    for (const [key, value] of s.entries) out[key] = serToIpcValue(value, widened);
    return out;
}

/** The reply value of a kernel type, as the frontend receives it over Tauri. */
export function toIpcValue<T = unknown>(typeName: string, value: unknown, widened = false): T {
    return serToIpcValue(encode(typeName, value), widened) as T;
}
