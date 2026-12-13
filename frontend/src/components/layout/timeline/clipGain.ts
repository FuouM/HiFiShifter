/**
 * Clip **item-level** gain: the layer edited by the timeline knob and shown in the header label.
 * Rule: always read gain through this function so the item layer is the only answer.
 * Design notes: docs/frontend/components/layout/timeline/clipGain.md
 */
export function clipItemGain(clip: { clip_gain?: number } | null | undefined): number {
    return clampGain(finiteOrUnity(clip?.clip_gain));
}

import { GAIN_PRODUCT_MAX, clampGain, clampTakeGain } from "../../../utils/gainDb";

type GainClipLike = {
    /** Take 级增益（active take 投影）。不是 Clip 增益。 */
    gain?: number;
    /** Item 级增益（REAPER item D_VOL）。 */
    clip_gain?: number;
};

function finiteOrUnity(value: number | undefined): number {
    return typeof value === "number" && Number.isFinite(value) ? value : 1;
}

/**
 * Active take 层增益。**保号**（负值 = 极性反转），0 是静音。
 */
export function clipTakeGain(clip: GainClipLike | null | undefined): number {
    return clampTakeGain(finiteOrUnity(clip?.gain));
}

/**
 * 可听增益（独立 App 施加）：item × take，保号。
 * ARA 里由宿主施加，此函数只用于显示/波形，不参与渲染。
 */
export function clipAudibleGain(clip: GainClipLike | null | undefined): number {
    const product = clipItemGain(clip) * clipTakeGain(clip);
    if (!Number.isFinite(product)) return 1;
    return Math.max(-GAIN_PRODUCT_MAX, Math.min(GAIN_PRODUCT_MAX, product));
}

/** 波形幅度：可听增益的绝对值（几何层要求非负）。 */
export function clipWaveformGain(clip: GainClipLike | null | undefined): number {
    return Math.abs(clipAudibleGain(clip));
}

/** 指定 Take 的波形幅度：|item × take.gain|。 */
export function clipTakeWaveformGain(
    clip: GainClipLike | null | undefined,
    takeGain: number | undefined,
): number {
    const product = clipItemGain(clip) * clampTakeGain(finiteOrUnity(takeGain));
    if (!Number.isFinite(product)) return 1;
    return Math.min(Math.abs(product), GAIN_PRODUCT_MAX);
}
