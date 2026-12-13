/**
 * Appearance panel section: corner radius tiles (exaggerated sample radii, see below).
 */
import { useI18n } from "../../../i18n/I18nProvider";
import { RADIX_RADIUS_OPTIONS, type RadixRadius } from "../../../theme/themeTypes";
import { AppFormSection } from "../../../ui";
import { RADIUS_LABEL_KEYS } from "./appearanceOptions";

export function RadiusSection({
    radius,
    onSelectRadius,
}: {
    radius: RadixRadius;
    onSelectRadius: (radius: RadixRadius) => void;
}) {
    const { t, tf } = useI18n();
    return (
        <AppFormSection title={tf("appearance_radius")}>
            <div className="flex gap-1.5">
                {RADIX_RADIUS_OPTIONS.map((r) => {
                    const isSelected = radius === r;
                    /*
                     * 磁贴里的样本圆角是**示意**值，刻意不是真实像素：
                     * 真实档位（small 3 / medium 4 / large 6px）在
                     * 28×20 的方块上看不出差别，五个选项就会变成"五个
                     * 一样的方块"。这里按比例夸张到 0/3/6/10/9999，让
                     * "更圆"这件事可见；实际生效的圆角由 `--qt-radius-*`
                     * 从同一档位推导（见 src/index.css）。
                     */
                    const px: Record<string, string> = {
                        none: "0",
                        small: "3px",
                        medium: "6px",
                        large: "10px",
                        full: "9999px",
                    };
                    return (
                        <button
                            key={r}
                            className={
                                "flex flex-1 flex-col items-center gap-1 py-2 rounded " +
                                "transition-colors duration-100 cursor-pointer select-none " +
                                (isSelected ? "bg-qt-highlight/12" : "bg-qt-base hover:bg-qt-hover")
                            }
                            onClick={() => onSelectRadius(r)}
                        >
                            <div
                                className="w-7 h-5 border-2 transition-colors duration-100"
                                style={{
                                    borderRadius: px[r],
                                    borderColor: isSelected
                                        ? "var(--qt-highlight)"
                                        : "var(--qt-text-muted)",
                                    opacity: isSelected ? 0.8 : 0.25,
                                }}
                            />
                            <span
                                className={
                                    isSelected
                                        ? "text-qt-micro text-qt-highlight"
                                        : "text-qt-micro text-qt-text-muted"
                                }
                            >
                                {t(RADIUS_LABEL_KEYS[r])}
                            </span>
                        </button>
                    );
                })}
            </div>
        </AppFormSection>
    );
}
