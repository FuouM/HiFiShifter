/**
 * Appearance panel section: theme mode cards (auto / dark / light) with mini previews.
 */
import { useI18n } from "../../../i18n/I18nProvider";
import type { ThemeModeSetting } from "../../../theme/themeTypes";
import { AppFormSection } from "../../../ui";
import { MODE_PREVIEW } from "./appearanceOptions";

export function ThemeModeSection({
    modeSetting,
    onSelectMode,
}: {
    modeSetting: ThemeModeSetting;
    onSelectMode: (mode: ThemeModeSetting) => void;
}) {
    const { tf } = useI18n();
    return (
        <AppFormSection title={tf("appearance_mode")}>
            <div className="grid grid-cols-3 gap-2">
                {(["auto", "dark", "light"] as const).map((mode) => {
                    const isSelected = modeSetting === mode;
                    const preview = MODE_PREVIEW[mode];
                    return (
                        <button
                            key={mode}
                            className={
                                "flex flex-col items-center gap-2 p-2.5 rounded border transition-colors duration-150 " +
                                "cursor-pointer select-none " +
                                (isSelected
                                    ? "border-qt-highlight bg-qt-highlight/12"
                                    : "border-qt-border bg-qt-base hover:bg-qt-hover")
                            }
                            onClick={() => onSelectMode(mode)}
                        >
                            <div
                                className="w-full h-10 rounded-lg overflow-hidden relative"
                                style={{ backgroundColor: preview.bg }}
                            >
                                <div
                                    className="absolute inset-x-0 top-0 h-3"
                                    style={{ backgroundColor: preview.top }}
                                />
                                <div className="absolute bottom-1 left-1.5 right-1.5 flex gap-0.5">
                                    <div
                                        className="h-1.5 flex-1 rounded-sm"
                                        style={{
                                            backgroundColor: preview.bar1,
                                        }}
                                    />
                                    <div
                                        className="h-1.5 flex-1 rounded-sm"
                                        style={{
                                            backgroundColor: preview.bar2,
                                        }}
                                    />
                                </div>
                            </div>
                            <span
                                className={`text-qt-micro font-medium ${isSelected ? "text-qt-highlight" : "text-qt-text-muted"}`}
                            >
                                {tf(`theme_${mode}`)}
                            </span>
                        </button>
                    );
                })}
            </div>
        </AppFormSection>
    );
}
