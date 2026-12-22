/**
 * Appearance panel option tables: accent hex swatches, accent -> gray mapping,
 * palette groups, radius labels, mode previews and preview storage keys.
 */

import type { MessageKey } from "../../../i18n/messages";
import type {
    RadixAccentColor,
    RadixGrayColor,
    RadixRadius,
    QtColorToken,
    ThemeModeSetting,
} from "../../../theme/themeTypes";

/* ═══════════════════════════════════════════════════════════
 * 常量与数据
 * ═══════════════════════════════════════════════════════════ */

/** Radix 强调色 hex（用于色块显示） */
export const RADIX_ACCENT_HEX: Record<RadixAccentColor, string> = {
    gray: "#8b8d98",
    gold: "#978365",
    bronze: "#a18072",
    brown: "#ad7f58",
    yellow: "#ffe16a",
    amber: "#ffc53d",
    orange: "#f76b15",
    tomato: "#e54d2e",
    red: "#e5484d",
    ruby: "#e54666",
    crimson: "#e93d82",
    pink: "#d6409f",
    plum: "#ab4aba",
    purple: "#8e4ec6",
    violet: "#6e56cf",
    iris: "#5b5bd6",
    indigo: "#3e63dd",
    blue: "#0090ff",
    cyan: "#00a2c7",
    teal: "#12a594",
    jade: "#29a383",
    green: "#30a46c",
    grass: "#46a758",
    lime: "#bdee63",
    mint: "#86ead4",
    sky: "#7ce2fe",
};

/** 强调色 → 推荐灰阶自动映射 */
const ACCENT_TO_GRAY: Partial<Record<RadixAccentColor, RadixGrayColor>> = {
    crimson: "mauve",
    pink: "mauve",
    plum: "mauve",
    purple: "mauve",
    violet: "mauve",
    iris: "mauve",
    ruby: "mauve",
    indigo: "slate",
    blue: "slate",
    sky: "slate",
    cyan: "slate",
    teal: "sage",
    jade: "sage",
    mint: "sage",
    green: "sage",
    grass: "olive",
    lime: "olive",
    gold: "sand",
    bronze: "sand",
    brown: "sand",
    orange: "sand",
    amber: "sand",
    yellow: "sand",
    tomato: "mauve",
    red: "mauve",
};

export function getAutoGray(accent: RadixAccentColor): RadixGrayColor {
    return ACCENT_TO_GRAY[accent] ?? "auto";
}

/* Tab 类型 */
export type SettingsTab = "theme" | "font";

/** 稳定的空数组引用：避免每次渲染都触发转写索引的重建判定。 */
export const NO_FONT_TEXTS: readonly string[] = [];

export const PALETTE_GROUPS: Array<{ labelKey: string; tokens: QtColorToken[] }> = [
    {
        labelKey: "appearance_color_group_base",
        tokens: ["qt-window", "qt-base", "qt-panel", "qt-surface"],
    },
    { labelKey: "appearance_color_group_text", tokens: ["qt-text", "qt-text-muted"] },
    {
        labelKey: "appearance_color_group_ui",
        tokens: [
            "qt-highlight",
            "qt-playhead",
            "qt-border",
            "qt-clip-bg",
            "qt-clip-border",
            "qt-clip-selected-border",
        ],
    },
];

/**
 * 圆角档位的可见文字。此前磁贴只有图形、标签是 `sr-only` —— 用户看到的是
 * 五个无字磁贴，只能靠猜。键名与 `RadixRadius` 一一对应，错位是编译错误。
 */
export const RADIUS_LABEL_KEYS: Record<RadixRadius, MessageKey> = {
    none: "appearance_radius_none",
    small: "appearance_radius_small",
    medium: "appearance_radius_medium",
    large: "appearance_radius_large",
    full: "appearance_radius_full",
};

/** 主题模式卡片的迷你预览配色：auto = 深浅各半（示意跟随系统）。 */
export const MODE_PREVIEW: Record<
    ThemeModeSetting,
    { bg: string; top: string; bar1: string; bar2: string }
> = {
    auto: {
        bg: "linear-gradient(90deg, #2d2d2d 50%, #f0f0f0 50%)",
        top: "linear-gradient(90deg, #353535 50%, #ffffff 50%)",
        bar1: "rgba(59,130,246,0.4)",
        bar2: "#404040",
    },
    dark: {
        bg: "#2d2d2d",
        top: "#353535",
        bar1: "rgba(59,130,246,0.4)",
        bar2: "#404040",
    },
    light: {
        bg: "#f0f0f0",
        top: "#ffffff",
        bar1: "rgba(91,91,214,0.3)",
        bar2: "#d9d9e0",
    },
};
export const PREVIEW_SETTINGS_KEY = "hifishifter.appearance.preview";
export const PREVIEW_COLORS_KEY = "hifishifter.appearance.preview.colors";
