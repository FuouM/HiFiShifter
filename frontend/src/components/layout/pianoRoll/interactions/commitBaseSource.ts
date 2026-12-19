/**
 * Selection-commit helpers: full-resolution base curve fetch for planned edit
 * windows, and upload segments with dyn sentinel frames restored.
 */

import type { ParamName } from "../types";
import { isDynParam, restoreDynSentinels } from "../paramRanges";
import {
    buildPresentBitmap,
    fetchFullResCurve,
    planSelectionEditWindows,
    type FullResWriteSegment,
    type MultiRangeEditPiece,
} from "../selectionEditData";
import type { ParamCurveCommitAuthority } from "../paramBlockCommitPolicy";
import type { FrameSpan } from "../paramSelection";
import type { ParamViewSegment } from "../types";

/**
 * 多段提交前的统一取数：按计划的写入窗口逐窗取**全分辨率**基准曲线，
 * 返回可直接喂给 buildMultiRangeEditPlan 的 `sourceAt`；`withSentinel` 时还返回
 * 逐帧「未画」位图查询 `sentinelAt`（dyn 提交在写回前还原哨兵帧，
 * 见 `paramRanges::restoreDynSentinels`）。
 *
 * 窗口内未被任何选区段覆盖的帧由基准值填充 —— 与旧单段提交路径
 * （selectionDragRange + 全分辨率取数）语义逐帧一致。
 */
export async function fetchCommitBaseSource(input: {
    trackId: string;
    param: ParamName;
    ranges: readonly FrameSpan[];
    frameDelta: number;
    edgeHalfSpanAt: (rangeIndex: number) => number;
    paramView: ParamViewSegment | null;
    withSentinel?: boolean;
}): Promise<{
    sourceAt: (frame: number) => number;
    sentinelAt: (frame: number) => boolean | undefined;
    editedAt: (frame: number) => boolean | undefined;
    authority: ParamCurveCommitAuthority;
}> {
    const windows = planSelectionEditWindows({
        ranges: input.ranges,
        frameDelta: input.frameDelta,
        edgeHalfSpanAt: input.edgeHalfSpanAt,
    });
    const curves = await Promise.all(
        windows.map((window) =>
            fetchFullResCurve({
                trackId: input.trackId,
                param: input.param,
                startFrame: window.startFrame,
                endFrame: window.endFrame,
                paramView: input.paramView,
                withSentinel: input.withSentinel,
                withEdited: true,
                // 提交必须拿到权威 watermark；pv 快路径不携带 revision，
                // 传下去会让带曲线补丁的事务必被后端拒绝。
                forceAuthority: true,
            }),
        ),
    );
    if (curves.length === 0) {
        throw new Error("param block commit requires at least one curve window");
    }
    const authorityRevision = curves[0]?.authorityRevision;
    if (authorityRevision === undefined) {
        throw new Error("param block commit requires expectedCurveRevision");
    }
    for (const curve of curves) {
        if (curve.authorityRevision !== authorityRevision) {
            throw new Error("Conflict: parameter curve changed during read");
        }
    }
    const geometrySignature = curves[0]?.geometrySignature;
    const geometryRevision = curves[0]?.geometryRevision;
    for (const curve of curves) {
        if (
            geometrySignature !== undefined
                ? curve.geometrySignature !== geometrySignature
                : curve.geometryRevision !== geometryRevision
        ) {
            throw new Error("Conflict: parameter geometry changed during read");
        }
    }
    return {
        sourceAt: (frame: number) => {
            for (let i = 0; i < windows.length; i += 1) {
                const window = windows[i];
                if (frame < window.startFrame || frame > window.endFrame) continue;
                return Number(curves[i]?.values[frame - window.startFrame]) || 0;
            }
            return 0;
        },
        sentinelAt: (frame: number) => {
            for (let i = 0; i < windows.length; i += 1) {
                const window = windows[i];
                if (frame < window.startFrame || frame > window.endFrame) continue;
                return curves[i]?.sentinel?.[frame - window.startFrame];
            }
            return undefined;
        },
        editedAt: (frame: number) => {
            for (let i = 0; i < windows.length; i += 1) {
                const window = windows[i];
                if (frame < window.startFrame || frame > window.endFrame) continue;
                return curves[i]?.edited?.[frame - window.startFrame];
            }
            return undefined;
        },
        authority: {
            expectedCurveRevision: authorityRevision,
            ...(geometryRevision === undefined
                ? {}
                : { expectedGeometryRevision: geometryRevision }),
            ...(geometrySignature === undefined
                ? {}
                : { expectedGeometrySignature: geometrySignature }),
        },
    };
}

/**
 * 组装上传片段：dyn 的「读-变换-写回」提交在写回前把「未画」帧还原成哨兵
 * （否则拖拽会把未画帧物化成显式基线，日后基线重分析时响度静默漂移）。
 * 本地 pv/覆盖层仍用未还原的 pieces（显示解析后的基线值，与拖拽预览一致）；
 * 哨兵只影响写回后端的那份。非 dyn 或位图缺失时与原实现逐字节相同。
 */
export function buildUploadSegments(
    param: ParamName,
    pieces: readonly MultiRangeEditPiece[],
    sentinelAt?: (frame: number) => boolean | undefined,
    sourceAt?: (frame: number) => number,
    editedAt?: (frame: number) => boolean | undefined,
): FullResWriteSegment[] {
    return pieces.map((piece) => {
        const present = buildPresentBitmap({
            startFrame: piece.startFrame,
            values: piece.values,
            sourceAt,
            editedAt,
            sentinelAt,
        });
        if (!isDynParam(param) || !sentinelAt) {
            return { startFrame: piece.startFrame, values: piece.values, present };
        }
        const sentinels = new Array<boolean>(piece.endFrame - piece.startFrame + 1);
        for (let f = piece.startFrame; f <= piece.endFrame; f += 1) {
            sentinels[f - piece.startFrame] = sentinelAt(f) === true;
        }
        return {
            startFrame: piece.startFrame,
            values: restoreDynSentinels(piece.values.slice(), sentinels),
            present,
        };
    });
}
