/**
 * One color token row: form-grid label, color swatch (native picker) and hex text input.
 */

import React from "react";
import { AppField } from "../../../ui";

/* ═══════════════════════════════════════════════════════════
 * 小组件
 * ═══════════════════════════════════════════════════════════ */

/** 单个颜色 token 行：标签列对齐 `AppField` 的表单网格，值区 = 色块 + hex 输入。 */
export const ColorTokenRow: React.FC<{
    label: string;
    color: string;
    onChange: (value: string) => void;
    disableNativePicker?: boolean;
}> = ({ label, color, onChange, disableNativePicker = false }) => {
    const validHex = /^#[0-9a-fA-F]{6}$/.test(color);
    const validHexAlpha = /^#[0-9a-fA-F]{8}$/.test(color);
    const hasPicker = (validHex || validHexAlpha) && !disableNativePicker;
    const previewColor = validHex || validHexAlpha ? color : "#000000";
    return (
        <AppField label={label}>
            <div className="flex items-center justify-end gap-2">
                <label
                    className={`relative shrink-0 ${hasPicker ? "cursor-pointer" : "cursor-default"}`}
                >
                    <div
                        className="w-5 h-5 rounded"
                        style={{
                            backgroundColor: previewColor,
                            boxShadow: "inset 0 0 0 1px rgba(255,255,255,0.1)",
                        }}
                    />
                    {hasPicker && (
                        <input
                            type="color"
                            value={validHex ? color : `#${color.slice(1, 7)}`}
                            onInput={(e) => onChange((e.target as HTMLInputElement).value)}
                            onChange={(e) => onChange(e.target.value)}
                            className="absolute inset-0 opacity-0 cursor-pointer w-full h-full"
                        />
                    )}
                </label>
                <input
                    type="text"
                    value={color}
                    onChange={(e) => onChange(e.target.value)}
                    className="w-[92px] px-2 py-1 text-qt-micro bg-qt-base text-qt-text-muted font-mono text-right rounded border border-qt-border focus:text-qt-text focus:outline-hidden focus:ring-1 focus:ring-qt-highlight/30 transition-all"
                    spellCheck={false}
                />
            </div>
        </AppField>
    );
};
