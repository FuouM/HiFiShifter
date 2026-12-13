/**
 * Appearance panel section: accent color swatches.
 */
import { useI18n } from "../../../i18n/I18nProvider";
import { RADIX_ACCENT_COLORS, type RadixAccentColor } from "../../../theme/themeTypes";
import { AppFormSection } from "../../../ui";
import { RADIX_ACCENT_HEX } from "./appearanceOptions";

export function AccentColorSection({
    accentColor,
    onSelectAccent,
}: {
    accentColor: RadixAccentColor;
    onSelectAccent: (color: RadixAccentColor) => void;
}) {
    const { tf } = useI18n();
    return (
        <AppFormSection
            title={tf("appearance_accent")}
            action={
                <span className="hs-type-mono shrink-0 text-qt-text-muted">
                    {accentColor} {RADIX_ACCENT_HEX[accentColor]}
                </span>
            }
        >
            <div className="flex flex-wrap gap-1">
                {RADIX_ACCENT_COLORS.map((c) => {
                    const isSelected = accentColor === c;
                    return (
                        <button
                            key={c}
                            data-tooltip={c}
                            className={
                                "w-6 h-6 rounded-md transition-all duration-100 cursor-pointer relative " +
                                (isSelected
                                    ? "ring-2 ring-offset-1 ring-qt-text"
                                    : "ring-1 ring-transparent hover:ring-white/20")
                            }
                            style={{
                                backgroundColor: RADIX_ACCENT_HEX[c],
                                ["--tw-ring-offset-color" as string]: "var(--qt-panel)",
                            }}
                            onClick={() => onSelectAccent(c)}
                        >
                            {isSelected && (
                                <span className="absolute inset-0 flex items-center justify-center text-white text-qt-micro font-bold drop-shadow-xs">
                                    ✓
                                </span>
                            )}
                        </button>
                    );
                })}
            </div>
        </AppFormSection>
    );
}
