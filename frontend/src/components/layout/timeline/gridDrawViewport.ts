/**
 * Viewport-source decision for BackgroundGrid imperative redraws.
 * Rule: when a viewport bus exists, always draw from the bus snapshot; fall back to props only without a bus or on an invalid snapshot.
 * Design notes: docs/frontend/components/layout/timeline/gridDrawViewport.md
 */
export interface GridDrawViewport {
    /** 水平绘制偏移（内容坐标原点相对视口左缘）。 */
    scrollLeftPx: number;
    /** 竖直绘制偏移（sticky 视口的竖直平移）。 */
    scrollTopPx: number;
}

/** 视口快照的最小形态（TimelineAxis / 总线 getAxis() 均满足）。 */
export type GridViewportSnapshot = {
    scrollLeftPx: number;
    scrollTopPx: number;
};

export function resolveGridDrawViewport(args: {
    /** 权威视口快照（视口总线）；缺省/非法时退回 props。 */
    busAxis: GridViewportSnapshot | null | undefined;
    /** React 提交的量化 scrollLeft（仅无总线时兜底）。 */
    propScrollLeftPx: number | null | undefined;
    /** React 提交的竖直偏移（仅无总线时兜底）。 */
    propViewportTopPx: number | null | undefined;
}): GridDrawViewport {
    const bus = args.busAxis;
    if (bus && Number.isFinite(bus.scrollLeftPx) && Number.isFinite(bus.scrollTopPx)) {
        return { scrollLeftPx: bus.scrollLeftPx, scrollTopPx: bus.scrollTopPx };
    }
    return {
        scrollLeftPx: Number.isFinite(args.propScrollLeftPx)
            ? (args.propScrollLeftPx as number)
            : 0,
        scrollTopPx: Number.isFinite(args.propViewportTopPx)
            ? (args.propViewportTopPx as number)
            : 0,
    };
}
