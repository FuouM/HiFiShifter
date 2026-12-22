/**
 * Appearance panel section: font family text field, restore-default action and preview.
 */
import type { ChangeEvent } from "react";
import { useI18n } from "../../../i18n/I18nProvider";
import { DEFAULT_FONT_FAMILY } from "../../../theme/themeTypes";
import { AppButton, AppFormSection } from "../../../ui";

export function FontFamilySection({
    fontFamily,
    onFontFamilyChange,
    onRestoreDefaultFont,
}: {
    fontFamily: string;
    onFontFamilyChange: (fontFamily: string) => void;
    onRestoreDefaultFont: () => void;
}) {
    const { tf } = useI18n();
    return (
        <AppFormSection
            title={tf("appearance_font")}
            action={
                <>
                    {/* 此前这里有两个按钮（"重置"与"恢复默认字体"），
                        点击行为完全相同（后者多清一次搜索框）——
                        字体区段唯一可复位的状态就是字族，留一个语义
                        准确的按钮即可。 */}
                    <AppButton size="sm" onClick={onRestoreDefaultFont}>
                        {tf("appearance_font_restore_default")}
                    </AppButton>
                </>
            }
        >
            <input
                type="text"
                value={fontFamily}
                onChange={(e: ChangeEvent<HTMLInputElement>) => onFontFamilyChange(e.target.value)}
                className="w-full rounded-md border border-(--qt-divider) bg-qt-surface/40 px-3 py-2 text-qt-xs text-qt-text font-mono focus:outline-hidden focus:ring-1 focus:ring-qt-highlight/30 transition-all"
                placeholder={DEFAULT_FONT_FAMILY}
                spellCheck={false}
            />

            {/* 字体预览 */}
            <div
                className="rounded border border-qt-border bg-qt-base px-3 py-3 text-qt-text"
                style={{ fontFamily }}
            >
                <div className="hs-type-body mb-1.5">
                    The quick brown fox jumps over the lazy dog.
                </div>
                <div className="hs-type-body mb-1.5">
                    {/* hs-text-exempt: 字体预览样本必须含中文字形，否则预览不出中文字体 */}
                    中文字体预览：你好世界 1234567890
                </div>
                <div className="hs-type-caption">ABCDEFG abcdefg !@#$%^&*()</div>
            </div>
        </AppFormSection>
    );
}
