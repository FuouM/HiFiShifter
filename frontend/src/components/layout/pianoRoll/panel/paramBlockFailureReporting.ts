/**
 * The single call-site entry for reporting parameter-block failures.
 * Write-layer failures log diagnostics only; local rejections raise a warning.
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/paramBlockFailureReporting.md
 */
import { publishParamBlockFeedback } from "../paramBlockFeedback";
import { reportParamBlockDiagnostic } from "../paramBlockDiagnostics";
import { classifyParamBlockFailure, paramBlockFailureFeedback } from "../paramBlockCommitError";

type Gesture = Parameters<typeof reportParamBlockDiagnostic>[0]["gesture"];

/**
 * 写入失败：**只**写结构化诊断。
 *
 * 用户可见的反馈由写入层负责（它掌握分类结果）。这里保留诊断，是因为调用点
 * 知道「哪一次用户操作」触发了它，而写入层只知道「哪个根」。
 */
export function reportParamBlockWriteFailure(args: {
    readonly error: unknown;
    readonly gesture: Gesture;
    readonly rootTrackId: string | null;
    readonly blockId?: string | null;
    readonly frame?: number | null;
}): void {
    const failure = classifyParamBlockFailure(args.error);
    const feedback = paramBlockFailureFeedback(failure);
    reportParamBlockDiagnostic({
        code: feedback === "silent" ? "write_cancelled" : failure.code,
        gesture: args.gesture,
        rootTrackId: args.rootTrackId,
        blockId: args.blockId ?? null,
        frame: args.frame ?? null,
        ...(failure.detail === undefined ? {} : { detail: failure.detail }),
    });
}

/**
 * 本地拒绝：没有发起任何写入的失败。
 *
 * 文案与写入层共用同一张表（`status_param_block_edit_rejected`），所以这里
 * **不新增** i18n key，也不会与写入层的消息长得不一样。
 */
export function reportParamBlockLocalRejection(args: {
    readonly code: string;
    readonly detail?: string;
    readonly gesture: Gesture;
    readonly rootTrackId: string | null;
    readonly blockId?: string | null;
    readonly frame?: number | null;
    readonly tf: (key: string) => string;
}): void {
    reportParamBlockDiagnostic({
        code: args.code,
        gesture: args.gesture,
        rootTrackId: args.rootTrackId,
        blockId: args.blockId ?? null,
        frame: args.frame ?? null,
        ...(args.detail === undefined ? {} : { detail: args.detail }),
    });
    publishParamBlockFeedback({
        text: args.tf("status_param_block_edit_rejected"),
        tone: "warning",
        tooltip: args.detail ?? args.code,
        holdMs: 6_000,
    });
}
