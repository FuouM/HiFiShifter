/**
 * Export progress hooks for the export audio dialog: the backend progress event
 * subscription and the fixed-tick display interpolation timer.
 */
import { useEffect, type Dispatch, type MutableRefObject, type SetStateAction } from "react";
import { frontendLog } from "../../../services/frontendLog";
import {
    DISPLAY_TICK_MS,
    isSameExportProgress,
    nextDisplayProgress,
    realProgressPercent,
} from "../exportProgressDisplay";
import type { ExportMode } from "./exportTargets";

/** Event-derived export progress shown by the dialog. */
export interface ExportProgressState {
    active: boolean;
    mode: ExportMode | null;
    progress: number | null;
    current: number | null;
    total: number | null;
}

/** Subscribes to `export_audio_progress` while the dialog is open. */
export function useExportProgressEvents({
    open,
    debugExportProgress,
    targetProgressRef,
    setDisplayProgress,
    setExportProgress,
}: {
    open: boolean;
    debugExportProgress: boolean;
    targetProgressRef: MutableRefObject<number | null>;
    setDisplayProgress: Dispatch<SetStateAction<number>>;
    setExportProgress: Dispatch<SetStateAction<ExportProgressState>>;
}) {
    useEffect(() => {
        if (!open) return;
        let disposed = false;
        let unlisten: null | (() => void) = null;

        async function setup() {
            try {
                const mod = await import("../../../services/hostEvents");
                unlisten = await mod.listen(
                    "export_audio_progress",
                    (event: {
                        payload?: {
                            active?: boolean;
                            mode?: "project" | "separated";
                            progress?: number | null;
                            current?: number | null;
                            total?: number | null;
                        };
                    }) => {
                        if (disposed) return;
                        const payload = (event?.payload ?? {}) as {
                            active?: boolean;
                            mode?: "project" | "separated";
                            progress?: number | null;
                            current?: number | null;
                            total?: number | null;
                        };

                        const progressValue =
                            typeof payload.progress === "number" &&
                            Number.isFinite(payload.progress)
                                ? Math.max(0, Math.min(1, payload.progress))
                                : null;

                        // 目标值写 ref（不触发渲染），并把显示值**立即单调推进**：
                        // 即便推进计时器因任何原因停摆，进度条也始终反映真实进度；
                        // 计时器只负责两次事件之间的插值（见 exportProgressDisplay）。
                        const percent = realProgressPercent(progressValue);
                        if (percent !== null) {
                            targetProgressRef.current = percent;
                            setDisplayProgress((prev) => Math.max(prev, percent));
                        }

                        const nextProgress = {
                            active: Boolean(payload.active),
                            mode:
                                payload.mode === "project" || payload.mode === "separated"
                                    ? payload.mode
                                    : null,
                            progress: progressValue,
                            current:
                                typeof payload.current === "number" &&
                                Number.isFinite(payload.current)
                                    ? Math.max(0, Math.floor(payload.current))
                                    : null,
                            total:
                                typeof payload.total === "number" && Number.isFinite(payload.total)
                                    ? Math.max(0, Math.floor(payload.total))
                                    : null,
                        };

                        if (debugExportProgress) {
                            frontendLog("debug", "[export-progress] event", {
                                ...nextProgress,
                                atMs: Math.round(performance.now()),
                            });
                        }

                        // 字段未变时复用旧对象，避免高频事件触发无谓的整框重渲染。
                        setExportProgress((prev) =>
                            isSameExportProgress(prev, nextProgress) ? prev : nextProgress,
                        );
                    },
                );
                /*
                 * `listen` 是异步的：cleanup 可能在它 resolve 之前就跑过（对话框在
                 * 动态 import + 注册期间关闭 / effect 重跑）。那时 `unlisten` 还是
                 * null，cleanup 无从注销，注册会跨开合周期累积泄漏。resolve 后补一次
                 * 检查，已 disposed 就当场注销。
                 */
                if (disposed) {
                    unlisten();
                    unlisten = null;
                }
            } catch {
                // 非 Tauri 环境下忽略。
            }
        }

        void setup();
        return () => {
            disposed = true;
            if (unlisten) unlisten();
        };
        // `debugExportProgress` 是挂载时求值一次的诊断开关（useMemo 依赖为空），
        // 稳定不变；列入依赖只为满足 exhaustive-deps，不会造成重复订阅。
        // The ref and the state setters come from the dialog and are stable too.
    }, [open, debugExportProgress, targetProgressRef, setDisplayProgress, setExportProgress]);
}

/**
 * 显示推进计时器。
 *
 * 【为什么依赖里**没有** `exportProgress.progress`】这是"进度条不更新"的根因所在：
 * 后端节流后约 50ms 一个事件，若进度值在依赖里，每个事件都会重建这个 effect ——
 * 计时器被反复销毁，寿命（≈50ms）永远够不到周期（{@link DISPLAY_TICK_MS}），
 * 回调从不执行，显示值因此冻结。目标值改由 `targetProgressRef` 承载（事件回调写入），
 * 计时器只按固定节拍读取它；依赖里剩下的都是每次导出只变个位数的粗粒度标志。
 *
 * 【清零时机】显示值的归零只由**显式时机**负责（打开对话框 / 开始提交），不再用
 * `!submitting && !active` 隐式清零 —— 那样会在导出刚完成的瞬间把已到 100% 的显示
 * 抹掉，再靠插值爬回去（完成态因此闪烁）。
 */
export function useExportProgressTicker({
    open,
    submitting,
    exportProgress,
    keepProgressVisible,
    awaitingConflictDecision,
    targetProgressRef,
    setDisplayProgress,
}: {
    open: boolean;
    submitting: boolean;
    exportProgress: ExportProgressState;
    keepProgressVisible: boolean;
    awaitingConflictDecision: boolean;
    targetProgressRef: MutableRefObject<number | null>;
    setDisplayProgress: Dispatch<SetStateAction<number>>;
}) {
    useEffect(() => {
        if (!open) return;
        if (!submitting && !exportProgress.active && !keepProgressVisible) return;
        // 冲突确认挂起期间导出暂停，显示也随之冻结。
        if (awaitingConflictDecision && !exportProgress.active) return;

        const timer = window.setInterval(() => {
            setDisplayProgress((prev) =>
                nextDisplayProgress({
                    current: prev,
                    target: targetProgressRef.current,
                    tickMs: DISPLAY_TICK_MS,
                }),
            );
        }, DISPLAY_TICK_MS);

        return () => {
            window.clearInterval(timer);
        };
    }, [
        open,
        submitting,
        exportProgress.active,
        keepProgressVisible,
        awaitingConflictDecision,
        targetProgressRef,
        setDisplayProgress,
    ]);
}
