/*
 * Panel render-function registry: decouples panel definition from the source of panel props.
 * `App.tsx` writes closures on each render; writes need no subscription notification.
 * Design notes: docs/frontend/features/dock/panelRenderer.md
 */

import type { ReactNode } from "react";

import type { DockForm } from "./dockTypes";

/**
 * 面板渲染函数。
 *
 * 接收窗体本身（而不是只接收 panelId）：多实例面板需要知道"我是哪一个"
 * ——参数编辑器要判断自己是否与时间轴上下堆叠（决定同步偏移怎么算），
 * 将来开放 API 时用户面板同样需要读自己的 props。
 */
export type PanelRenderFunction = (form: DockForm) => ReactNode;

const renderers = new Map<string, PanelRenderFunction>();

/**
 * 登记（或更新）面板的渲染函数。
 *
 * 在渲染期调用是安全的：写入是幂等的，且没有订阅者会在写入时被唤醒。
 */
export function setPanelRenderer(panelId: string, render: PanelRenderFunction): void {
    renderers.set(panelId, render);
}

export function getPanelRenderer(panelId: string): PanelRenderFunction | undefined {
    return renderers.get(panelId);
}

export function clearPanelRenderer(panelId: string): void {
    renderers.delete(panelId);
}

/** 仅测试用。 */
export function resetPanelRenderersForTests(): void {
    renderers.clear();
}
