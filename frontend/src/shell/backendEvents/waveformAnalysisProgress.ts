/**
 * Plain-TS state machine behind the "analysing waveform" status chip: turns
 * backend `waveform_analysis_progress` payloads into status-bus updates
 * (monotonic progress per file, 1.5 s fade-out after `done`, ignored files).
 */

export interface WaveformAnalysisPayload {
    sourcePath?: string;
    progress?: number;
    status?: string;
}

export interface WaveformAnalysisView {
    active: boolean;
    sourcePath: string | null;
    progress: number | null;
}

export interface WaveformAnalysisDeps {
    /** Writes the status chip (normally `appStatusProgressBus.setWaveformAnalysis`). */
    publish: (view: WaveformAnalysisView) => void;
    /** Waveform data for `sourcePath` is ready: retry the mipmap load. */
    refresh: (sourcePath: string) => void;
    /** Display name of a source path. */
    displayName: (sourcePath: string) => string;
    /** Sources the user chose to ignore (missing media). */
    isIgnored: (sourcePath: string) => boolean;
}

const HIDDEN: WaveformAnalysisView = { active: false, sourcePath: null, progress: null };
const DONE_FADE_OUT_MS = 1500;

export interface WaveformAnalysisTracker {
    handle: (payload: WaveformAnalysisPayload) => void;
    dispose: () => void;
}

export function createWaveformAnalysisTracker(deps: WaveformAnalysisDeps): WaveformAnalysisTracker {
    let disposed = false;
    let fadeOutTimer: ReturnType<typeof setTimeout> | null = null;
    // 跟踪当前显示的进度值，用于防止进度回退导致的跳动
    let currentProgress = -1;
    // 跟踪当前正在 computing 的 sourcePath，用于判断是否为同一文件
    let currentComputingPath: string | null = null;

    const clearFadeOut = () => {
        if (fadeOutTimer) {
            clearTimeout(fadeOutTimer);
            fadeOutTimer = null;
        }
    };
    const hide = () => {
        clearFadeOut();
        currentProgress = -1;
        currentComputingPath = null;
        deps.publish(HIDDEN);
    };

    const handle = (payload: WaveformAnalysisPayload) => {
        if (disposed) return;
        const status = payload?.status ?? "";
        const sourcePath = typeof payload?.sourcePath === "string" ? payload.sourcePath : null;
        const p =
            typeof payload?.progress === "number" && Number.isFinite(payload.progress)
                ? Math.max(0, Math.min(1, payload.progress))
                : null;

        // 已被用户忽略的源文件不显示任何波形分析进度；若此前正显示该
        // 文件的进度，立即清除，避免后端仍在收尾时导致状态条停留。
        if (sourcePath && deps.isIgnored(sourcePath)) {
            if (currentComputingPath === sourcePath) hide();
            return;
        }

        if (status === "computing") {
            // 如果已在显示进度且新进度比当前低，忽略（防止并发去重后
            // 残留的事件或不同触发点导致进度回退）
            if (
                currentProgress > 0 &&
                p !== null &&
                p < currentProgress &&
                // 同一文件的进度回退才忽略；不同文件的 0 是正常的
                currentComputingPath === sourcePath
            ) {
                return;
            }

            // 清除之前的淡出定时器
            clearFadeOut();
            currentProgress = p ?? 0;
            currentComputingPath = sourcePath;
            // 与导入建轨共用同一条"取文件名主名"规则
            // （`trackNameForMedia`）—— 此前这里内联重写了一遍，
            // 改一处就会让两处显示分叉。
            const fileName = sourcePath ? deps.displayName(sourcePath) : null;
            deps.publish({ active: true, sourcePath: fileName, progress: p });
        } else if (status === "done" || status === "cached") {
            // 波形数据就绪信号：清除该文件的 mipmap 失败负缓存
            // 并按需重载——打开工程瞬间的抢先请求常早于后端分析
            // 完成，若无此重试，波形要等用户滚动/缩放才出现。
            if (sourcePath) {
                deps.refresh(sourcePath);
            }
            // 完成后延迟 1.5 秒隐藏，让用户有时间看到 100%
            if (status === "done") {
                currentProgress = 1.0;
                currentComputingPath = null;
                deps.publish({ active: true, sourcePath: null, progress: 1.0 });
                fadeOutTimer = setTimeout(() => {
                    if (!disposed) {
                        currentProgress = -1;
                        deps.publish(HIDDEN);
                    }
                }, DONE_FADE_OUT_MS);
            } else if (currentComputingPath === sourcePath) {
                // 缓存命中是终态：如果之前曾进入 computing，立刻结束进度显示。
                hide();
            }
            // cached 状态不显示进度条
        } else if (status === "failed") {
            // 计算失败（例如文件缺失）也是终态：立即清除“正在分析波形”，
            // 避免缺失/被忽略的文件让左下角状态永久停留。
            if (sourcePath === null || currentComputingPath === sourcePath) hide();
        }
    };

    return {
        handle,
        dispose: () => {
            disposed = true;
            clearFadeOut();
        },
    };
}
