/**
 * Appearance panel section: detected system fonts with search and a bounded font list.
 */
import type { ChangeEvent } from "react";
import { MagnifyingGlassIcon } from "@radix-ui/react-icons";
import { useI18n } from "../../../i18n/I18nProvider";
import { AppButton, AppFormSection } from "../../../ui";
import { extractFontFamilies, normalizeFontName } from "./systemFonts";
import type { SystemFontsState } from "./useSystemFonts";

export function SystemFontsSection({
    systemFonts,
    availableFonts,
    filteredFonts,
    fontFamily,
    fontSearch,
    onFontSearchChange,
    onPickFont,
}: {
    systemFonts: SystemFontsState;
    availableFonts: string[];
    filteredFonts: string[];
    fontFamily: string;
    fontSearch: string;
    onFontSearchChange: (search: string) => void;
    onPickFont: (font: string) => void;
}) {
    const { tf } = useI18n();
    return (
        <AppFormSection
            title={tf("appearance_font_system")}
            description={
                availableFonts.length > 0
                    ? tf("appearance_font_count").replace("{count}", String(availableFonts.length))
                    : undefined
            }
            action={
                <AppButton size="sm" onClick={() => void systemFonts.detect(true)}>
                    {systemFonts.loading
                        ? tf("appearance_font_detecting")
                        : tf("appearance_font_detect")}
                </AppButton>
            }
        >
            {/* 加载中 */}
            {availableFonts.length === 0 && (
                <div className="flex items-center gap-2 rounded-md border border-dashed border-(--qt-divider) bg-qt-base/35 px-3 py-3 text-qt-xs text-qt-text-muted">
                    {systemFonts.loading ? (
                        <>
                            <span className="animate-spin inline-block w-3 h-3 border-2 border-qt-text-muted/20 border-t-qt-highlight rounded-full" />
                            {tf("appearance_font_detecting")}
                        </>
                    ) : systemFonts.supported ? (
                        tf("appearance_font_detect")
                    ) : (
                        tf("appearance_font_not_supported")
                    )}
                </div>
            )}

            {/* 搜索 + 列表 */}
            {availableFonts.length > 0 && (
                <>
                    <div className="relative">
                        <MagnifyingGlassIcon className="absolute left-2.5 top-1/2 -translate-y-1/2 w-3 h-3 text-qt-text-muted/40" />
                        <input
                            type="text"
                            value={fontSearch}
                            onChange={(e: ChangeEvent<HTMLInputElement>) =>
                                onFontSearchChange(e.target.value)
                            }
                            className="w-full rounded-md border border-(--qt-divider) bg-qt-surface/40 py-2 pl-8 pr-8 text-qt-xs text-qt-text focus:outline-hidden focus:ring-1 focus:ring-qt-highlight/30 transition-all"
                            placeholder={tf("appearance_font_search_placeholder")}
                            spellCheck={false}
                        />
                        {fontSearch && (
                            <button
                                className="absolute right-2 top-1/2 -translate-y-1/2 text-qt-3xs text-qt-text-muted hover:text-qt-text cursor-pointer"
                                onClick={() => onFontSearchChange("")}
                            >
                                ×
                            </button>
                        )}
                    </div>

                    {/*
                     * 【这里的两层滚动是**有意**的】本页是设置页：
                     * 外层是页面滚动（Tab 内容比视口高），内层是字体
                     * 列表的有界滚动（字体可能有几百项，展开会把这
                     * 一页撑到几千像素，把下面的颜色设置挤到很远处）。
                     * 两条滚动条各自都有用，用户不会"滚下去看不到
                     * 东西"。
                     *
                     * 这与对话框里那种"内层滚下去什么也看不到"的嵌套
                     * 不同 —— 那种已按"外层不滚、内层滚"改掉（见
                     * AppDialog 的滚动契约）。这里保留。
                     */}
                    <div className="hs-scroll-gutter max-h-[320px] overflow-y-auto rounded border border-qt-border bg-qt-base p-1 custom-scrollbar">
                        {filteredFonts.length > 0 ? (
                            filteredFonts.map((f) => {
                                const isActive = extractFontFamilies(fontFamily).includes(
                                    normalizeFontName(f),
                                );
                                return (
                                    <button
                                        key={f}
                                        className={
                                            "w-full rounded-md border px-3 py-2 text-left transition-colors duration-100 " +
                                            "cursor-pointer select-none text-qt-xs flex items-center gap-3 " +
                                            (isActive
                                                ? "border-qt-highlight/25 bg-qt-highlight/12 text-qt-highlight"
                                                : "border-transparent text-qt-text hover:border-(--qt-divider) hover:bg-qt-surface/40")
                                        }
                                        onClick={() => onPickFont(f)}
                                    >
                                        <span
                                            className={`shrink-0 w-[150px] truncate ${isActive ? "font-semibold" : ""}`}
                                        >
                                            {f}
                                        </span>
                                        <span
                                            className={`flex-1 truncate ${isActive ? "text-qt-highlight/60" : "text-qt-text-muted/60"}`}
                                            style={{ fontFamily: f }}
                                        >
                                            {/* hs-text-exempt: 字体预览样本必须含中文字形 */}
                                            AaBbCc 你好 123
                                        </span>
                                        {isActive && (
                                            <span className="text-qt-highlight text-qt-micro shrink-0 font-bold">
                                                ✓
                                            </span>
                                        )}
                                    </button>
                                );
                            })
                        ) : (
                            <div className="px-3 py-4 text-qt-micro text-qt-text-muted/40 italic text-center">
                                {tf("appearance_font_no_results")}
                            </div>
                        )}
                    </div>
                </>
            )}
        </AppFormSection>
    );
}
