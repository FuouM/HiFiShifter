/**
 * Appearance panel section: color token editor for one palette group at a time.
 */
import { useI18n } from "../../../i18n/I18nProvider";
import { QT_COLOR_TOKEN_LABELS, type QtColorToken } from "../../../theme/themeTypes";
import { AppButton, AppFormSection, AppSegmentedControl } from "../../../ui";
import { PALETTE_GROUPS } from "./appearanceOptions";
import { ColorTokenRow } from "./ColorTokenRow";

export function PaletteSection({
    hasCustomColors,
    onRequestResetColors,
    activePaletteGroup,
    onPaletteGroupChange,
    getDisplayColor,
    onColorTokenChange,
}: {
    hasCustomColors: boolean;
    onRequestResetColors: () => void;
    activePaletteGroup: string;
    onPaletteGroupChange: (group: string) => void;
    getDisplayColor: (token: QtColorToken) => string;
    onColorTokenChange: (token: QtColorToken, value: string) => void;
}) {
    const { tf } = useI18n();
    return (
        <AppFormSection
            title={tf("appearance_tab_colors")}
            action={
                hasCustomColors ? (
                    <AppButton size="sm" intent="danger" onClick={onRequestResetColors}>
                        {tf("appearance_reset_all_colors")}
                    </AppButton>
                ) : undefined
            }
        >
            <AppSegmentedControl
                size="md"
                fill
                value={activePaletteGroup}
                options={PALETTE_GROUPS.map((group) => ({
                    value: group.labelKey,
                    label: tf(group.labelKey),
                }))}
                onChange={(id) => onPaletteGroupChange(id)}
                ariaLabel={tf("appearance_tab_colors")}
            />

            <div className="flex flex-col gap-1">
                {(
                    PALETTE_GROUPS.find((group) => group.labelKey === activePaletteGroup)?.tokens ??
                    PALETTE_GROUPS[0].tokens
                ).map((token) => (
                    <ColorTokenRow
                        key={token}
                        label={tf(QT_COLOR_TOKEN_LABELS[token])}
                        color={getDisplayColor(token)}
                        onChange={(v) => onColorTokenChange(token, v)}
                    />
                ))}
            </div>
        </AppFormSection>
    );
}
