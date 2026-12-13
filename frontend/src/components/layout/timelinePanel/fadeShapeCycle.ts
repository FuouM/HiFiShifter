/**
 * Pure fade-shape cycling: the next preset after the shape the canvas currently draws,
 * with that preset's default curvature. No React.
 */

import { defaultFadeDirFor, FADE_PRESETS } from "../timeline/reaperFade";
import { hostFadeDisplayShape } from "../timeline/hostFadeDisplay";
import type { HostFadeMetadata } from "../../../types/api";

/** Clip fields the cycle reads. */
export interface FadeCycleClip {
    hostFades?: HostFadeMetadata;
    fadeInShape?: number;
    fadeOutShape?: number;
}

export type FadeCyclePatch =
    { fadeInShape: number; fadeInDir: number } | { fadeOutShape: number; fadeOutDir: number };

/** Patch that moves one side of `clip` to the next fade preset and resets its curvature. */
export function cycledFadePatch(clip: FadeCycleClip, side: "in" | "out"): FadeCyclePatch {
    // 【为什么不能直接用 `clip.fadeInShape`】宿主是 7.81+ 时那个字段是
    // `C_FADE*SHAPE` 的**派生**读数：非预设曲线上它可能是 -1（多对一，
    // 见 `fade_axes.rs`），照着循环会从"线性"重新开始而不是从相邻预设。
    // `hostFadeDisplayShape` 是"画布实际画的那一族"的唯一判定，
    // 与浮标、右键菜单用的是同一个。
    const currentShape = hostFadeDisplayShape(
        clip.hostFades,
        side === "out",
        Number(side === "in" ? clip.fadeInShape : clip.fadeOutShape) || 0,
    );
    const index = FADE_PRESETS.findIndex((preset) => preset.shape === currentShape);
    const nextPreset = FADE_PRESETS[(index + 1 + FADE_PRESETS.length) % FADE_PRESETS.length];
    const nextDir = defaultFadeDirFor(nextPreset.shape, side === "out");
    return side === "in"
        ? { fadeInShape: nextPreset.shape, fadeInDir: nextDir }
        : { fadeOutShape: nextPreset.shape, fadeOutDir: nextDir };
}
