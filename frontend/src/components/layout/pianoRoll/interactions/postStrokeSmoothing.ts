/**
 * Post-stroke auto smoothing for freehand drawing: Gaussian smoothing of the
 * drawn frame range, written back only on frames the user actually edited.
 */

import type { ParamFramesPayload } from "../../../../types/api";
import { paramsApi } from "../../../../services/api";
import { clamp } from "../../timeline";
import type { ParamName, ParamViewSegment, StrokeMode, StrokePoint } from "../types";
import {
    drawSmoothSigmaMsFromStrength,
    editablePitchValue,
    smoothCurveGaussian,
} from "../paramSmoothing";
import { frontendLog } from "../../../../services/frontendLog";

/** Hook state the smoothing pass reads; read at call time. */
export interface PostStrokeSmoothingContext {
    readonly rootTrackId: string | null;
    readonly edgeSmoothnessPercent: number | undefined;
    readonly editParam: ParamName;
    readonly paramViewRef: { readonly current: ParamViewSegment | null };
    readonly setParamView: (next: ParamViewSegment | null) => void;
    readonly bumpRefreshToken: () => void;
}

/**
 * 手绘结束后的自动平滑：单次高斯核（σ = 强度% × 40ms，毫秒定标）。
 * 只作用于绘制范围本身（旧实现会外溢 1% 并把绘制曲线整体替换为
 * 101 帧窗 ×3 遍的 box 均值 —— 手势细节被抹平）；trend 延拓消除端点
 * 内拉；pitch=0 哨兵帧不参与也不被改写；长未浊缺口不跨段桥接。
 */
export async function applyPostStrokeSmoothing(
    points: StrokePoint[],
    mode: StrokeMode,
    ctx: PostStrokeSmoothingContext,
): Promise<void> {
    const {
        rootTrackId,
        edgeSmoothnessPercent,
        editParam,
        paramViewRef,
        setParamView,
        bumpRefreshToken,
    } = ctx;
    if (mode !== "draw") return;
    const trackId = rootTrackId;
    if (!trackId || points.length === 0) return;

    const strengthPercent = clamp(Number(edgeSmoothnessPercent) || 0, 0, 100);
    const sigmaMs = drawSmoothSigmaMsFromStrength(strengthPercent);
    if (!(sigmaMs > 0)) return;

    let minF = Number.POSITIVE_INFINITY;
    let maxF = 0;
    for (const p of points) {
        const f = Math.max(0, Math.floor(Number(p.frame) || 0));
        minF = Math.min(minF, f);
        maxF = Math.max(maxF, f);
    }
    if (!Number.isFinite(minF) || maxF < minF) return;

    const smoothCount = maxF - minF + 1;
    let payload: ParamFramesPayload;
    try {
        const res = await paramsApi.getParamFrames(trackId, editParam, minF, smoothCount, 1);
        if (!res?.ok) return;
        payload = res as ParamFramesPayload;
    } catch (err) {
        // 与下方 setParamFrames 同一兜底：绘制后的自动平滑是增强步骤，
        // 读帧的 IPC 失败同样只跳过平滑，不产生 unhandledrejection
        // （主提交 commitStroke 已自兜底）。
        frontendLog("error", "[applyPostStrokeSmoothing] failed:", err);
        return;
    }
    const vals = (payload.edit ?? []).map((v) => Number(v) || 0);
    if (vals.length === 0) return;
    const fpMs = Number(payload.frame_period_ms) || 5;

    const smoothed = smoothCurveGaussian(vals, {
        sigmaMs,
        framePeriodMs: fpMs,
        valueFilter: editParam === "pitch" ? editablePitchValue : undefined,
    });
    // 【只写回"原本就是用户编辑"的帧】`edit` 数组在未编辑帧上等于基线
    // （`display()` 用 `pitch_orig` 播种），整段写回会把整条基线烘成显式
    // 编辑 —— 之后分析更新不再生效、几何变化也会把这段"编辑"搬走。
    const editedMask = payload.edited ?? [];
    const present = smoothed.map((_, index) => editedMask[index] === true);
    if (!present.some(Boolean)) return;

    try {
        await paramsApi.setParamFrames(trackId, editParam, minF, smoothed, false, present);
    } catch (err) {
        // 绘制后的自动平滑是增强步骤：失败只跳过平滑与视图同步，
        // 不产生 unhandledrejection（主提交 commitStroke 已自兜底）。
        frontendLog("error", "[applyPostStrokeSmoothing] failed:", err);
        return;
    }

    const pvNow = paramViewRef.current;
    if (pvNow) {
        const nextEdit = pvNow.edit.slice();
        const stride = Math.max(1, pvNow.stride);
        for (let i = 0; i < smoothed.length; i += 1) {
            const frame = minF + i;
            const idx = Math.round((frame - pvNow.startFrame) / stride);
            if (idx >= 0 && idx < nextEdit.length) {
                nextEdit[idx] = smoothed[i];
            }
        }
        setParamView({ ...pvNow, edit: nextEdit });
    }
    bumpRefreshToken();
}
