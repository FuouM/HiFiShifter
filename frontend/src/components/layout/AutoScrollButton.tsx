/**
 * Auto-scroll toolbar button: left click toggles, right click chooses the mode (scrolling / paging).
 * Design notes: docs/frontend/components/layout/AutoScrollButton.md
 */
import { useRef, useState } from "react";
import { Box } from "@radix-ui/themes";

import { useI18n } from "../../i18n/I18nProvider";
import { AppAnchoredMenu, AppIconButton } from "../../ui";
import { AUTO_SCROLL_MODES, type AutoScrollMode } from "../../utils/autoFollowScroll";

/** 滚动式：一个视口窗口 + 播放头 + 连续右移的箭头（"视图跟着光标走"）。 */
export function AutoScrollContinuousIcon() {
    return (
        <svg
            width="15"
            height="15"
            viewBox="0 0 15 15"
            fill="none"
            aria-hidden="true"
            data-hs-auto-scroll-icon="continuous"
        >
            {/* 视口窗口（弱化：它是"画面"，不是"动作"） */}
            <rect
                x="1.4"
                y="3.1"
                width="12.2"
                height="8.8"
                rx="1.4"
                stroke="currentColor"
                strokeWidth="1"
                opacity="0.45"
            />
            {/* 播放头 */}
            <path d="M4.6 4.9V10.1" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
            {/* 连续位移：轨道 + 箭头 */}
            <path d="M6.6 7.5H11.3" stroke="currentColor" strokeWidth="1.1" strokeLinecap="round" />
            <path
                d="M9.5 5.8L11.6 7.5L9.5 9.2"
                stroke="currentColor"
                strokeWidth="1.1"
                strokeLinecap="round"
                strokeLinejoin="round"
            />
        </svg>
    );
}

/** 翻页式：当前页 / 下一页 + 跨页箭头（"越界才翻一整页"）。 */
export function AutoScrollPageIcon() {
    return (
        <svg
            width="15"
            height="15"
            viewBox="0 0 15 15"
            fill="none"
            aria-hidden="true"
            data-hs-auto-scroll-icon="page"
        >
            {/* 当前页（弱化） */}
            <rect
                x="1"
                y="3.1"
                width="4.8"
                height="8.8"
                rx="1.2"
                stroke="currentColor"
                strokeWidth="1"
                opacity="0.45"
            />
            {/* 下一页（强调） */}
            <rect
                x="9.2"
                y="3.1"
                width="4.8"
                height="8.8"
                rx="1.2"
                stroke="currentColor"
                strokeWidth="1.2"
            />
            {/* 跨页箭头 */}
            <path
                // 顶点必须落在两页之间那道空隙的正中（5.8..9.2 的中心 = 7.5），
                // 否则 200% 缩放下能看出它偏左半像素。
                d="M6.55 6.2L8.45 7.5L6.55 8.8"
                stroke="currentColor"
                strokeWidth="1.2"
                strokeLinecap="round"
                strokeLinejoin="round"
            />
        </svg>
    );
}

/** 按模式取图标。两处（按钮 / 菜单项）必须同源，否则会出现"按钮是 A、菜单写着 B"。 */
function iconFor(mode: AutoScrollMode) {
    return mode === "page" ? <AutoScrollPageIcon /> : <AutoScrollContinuousIcon />;
}

export function AutoScrollButton({
    enabled,
    mode,
    onToggle,
    onSelectMode,
}: {
    /** 自动滚屏是否开启（按钮的实心/强调态）。 */
    enabled: boolean;
    /** 当前模式（决定图标与 tooltip）。 */
    mode: AutoScrollMode;
    /** 左键：开关。 */
    onToggle: () => void;
    /** 右键菜单选中某个模式。 */
    onSelectMode: (mode: AutoScrollMode) => void;
}) {
    const { tf } = useI18n();
    const [menuOpen, setMenuOpen] = useState(false);
    const anchorRef = useRef<HTMLDivElement | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);

    return (
        // 锚点外壳：菜单贴在这个盒子下方展开（与参数编辑器的工具菜单同一种弹出面）。
        <Box ref={anchorRef} data-hs-context-menu>
            <AppIconButton
                data-toolbar-control="autoScroll"
                active={enabled}
                // 激活时用主题强调色（与相邻开关同款；不带 color 时 Radix 回落强调色）
                emphasis="accent"
                // tooltip 同时是 aria-label，格式固定为「功能名：模式名」（"自动滚屏：翻页式"）。
                // 它必须自带这两件事 —— 只写模式名的话，读屏用户听到的是一枚无名按钮；
                // 但也不该更长：悬停气泡是一句**标签**，不是说明书。"右键选模式"的说明
                // 写在用户手册里，不塞进气泡。
                tooltip={tf(`auto_scroll_tooltip_${mode}`)}
                tabIndex={-1}
                // 右下角小三角：提示"右键还有模式可选"（与参数编辑器的工具族按钮同一个记号）。
                menuCaret
                onClick={onToggle}
                onContextMenu={(e) => {
                    e.preventDefault();
                    setMenuOpen(true);
                }}
                icon={iconFor(mode)}
            />
            <AppAnchoredMenu
                open={menuOpen}
                anchorRef={anchorRef}
                menuRef={menuRef}
                ariaLabel={tf("auto_scroll")}
                onClose={() => setMenuOpen(false)}
                items={AUTO_SCROLL_MODES.map((value) => ({
                    key: `auto-scroll-mode-${value}`,
                    label: tf(`auto_scroll_mode_${value}`),
                    icon: iconFor(value),
                    checked: mode === value,
                    onSelect: () => onSelectMode(value),
                }))}
            />
        </Box>
    );
}
