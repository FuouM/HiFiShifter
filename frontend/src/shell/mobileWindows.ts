/**
 * "Window" section of the mobile drawer: the only entry to open/close every panel, plus "close current window" and "reset layout"; pure functions.
 * Design notes: docs/frontend/shell/mobileWindows.md
 */

import type { DockLayout } from "../features/dock/dockTypes";
import { listPanelEntriesFromLayout } from "../features/dock/dockApi";
import type { MessageKey } from "../i18n/messages";

/** 一行窗口开关。 */
export interface MobileWindowRow {
    panelId: string;
    /** 面板标题键（与桌面「视图 → 窗口」同一份词条）。 */
    titleKey: MessageKey;
    /** 当前是否显示在屏幕上（停靠或浮动都算）。 */
    visible: boolean;
}

/**
 * 从布局派生出窗口清单。
 *
 * 【为什么直接复用 `listPanelEntriesFromLayout`】桌面「视图 → 窗口」的勾选状态、
 * 面板清单与排除规则（`excludeFromWindowMenu`）都住在那里。另写一份筛选会让
 * "手机上少一个面板 / 多一个设置面板"这类差异悄悄出现，而两处都看起来是对的。
 */
export function buildMobileWindowRows(layout: DockLayout): MobileWindowRow[] {
    return listPanelEntriesFromLayout(layout).map((entry) => ({
        panelId: entry.panelId,
        titleKey: entry.titleKey,
        visible: entry.visible,
    }));
}

/** 分区标题右侧的摘要，例如 "2/4"。没有可列的面板时返回空串。 */
export function windowSummary(rows: readonly MobileWindowRow[]): string {
    if (rows.length === 0) return "";
    const visible = rows.filter((row) => row.visible).length;
    return `${visible}/${rows.length}`;
}
