/**
 * Toolbar primitive: the only appearance source of chrome bars and their buttons (height tokens, one separator component).
 * Bar height is a context chosen from an enum by the caller.
 * Design notes: docs/frontend/ui/Toolbar.md
 */
import type { CSSProperties, ReactNode } from "react";

import { useDevicePixelRatio } from "../hooks/useDevicePixelRatio";
import { wholeDevicePxLength } from "../utils/devicePixelLine";
import { AppDensityProvider } from "./density";
import { cx } from "./cx";

/** 横条高度档位，取值来自 `--qt-bar-*` 令牌。 */
export type AppToolbarHeight = "main" | "compact" | "title" | "status";

const HEIGHT_CLASS: Record<AppToolbarHeight, string> = {
    main: "h-qt-bar-main",
    compact: "h-qt-bar-compact",
    title: "h-qt-bar-title",
    status: "h-qt-bar-status",
};

export interface AppToolbarProps {
    height?: AppToolbarHeight;
    /** 左侧区域（可滚动部分）。 */
    leading?: ReactNode;
    /** 右侧区域（固定不滚动，如"更多"按钮）。 */
    trailing?: ReactNode;
    /** 底边分隔线。多数横条需要，浮层标题栏不需要（它贴着自己的内容）。 */
    border?: boolean;
    /**
     * 内容放不下时横向滚动。
     *
     * 默认 **false**（`overflow: visible`）。上一版默认开了滚动，有两个实测后果：
     *
     * 1. **吃掉高度**：26px 的横条里出现 10px 横向滚动条，24px 的按钮放不进
     *    剩下 16px —— 按钮被压扁。
     * 2. **裁剪弹层**：CSS 规范规定 `overflow-x: auto` 时 `overflow-y` 计算为
     *    `auto`，于是该容器成为**裁剪上下文**，放在工具栏里的下拉/气泡会被切掉。
     *
     * 因此"不裁剪"是更重要的默认；确实需要滚动的长工具栏显式打开，并且
     * 打开后**不要在工具栏里放弹层**。
     */
    scrollable?: boolean;
    className?: string;
}

/**
 * 工具栏容器。
 *
 * @example
 * <AppToolbar
 *     height="main"
 *     leading={<><AppToolbarGroup>…</AppToolbarGroup><AppToolbarSeparator /><AppToolbarGroup>…</AppToolbarGroup></>}
 *     trailing={<AppIconButton icon={<GearIcon />} tooltip={t("settings")} />}
 * />
 */
export function AppToolbar({
    height = "main",
    leading,
    trailing,
    border = true,
    scrollable = false,
    className,
}: AppToolbarProps) {
    // 只在这里订阅一次：一个工具栏通常有 5~10 个分隔线，
    // 让每个 separator 各订阅一次 matchMedia 是没必要的。
    const dpr = useDevicePixelRatio();

    return (
        <AppDensityProvider value="compact">
            <div
                className={cx(
                    "flex shrink-0 items-center justify-between gap-2 px-2",
                    HEIGHT_CLASS[height],
                    border && "border-b border-qt-border",
                    className,
                )}
                style={
                    {
                        background: "var(--qt-window)",
                        "--hs-toolbar-hairline": wholeDevicePxLength(1, dpr) + "px",
                    } as CSSProperties
                }
            >
                {/*
                 * 默认 `overflow: visible` —— 不裁剪弹层、不产生吃掉高度的滚动条。
                 * 需要滚动的长工具栏由调用方显式打开 `scrollable`（见该属性说明）。
                 */}
                <div
                    className={cx(
                        "flex min-w-0 flex-1 items-center gap-1",
                        scrollable && "custom-scrollbar overflow-x-auto",
                    )}
                >
                    {leading}
                </div>
                {trailing ? (
                    <div className="flex shrink-0 items-center gap-1">{trailing}</div>
                ) : null}
            </div>
        </AppDensityProvider>
    );
}

/**
 * 组间分隔线。
 *
 * 取代此前 5 种做法。用 1px 竖线 + 令牌高度，不依赖 Radix `Separator`
 * （它带自己的颜色变量，与 `--qt-*` 主题体系是两套）。
 */
export function AppToolbarSeparator({
    className,
    height = 16,
}: {
    className?: string;
    /**
     * 竖线高度（CSS px）。
     *
     * 【为什么可调】主工具栏（32px 高、24px 按钮）用 16px 就够；编辑器面板的工具条
     * 同为 32px，但它相邻的按钮组更密，18px 的分隔线在视觉上与按钮同高。
     * 这个维度此前写死成 `h-4`，于是需要 18px 的调用方只能绕过原语自己画一条
     * —— 那正是"同一个工具栏里两种分隔线"的来源。
     */
    height?: number;
}) {
    return (
        <div
            aria-hidden="true"
            className={cx("mx-1 shrink-0 bg-qt-border", className)}
            style={{ width: "var(--hs-toolbar-hairline, 1px)", height }}
        />
    );
}

/**
 * 一个**功能组**：换行时的最小单位。
 *
 * 【为什么必须自成一体】`shrink-0` 保证组内绝不折行（否则 `BPM:` 会和它的输入框分到
 * 两行）；`whitespace-nowrap` 保证组内文字不逐字断行。两者合起来，换行只能发生在
 * **组与组之间**，这正是"按功能分组换行"的定义。
 *
 * 【为什么分隔线在组**内部**（`divider`）而不是组与组之间】
 * 分隔线若是一个独立兄弟元素，它后面那一组换行时会把它留在**行首** —— 屏幕最左边
 * 孤零零一根竖线。CSS 没有"行首选择器"，靠测量 `offsetTop` 去补丁则要在每次
 * 重排后重新判断（实测窗口缩放时会有一次算错、之后不再重算的窗口）。
 * 把分隔线挂在组尾之后，"它跟着谁换行"由布局本身决定：组换行，分隔线跟着走，
 * 永远落在上一行的末尾 —— 一个像素的 JS 都不需要。
 *
 * `divider` 为 `false` 时组尾不带分隔线（最后那一组用）。
 */
export function AppToolbarGroup({
    children,
    divider = true,
}: {
    children: ReactNode;
    divider?: boolean;
}) {
    return (
        <div data-toolbar-group className="flex shrink-0 items-center gap-1 whitespace-nowrap">
            {children}
            {divider ? <AppToolbarSeparator /> : null}
        </div>
    );
}
