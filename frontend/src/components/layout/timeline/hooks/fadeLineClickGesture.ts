/**
 * fadeLineClickGesture: single-click / double-click disambiguation for fade envelope lines (time window + target key).
 * Rule: a second press on the same target key within DOUBLE_MS is a double click; do not rely on PointerEvent.detail.
 * Design notes: docs/frontend/components/layout/timeline/hooks/fadeLineClickGesture.md
 */

const DOUBLE_MS = 320;

let lastDown: { key: string; time: number } | null = null;

export type FadeLineClickPhase = "first" | "double";

/** 记录一次包络线按下；返回本次按下属于双击的第二击还是首次单击。 */
export function noteFadeLinePointerDown(key: string): FadeLineClickPhase {
    const now = performance.now();
    const prev = lastDown;
    lastDown = { key, time: now };
    if (prev && prev.key === key && now - prev.time <= DOUBLE_MS) {
        return "double";
    }
    return "first";
}
