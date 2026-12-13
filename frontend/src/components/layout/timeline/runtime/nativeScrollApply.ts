/**
 * Read-back-after-write helper for native scroll writes.
 * Rule: all programmatic writes go through it, and downstream sync uses the read-back value, never the requested one.
 * Design notes: docs/frontend/components/layout/timeline/runtime/nativeScrollApply.md
 */
export function applyNativeScrollLeft(scroller: HTMLDivElement, requested: number): number {
    scroller.scrollLeft = requested;
    return scroller.scrollLeft;
}
