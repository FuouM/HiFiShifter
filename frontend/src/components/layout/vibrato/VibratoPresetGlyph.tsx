/**
 * Waveform thumbnail of a vibrato preset (SVG polyline, scaled to the preset's own peak).
 * Design notes: docs/frontend/components/layout/vibrato/VibratoPresetGlyph.md
 */

import { useMemo } from "react";

import { glyphPath } from "./vibratoDialogLogic";
import type { VibratoPreset } from "../../../features/vibrato/vibratoTypes";

export interface VibratoPresetGlyphProps {
    preset: VibratoPreset;
    /** 视口宽高（CSS 像素）。 */
    width?: number;
    height?: number;
    className?: string;
}

export function VibratoPresetGlyph({
    preset,
    width = 40,
    height = 14,
    className,
}: VibratoPresetGlyphProps) {
    const path = useMemo(() => glyphPath(preset, width, height), [preset, width, height]);
    // 线宽随深度微调：30 分附近的常用预设落在 1.2 上下。
    const strokeWidth = Math.min(1.6, Math.max(1, preset.depthCents / 40));

    return (
        <svg
            width={width}
            height={height}
            viewBox={`0 0 ${width} ${height}`}
            className={className}
            aria-hidden
            // 收缩不下沉：缩略图是行内装饰，flex 行里保持基线稳定。
            style={{ flexShrink: 0, display: "block" }}
        >
            <polyline
                points={path}
                fill="none"
                stroke="currentColor"
                strokeWidth={strokeWidth}
                strokeLinecap="round"
                strokeLinejoin="round"
            />
        </svg>
    );
}
