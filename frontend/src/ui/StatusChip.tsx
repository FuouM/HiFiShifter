/**
 * Status chip primitive: the only appearance source for status-bar and badge-style small markers.
 * `tone` carries semantics; colours come from Radix semantic scales.
 * Design notes: docs/frontend/ui/StatusChip.md
 */
import type { ReactNode } from "react";

import { cx } from "./cx";

/**
 * 状态语义。每一档对应 SoulWindow `.daw-chip` 的一个色调修饰（见 `TONE_CLASS`），
 * 颜色取 SoulWindow 令牌，因此跟随明暗主题（`:root[data-theme]` 切换时无需额外处理）。
 */
export type AppStatusTone = "neutral" | "accent" | "success" | "warning" | "danger";

// SoulWindow 的 `.daw-chip` 色调修饰（pro 层）：颜色、边框与底色都来自 SoulWindow 令牌，
// 因此跟随明暗主题与高对比度主题。`neutral` 就是不带修饰的 `.daw-chip`。
const TONE_CLASS: Record<AppStatusTone, string | undefined> = {
    neutral: undefined,
    accent: "daw-chip--accent",
    success: "daw-chip--ok",
    warning: "daw-chip--warn",
    danger: "daw-chip--err",
};

export interface AppStatusChipProps {
    children: ReactNode;
    tone?: AppStatusTone;
    /** 等宽数字，用于会跳动的计数，避免文字宽度抖动。 */
    tabular?: boolean;
    className?: string;
    /**
     * 悬停提示（项目自定义气泡，走 `data-tooltip` 通道）。
     *
     * 【为什么与 `title` 并存】与 `ui/ListRow.tsx` 同一取舍：`tooltip` 走项目
     * 自定义气泡（样式/换行/明暗主题一致，且同时服务于无障碍朗读），`title` 是
     * 浏览器原生提示（延迟长、样式不可控、深色主题下常撞色）。新代码用 `tooltip`。
     *
     * 【为什么多行可以是一个字符串】气泡是 `white-space: pre-wrap`
     * （`index.css:1594`），所以 `\n` 会被如实渲染成换行 —— 这正是
     * `dock/DockLayoutMenu` 的 `dockDragHint` 两行提示采用的形式。
     */
    tooltip?: string;
    /** 原生浏览器提示。新代码优先用 `tooltip`。 */
    title?: string;
    /**
     * 是否作为 **live region** 播报。
     *
     * 【为什么默认 `off`】状态片有二十来处调用点，其中绝大多数是"会自己变化的计数"
     * （载入中、已选 3 项）。默认播报等于每次数字变化都打断读屏。只有"用户现在必须
     * 知道、而且只发生一次"的结论（错误、只读）才该显式打开。
     */
    live?: "off" | "polite" | "assertive";
}

/**
 * 状态片。
 *
 * @example
 * <AppStatusChip tone="accent">{t("common_loading")}</AppStatusChip>
 * <AppStatusChip tone="danger" tooltip={t("why_failed")}>{errorCount}</AppStatusChip>
 */
export function AppStatusChip({
    children,
    tone = "neutral",
    tabular = false,
    className,
    tooltip,
    title,
    live = "off",
}: AppStatusChipProps) {
    const liveProps =
        live === "off" ? {} : ({ role: "status", "aria-live": live, "aria-atomic": true } as const);
    return (
        <span
            title={title}
            {...liveProps}
            // 【为什么只写一个属性】与 `AppListRow` 同口径（`ui/ListRow.tsx:166`）：
            // `data-tooltip` 就是自定义通道的唯一入口，命中判据在
            // `AppTooltipProvider`（`components/AppTooltip.tsx:256`）。空串与
            // undefined 都不写，免得"命中了一个空元素"让气泡反复显示空内容。
            data-tooltip={tooltip || undefined}
            className={cx(
                "daw-chip shrink-0",
                TONE_CLASS[tone],
                tabular && "tabular-nums",
                className,
            )}
        >
            {children}
        </span>
    );
}
