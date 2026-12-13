/**
 * Parameter-editor "interaction viewport" bus (horizontal projection + vertical value range).
 * Publishing is a microtask, `get()` stays synchronous; unchanged values are not broadcast.
 * Design notes: docs/frontend/components/layout/pianoRoll/pianoRollInteractionViewportBus.md
 */
export interface PianoRollInteractionViewport {
    readonly scrollLeftPx: number;
    readonly pxPerSec: number;
    readonly viewportWidthPx: number;
    readonly viewportHeightPx: number;
    readonly param: string;
    readonly valueCenter: number;
    readonly valueSpan: number;
    readonly dpr: number;
}

const EMPTY: PianoRollInteractionViewport = {
    scrollLeftPx: 0,
    pxPerSec: 150,
    viewportWidthPx: 1,
    viewportHeightPx: 1,
    param: "pitch",
    valueCenter: 60,
    valueSpan: 24,
    dpr: 1,
};

let current = EMPTY;
const listeners = new Set<(next: PianoRollInteractionViewport) => void>();
/** 待投递的最新值；同一微任务内的多次发布只保留最后一个。 */
let pendingDelivery: PianoRollInteractionViewport | null = null;
let deliveryScheduled = false;

function deliver(): void {
    deliveryScheduled = false;
    const next = pendingDelivery;
    pendingDelivery = null;
    if (next === null) return;
    for (const listener of listeners) listener(next);
}

export const pianoRollInteractionViewportBus = {
    /**
     * 发布一次交互视口。**同一帧内的多次发布合并成一次**，且值不变不广播。
     *
     * 状态（`get()`）立刻生效，通知推迟到下一个微任务 —— 见模块头。
     */
    publish(next: PianoRollInteractionViewport): void {
        if (isSameInteractionViewport(current, next)) return;
        current = next;
        pendingDelivery = next;
        if (deliveryScheduled) return;
        deliveryScheduled = true;
        queueMicrotask(deliver);
    },
    get(): PianoRollInteractionViewport {
        return current;
    },
    subscribe(fn: (next: PianoRollInteractionViewport) => void): () => void {
        listeners.add(fn);
        return () => {
            listeners.delete(fn);
        };
    },
};

export function isSameInteractionViewport(
    a: PianoRollInteractionViewport | null,
    b: PianoRollInteractionViewport,
): boolean {
    return (
        a !== null &&
        a.scrollLeftPx === b.scrollLeftPx &&
        a.pxPerSec === b.pxPerSec &&
        a.viewportWidthPx === b.viewportWidthPx &&
        a.viewportHeightPx === b.viewportHeightPx &&
        a.param === b.param &&
        a.valueCenter === b.valueCenter &&
        a.valueSpan === b.valueSpan &&
        a.dpr === b.dpr
    );
}
