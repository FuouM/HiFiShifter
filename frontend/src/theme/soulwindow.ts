/**
 * SoulWindow controller (theme + accent tokens).
 *
 * 【这一层是什么】SoulWindow（FuouM/soulwindow）是作者几个应用共用的 WinForms 风格
 * 设计系统：`--sys-*` / `--sw-*` / `--tl-*` 令牌与 `.win-button`、`.ds-modal-*` 等类名。
 * 本应用的 `--qt-*` 语义令牌在 `index.css` 里桥接到这些令牌（每条都保留旧值作 fallback），
 * 于是全部现有样式（Tailwind 的 `qt-*` 工具类与手写 CSS）自动换上 SoulWindow 的配色。
 *
 * 【谁是主题的主人】迁移期间仍是 `AppThemeProvider`：它决定深浅色与强调色，
 * 并把结果转交给这里的控制器 —— 控制器只负责按 SoulWindow 的规则派生令牌
 * （强调色的 hover / active / 文字对比色、焦点环…）。外观设置里的 Radix 强调色名
 * 通过 `RADIX_ACCENT_HEX` 换成十六进制交给 SoulWindow 的配色工具。
 */
import { createSoulWindow, DEFAULT_THEMES } from "soulwindow/runtime";

import type { RadixAccentColor } from "./themeTypes";

export const sw = createSoulWindow({
    storagePrefix: "hifishifter.sw-",
    metaId: "hifishifter-theme-color-meta",
    themes: DEFAULT_THEMES,
    defaultTheme: "dark",
    density: "compact",
});

/**
 * Radix Themes 各强调色的 step-9（实心底色档）十六进制值，取自
 * `@radix-ui/themes/styles.css` 的浅色定义。SoulWindow 的配色工具按主题族自行调整
 * 亮度与对比度，因此只需要一档中间色。
 */
export const RADIX_ACCENT_HEX: Record<RadixAccentColor, string> = {
    gray: "#8d8d8d",
    gold: "#978365",
    bronze: "#a18072",
    brown: "#ad7f58",
    yellow: "#ffe629",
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

let appliedTheme: string | null = null;
let appliedAccent: string | null = null;

/**
 * 把应用的主题态交给 SoulWindow。幂等：只在值变化时写入（调用方在渲染期调用，
 * 与 `data-theme` 的写入同一时机，见 `AppThemeProvider` 的说明）。
 */
export function syncSoulWindow(mode: "dark" | "light", accent: RadixAccentColor): void {
    if (typeof document === "undefined") return;
    if (appliedTheme !== mode) {
        appliedTheme = mode;
        sw.setTheme(mode);
    }
    const hex = RADIX_ACCENT_HEX[accent] ?? RADIX_ACCENT_HEX.iris;
    if (appliedAccent !== hex) {
        appliedAccent = hex;
        sw.setAccent(hex);
    }
}
