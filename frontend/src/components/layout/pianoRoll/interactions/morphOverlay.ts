/**
 * Amplitude-morph control lines: one overlay per selection range, and the dense
 * IDW-interpolated values an overlay produces for its range.
 */

import type { ParamMorphOverlay, ParamName, ParamViewSegment } from "../types";
import type { ParamSelection } from "../paramSelection";
import { computeDynGeometricMean } from "../selectionTransforms";
import { isDynParam } from "../paramRanges";
import { selectionIndexRange } from "../kernel/dragArithmetic";

/**
 * 由当前选区构建形变控制线：**每段一条**（每段各自计算基准线与四个控制点），
 * 断层不参与形变。无有效段时返回 null（null 而非空数组，调用方以
 * `!morphOverlayRef.current` 判断"尚未构建"）。
 */
export function buildMorphOverlays(
    sel: ParamSelection | null,
    pv: ParamViewSegment | null,
    editParam: ParamName,
): ParamMorphOverlay[] | null {
    if (!sel || sel.length === 0 || !pv || pv.edit.length === 0) return null;

    const stride = Math.max(1, pv.stride);
    const overlays: ParamMorphOverlay[] = [];

    for (const range of sel) {
        if (!Number.isFinite(range.startFrame) || !Number.isFinite(range.frameCount)) continue;
        // 零长选区（单击留下）没有可形变的区间，与旧实现跳过 `bBeat <= aBeat` 一致。
        if (range.frameCount <= 0) continue;

        // 选区帧区间 → 采样下标：抽到 `kernel/dragArithmetic`（纯函数，有单测）。
        // 这段算术在 hook 里原有 3 份副本，任一处漂移都会让拉伸预览与提交错位。
        const selRange = selectionIndexRange({
            startFrame: range.startFrame,
            frameCount: range.frameCount,
            paramView: pv,
        });
        if (selRange === null) continue;
        const { startIdx: selStartIdx, endIdx: selEndIdx } = selRange;
        const baselineValues = pv.edit.slice(selStartIdx, selEndIdx + 1);
        if (baselineValues.length === 0) continue;

        const valid =
            editParam === "pitch" ? baselineValues.filter((v) => Number(v) !== 0) : baselineValues;
        // dyn：控制线的 pivot 用**几何均值**（倍率域的中心趋势），应用时
        // 按"控制值 / pivot"的比值缩放基线 —— 算术均值会把静音帧抬离 0。
        const meanValue = isDynParam(editParam)
            ? computeDynGeometricMean(baselineValues)
            : valid.length > 0
              ? valid.reduce((sum, v) => sum + (Number(v) || 0), 0) / valid.length
              : 0;

        const selectionStartFrame = pv.startFrame + selStartIdx * stride;
        const selectionEndFrame = pv.startFrame + selEndIdx * stride;
        const span = Math.max(0, selectionEndFrame - selectionStartFrame);
        const p1 = Math.round(selectionStartFrame + span / 3);
        const p2 = Math.round(selectionStartFrame + (span * 2) / 3);

        overlays.push({
            selectionStartFrame,
            selectionEndFrame,
            meanValue,
            baselineValues,
            points: [
                { kind: "left", frame: selectionStartFrame, value: meanValue },
                { kind: "mid1", frame: p1, value: meanValue },
                { kind: "mid2", frame: p2, value: meanValue },
                { kind: "right", frame: selectionEndFrame, value: meanValue },
            ],
        });
    }
    return overlays.length > 0 ? overlays : null;
}

export function buildMorphDenseValues(
    overlay: ParamMorphOverlay,
    stride: number,
    editParam: ParamName,
    baselineAt?: (frame: number) => number,
) {
    const step = Math.max(1, stride);
    const startFrame = overlay.selectionStartFrame;
    const endFrame = overlay.selectionEndFrame;
    const len = Math.max(1, Math.floor((endFrame - startFrame) / step) + 1);
    const dense = new Array<number>(len);
    const ordered = overlay.points.slice().sort((a, b) => a.frame - b.frame);

    // 使用反距离加权（IDW, p=2）插值：四个控制点对选区内每个参数点均有
    // 基于 X 轴距离的加权影响，越近权重越大，所有点都有贡献。
    const curveValueAt = (frame: number): number => {
        let totalWeight = 0;
        let weightedValue = 0;
        for (const p of ordered) {
            const dist = Math.max(1, Math.abs(frame - p.frame));
            const w = 1 / (dist * dist); // inverse square distance
            totalWeight += w;
            weightedValue += w * p.value;
        }
        return totalWeight > 1e-12 ? weightedValue / totalWeight : overlay.meanValue;
    };

    for (let i = 0; i < len; i += 1) {
        const frame = startFrame + i * step;
        const base =
            baselineAt !== undefined ? baselineAt(frame) : Number(overlay.baselineValues[i] ?? 0);
        if (editParam === "pitch" && base === 0) {
            dense[i] = 0;
            continue;
        }
        // dyn：乘性应用（base × 控制比值）—— 静音帧（base = 0）保持 0；
        // 控制线在 pivot（几何均值）处 = 不改变。pivot 无效时退恒等。
        if (isDynParam(editParam)) {
            dense[i] =
                overlay.meanValue > 0 ? base * (curveValueAt(frame) / overlay.meanValue) : base;
            continue;
        }
        const delta = curveValueAt(frame) - overlay.meanValue;
        dense[i] = base + delta;
    }
    return { startFrame, endFrame, dense };
}
