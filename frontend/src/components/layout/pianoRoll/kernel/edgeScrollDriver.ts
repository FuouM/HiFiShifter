/**
 * Parameter-editor kernel: drag edge auto-scroll driver (clock, rAF loop, per-axis dispatch).
 * Keeps invariants I-1..I-3; it knows no units, tools or React state.
 * Design notes: docs/frontend/components/layout/pianoRoll/kernel/edgeScrollDriver.md
 */
import type { EdgeScrollBounds } from "../../shared/edgeAutoScroll";
import {
    EDGE_SCROLL_MAX_AXIS_FRAME_MS,
    resolveEdgeScrollRatio,
    type EdgeScrollAxis,
} from "./edgeScrollAxis";

export type { EdgeScrollBounds };

export interface EdgeScrollDriverOptions {
    getBounds: () => EdgeScrollBounds | null;
    /** 本驱动负责的轴。每个轴自带单位、可滚性与手感。 */
    readonly axes: readonly EdgeScrollAxis[];
    /**
     * 本帧允许的轴（可选）。返回 `{x:false,y:false}` 时连轴的可滚性都不读。
     *
     * 这是"这条手势没有竖直轴"的结构表达，不是把速度调成 0。
     */
    readonly resolveAxes?: () => { readonly x: boolean; readonly y: boolean };
    /** 本帧确实滚动了。带指针位置，供调用方按同一位置重算。 */
    onScrolled?: (clientX: number, clientY?: number) => void;
    now?: () => number;
    requestFrame?: (cb: () => void) => number;
    cancelFrame?: (id: number) => void;
}

export interface EdgeScrollDriver {
    step: (
        clientX: number,
        clientY?: number,
        onScrolled?: (clientX: number, clientY?: number) => void,
    ) => boolean;
    track: (
        clientX: number,
        clientY?: number,
        onScrolled?: (clientX: number, clientY?: number) => void,
    ) => void;
    stop: () => void;
    /** 是否有待执行帧或正处在某一帧的执行中。 */
    isRunning: () => boolean;
}

export function createEdgeScrollDriver(options: EdgeScrollDriverOptions): EdgeScrollDriver {
    const now = options.now ?? (() => performance.now());
    const requestFrame = options.requestFrame ?? ((cb: () => void) => requestAnimationFrame(cb));
    const cancelFrame = options.cancelFrame ?? ((id: number) => cancelAnimationFrame(id));

    /** 唯一的帧令牌：`!== null` ⟺ 恰好一个待执行帧（I-1）。 */
    let rafId: number | null = null;
    /** 本帧回调正在执行。执行期间 `track()` 不得排帧（见模块头 I-1）。 */
    let ticking = false;
    /**
     * 取消代次。`stop()` 递增它；`tick()` 在入口记下自己的代次，收尾时若代次
     * 已变就不再续帧（I-3）。
     */
    let generation = 0;
    let lastClientX: number | null = null;
    let lastClientY: number | null = null;
    /** 上一帧的时间戳；`null` = 时钟已复位（指针不在带内 / 手势刚开始）。 */
    let lastFrameAtMs: number | null = null;
    /** 最近一帧的时长，供 `tick` 判断「复位帧」是否需要继续排帧。 */
    let lastFrameMs = 0;
    let trackedOnScrolled: ((clientX: number, clientY?: number) => void) | undefined;

    /**
     * 本帧时长：距**上一帧**，不是距上一次 step。
     *
     * 复位后的第一帧返回 0（本帧不滚），让「带外空闲」永远不会被折算成位移。
     */
    const frameMsFor = (atMs: number, maxFrameMs: number): number => {
        if (lastFrameAtMs === null) {
            lastFrameAtMs = atMs;
            return 0;
        }
        const elapsed = atMs - lastFrameAtMs;
        lastFrameAtMs = atMs;
        if (!Number.isFinite(elapsed) || elapsed <= 0) return 0;
        return Math.min(elapsed, maxFrameMs);
    };

    /** 某个轴的指针坐标与边界；竖直轴缺边界时返回 null。 */
    const axisPointer = (
        axis: EdgeScrollAxis,
        clientX: number,
        clientY: number | null,
        bounds: EdgeScrollBounds,
    ): { pointerPx: number; minPx: number; maxPx: number } | null => {
        if (axis.id === "x") {
            return { pointerPx: clientX, minPx: bounds.left, maxPx: bounds.right };
        }
        if (clientY === null || bounds.top === undefined || bounds.bottom === undefined)
            return null;
        return { pointerPx: clientY, minPx: bounds.top, maxPx: bounds.bottom };
    };

    const axisRatio = (
        axis: EdgeScrollAxis,
        clientX: number,
        clientY: number | null,
        bounds: EdgeScrollBounds,
    ): number => {
        const geometry = axisPointer(axis, clientX, clientY, bounds);
        if (geometry === null) return 0;
        return resolveEdgeScrollRatio({ ...geometry, policy: axis.policy });
    };

    const emitScrolled = (
        clientX: number,
        clientY: number | null,
        callback: ((clientX: number, clientY?: number) => void) | undefined,
    ): void => {
        const fn = callback ?? options.onScrolled;
        if (fn === undefined) return;
        if (clientY === null) fn(clientX);
        else fn(clientX, clientY);
    };

    const activeAxes = (): readonly EdgeScrollAxis[] => {
        const allowed = options.resolveAxes?.();
        if (!allowed) return options.axes;
        return options.axes.filter((axis) => (axis.id === "x" ? allowed.x : allowed.y));
    };

    const step = (
        clientX: number,
        clientY?: number,
        onScrolled?: (clientX: number, clientY?: number) => void,
        boundsIn?: EdgeScrollBounds | null,
    ): boolean => {
        lastClientX = clientX;
        if (clientY !== undefined) lastClientY = clientY;
        // I-2：`tick()` 传进来的矩形与带内判定共用；独立调用时才自己取。
        const bounds = boundsIn === undefined ? options.getBounds() : boundsIn;
        if (!bounds) return false;
        // ★ 每帧只算一次：frameMsFor 会推进时钟，两个轴各调一次会让第二个轴拿到 0。
        const frameMs = frameMsFor(now(), EDGE_SCROLL_MAX_AXIS_FRAME_MS);
        lastFrameMs = frameMs;
        let moved = false;
        for (const axis of activeAxes()) {
            if (!axis.canScroll()) continue;
            const ratio = axisRatio(axis, clientX, lastClientY, bounds);
            if (ratio === 0) continue;
            const axisFrameMs = Math.min(frameMs, axis.maxFrameMs ?? EDGE_SCROLL_MAX_AXIS_FRAME_MS);
            if (axis.apply(ratio, axisFrameMs)) moved = true;
        }
        if (moved) emitScrolled(clientX, lastClientY, onScrolled);
        return moved;
    };

    /** 指针是否落在**任一可滚轴**的触发带内。 */
    const pointerInBand = (
        clientX: number,
        clientY: number | null,
        boundsIn?: EdgeScrollBounds | null,
    ): boolean => {
        const bounds = boundsIn === undefined ? options.getBounds() : boundsIn;
        if (!bounds) return false;
        return activeAxes().some(
            (axis) => axis.canScroll() && axisRatio(axis, clientX, clientY, bounds) !== 0,
        );
    };

    /**
     * 唯一的排帧入口（I-1）。
     *
     * 两个提前返回都是**不变式**，不是优化：`rafId !== null` 说明已经有一帧在
     * 队列里；`ticking` 说明我们正站在那一帧里面，它的收尾会自己续帧。
     */
    const schedule = (): void => {
        if (rafId !== null || ticking) return;
        rafId = requestFrame(tick);
    };

    function tick(): void {
        rafId = null; // 本帧已被消费
        ticking = true; // 但仍在执行：任何重入的 track() 都不得排帧
        const myGeneration = generation;
        let keep = false;
        try {
            const clientX = lastClientX;
            if (clientX !== null) {
                // I-2：一帧只取一次边界。getBoundingClientRect() 是强制同步布局，
                // 旧实现每帧取两次，在重入泄漏下被放大成 O(N²)。
                const bounds = options.getBounds();
                const moved = step(clientX, lastClientY ?? undefined, trackedOnScrolled, bounds);
                /*
                 * 用**最新**指针位置判定带内：`apply()` 期间可能有重入的 track()
                 * 把指针挪走（手势合成的 pointermove 就是这条路），此时本帧就该收尾。
                 */
                const latestX = lastClientX;
                if (latestX === null || !pointerInBand(latestX, lastClientY, bounds)) {
                    // ★ 离开带 ⇒ 复位时钟。否则下一次进带的第一帧会拿到整段带外空闲。
                    lastFrameAtMs = null;
                } else if (moved || lastFrameMs === 0) {
                    // 复位帧（frameMs = 0）不会有位移，但必须继续排帧，否则循环在第一帧就停了。
                    keep = true;
                }
            }
        } finally {
            ticking = false;
            if (keep && myGeneration === generation) schedule();
        }
    }

    const track = (
        clientX: number,
        clientY?: number,
        onScrolled?: (clientX: number, clientY?: number) => void,
    ): void => {
        lastClientX = clientX;
        if (clientY !== undefined) lastClientY = clientY;
        trackedOnScrolled = onScrolled;
        if (!pointerInBand(clientX, lastClientY)) {
            // ★ 离开带 ⇒ 复位时钟并取消挂起帧（与 tick 同一规则，两处都必须做）。
            // 不取消的话，指针移出边缘后仍会多跑一帧才停 —— 那一帧的 frameMs 是
            // 真实帧时长，于是"离开边缘的瞬间"会补一段本不该有的位移。
            lastFrameAtMs = null;
            if (rafId !== null) {
                cancelFrame(rafId);
                rafId = null;
            }
            return;
        }
        schedule();
    };

    const stop = (): void => {
        // I-3：让正在执行的那一帧收尾时知道「我已经被取消了」。
        generation += 1;
        if (rafId !== null) {
            cancelFrame(rafId);
            rafId = null;
        }
        lastClientX = null;
        lastClientY = null;
        lastFrameAtMs = null;
        lastFrameMs = 0;
        trackedOnScrolled = undefined;
    };

    return {
        step,
        track,
        stop,
        isRunning: () => rafId !== null || ticking,
    };
}
