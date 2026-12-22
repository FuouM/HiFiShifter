/**
 * Appearance panel section: saved custom themes (import / export / select / delete)
 * and the theme name field shown once the draft has custom colors.
 */
import type { RefObject } from "react";
import { AppFileInput } from "../../../ui/FileInput";
import { useI18n } from "../../../i18n/I18nProvider";
import type { CustomTheme } from "../../../theme/themeTypes";
import { AppButton, AppField, AppFormSection } from "../../../ui";

export function SavedThemesSection({
    customThemes,
    activeThemeId,
    fileInputRef,
    onImportTheme,
    onExportTheme,
    onSelectTheme,
    onDeleteTheme,
    hasCustomColors,
    editThemeName,
    onThemeNameChange,
}: {
    customThemes: CustomTheme[];
    activeThemeId: string | null;
    fileInputRef: RefObject<HTMLInputElement | null>;
    onImportTheme: (files: File[]) => void;
    onExportTheme: () => void;
    onSelectTheme: (item: CustomTheme) => void;
    onDeleteTheme: (id: string) => void;
    hasCustomColors: boolean;
    editThemeName: string;
    onThemeNameChange: (name: string) => void;
}) {
    const { tf, tVars } = useI18n();
    return (
        /* ── 已保存主题 ──
            节**常显**：导入/导出在节头动作区，不能随"还没有
            主题"一起消失 —— 否则第一次导入无处可点。 */
        <AppFormSection
            title={tf("appearance_saved_themes")}
            action={
                <div className="flex items-center gap-2">
                    <AppButton size="sm" onClick={() => fileInputRef.current?.click()}>
                        {tf("appearance_import_theme")}
                    </AppButton>
                    <AppFileInput inputRef={fileInputRef} accept=".json" onFiles={onImportTheme} />
                    <AppButton size="sm" onClick={onExportTheme}>
                        {tf("appearance_export_theme")}
                    </AppButton>
                </div>
            }
        >
            {customThemes.length > 0 ? (
                <div className="flex flex-wrap gap-1.5">
                    {customThemes.map((ct) => {
                        const isActive = activeThemeId === ct.id;
                        return (
                            <span
                                key={ct.id}
                                className={
                                    "inline-flex items-center gap-1 px-2 py-1 text-qt-micro rounded " +
                                    "transition-all duration-100 select-none " +
                                    (isActive
                                        ? "bg-qt-highlight/20 text-qt-highlight font-semibold"
                                        : "bg-qt-surface text-qt-text hover:bg-qt-hover")
                                }
                            >
                                {/* 键盘可达性：chip 本体必须是按钮（aria-pressed 表达"当前
                                    主题"），这是应用已保存自定义主题的**唯一**途径；
                                    删除按钮移到兄弟节点，避免按钮嵌套。 */}
                                <button
                                    type="button"
                                    aria-pressed={isActive}
                                    onClick={() => onSelectTheme(ct)}
                                    className="cursor-pointer"
                                >
                                    {ct.name}
                                </button>
                                <button
                                    type="button"
                                    aria-label={tVars("appearance_delete_theme", {
                                        name: ct.name,
                                    })}
                                    className="text-qt-3xs opacity-30 hover:opacity-100 hover:text-qt-danger-text transition-opacity cursor-pointer"
                                    onClick={() => onDeleteTheme(ct.id)}
                                >
                                    ×
                                </button>
                            </span>
                        );
                    })}
                </div>
            ) : (
                <p className="hs-type-caption m-0">{tf("appearance_saved_themes_empty")}</p>
            )}

            {/* ── 主题名称：有自定义颜色才需要命名 ── */}
            {hasCustomColors && (
                <AppField label={tf("appearance_theme_name")}>
                    <input
                        type="text"
                        value={editThemeName}
                        onChange={(e) => onThemeNameChange(e.target.value)}
                        className="w-full rounded border border-qt-border bg-qt-base px-2 py-1.5 text-qt-xs text-qt-text transition-colors focus:outline-hidden focus:ring-1 focus:ring-qt-highlight/30"
                        placeholder={tf("appearance_custom_theme")}
                    />
                </AppField>
            )}
        </AppFormSection>
    );
}
