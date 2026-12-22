/**
 * Parameter editor: which `{pxPerSec, scrollLeft}` panel-side render projection and interaction use.
 * Kernel viewport is truth once the host exists; render-time refs are only the mount-time fallback.
 * Design notes: docs/frontend/components/layout/pianoRoll/kernel/viewportSource.md
 */
export interface PanelRenderViewportArgs {
    /** 内核视口（`getViewport()`；未挂载时为 null）。 */
    kernelView: { pxPerSec: number; scrollLeft: number } | null;
    /** 渲染期同步的横向缩放（兜底）。 */
    refPxPerSec: number;
    /** 渲染期同步的横向位置（**绘制坐标**，兜底）。 */
    refScrollLeftPx: number;
}

/** 渲染投影的视口（绘制坐标）。 */
export interface PanelRenderViewport {
    pxPerSec: number;
    scrollLeftPx: number;
}

/**
 * 解析面板渲染投影应使用的视口。
 *
 * 流程：内核视口存在且合法 → 取内核；否则退回渲染期 refs。
 *
 * @param args 见 `PanelRenderViewportArgs`。
 * @returns 绘制坐标下的 `{pxPerSec, scrollLeftPx}`。
 */
export function resolvePanelRenderViewport(args: PanelRenderViewportArgs): PanelRenderViewport {
    const view = args.kernelView;
    if (view !== null && Number.isFinite(view.pxPerSec) && Number.isFinite(view.scrollLeft)) {
        return { pxPerSec: view.pxPerSec, scrollLeftPx: view.scrollLeft };
    }
    return {
        pxPerSec: Number.isFinite(args.refPxPerSec) ? args.refPxPerSec : 0,
        scrollLeftPx: Number.isFinite(args.refScrollLeftPx) ? args.refScrollLeftPx : 0,
    };
}
