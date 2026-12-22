// Background job status: busy flag, status line, errors and job-result dialogs.
import type { ProjectSaveFormat } from "../../../services/api/project";
import { registerJobsCases } from "./jobsCases";
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";

export interface JobsState {
    /**
     * 在途的导入任务数（>0 = 正在导入）。
     *
     * 只用于状态栏的**延迟**等待提示：导入变快之后绝大多数情况都不会亮起，
     * 它存在的意义是慢盘 / 网络盘 / 超大文件时不至于让界面看起来毫无反应。
     * 因此这里只记"有没有"，不记进度 —— 导入本身没有可汇报的粒度。
     */
    importInFlight: number;

    busy: boolean;
    status: string;
    /**
     * 状态行的**补充说明**（后端原文），渲染为状态文字的 ToolTip。
     *
     * 【为什么需要它】"音频块编辑被拒绝"这句话本身零信息：到底是宿主还没追上、
     * 是宿主拒绝了某个字段，还是校验失败？用户报障时只能截一句无信息的话，
     * 开发者只能靠日志猜。原文放进 ToolTip 之后，截图本身就能定位。
     * 只在下一条状态覆盖 `status` 时一起清掉，避免旧原因挂在新的状态上。
     */
    statusDetail: string | null;
    error?: string;
    lastResult?: unknown;
    vocalShifterSkippedFilesDialog: string[] | null;
    reaperSkippedFilesDialog: string[] | null;

    /**
     * 保存/另存为目标位置已存在版本不一致的工程文件时，弹出的覆盖确认对话框。
     * 为 null 表示没有待确认的覆盖。
     */
    saveVersionConflictDialog: {
        path: string;
        format: ProjectSaveFormat;
        existingVersion: number;
        currentVersion: number;
        existingIsNewer: boolean;
    } | null;
}

const initialJobsState: JobsState = {
    importInFlight: 0,

    busy: false,
    status: "Ready",
    statusDetail: null,
    vocalShifterSkippedFilesDialog: null,
    reaperSkippedFilesDialog: null,
    saveVersionConflictDialog: null,
};

const jobsSlice = createSlice({
    name: "jobs",
    initialState: initialJobsState,
    reducers: {
        /**
         * 等太久（60 s）：升级成错误条。
         *
         * 【为什么不删记录、不删占位】宿主的 Item 是既成事实，插件没有资格替它撤回；
         * 能做的只有把「音频没来」这件事说出来，让用户去宿主里重做一次编辑或撤销。
         */
        importStalled(state, _action: PayloadAction<{ item?: string }>) {
            state.error = "import_audio_stalled";
        },
        /** 复制/剪切失败（系统剪贴板被占用等）时在状态栏给出可见反馈。 */
        setClipboardOperationFailed(state, action: PayloadAction<{ op: "copy" | "cut" }>) {
            state.status =
                action.payload.op === "cut" ? "Clipboard cut failed" : "Clipboard copy failed";
        },
        closeVocalShifterSkippedFilesDialog(state) {
            state.vocalShifterSkippedFilesDialog = null;
        },
        closeReaperSkippedFilesDialog(state) {
            state.reaperSkippedFilesDialog = null;
        },
        closeSaveVersionConflictDialog(state) {
            state.saveVersionConflictDialog = null;
        },
    },
    extraReducers: (builder) => registerJobsCases(builder),
});

export const {
    importStalled,
    setClipboardOperationFailed,
    closeVocalShifterSkippedFilesDialog,
    closeReaperSkippedFilesDialog,
    closeSaveVersionConflictDialog,
} = jobsSlice.actions;

export default jobsSlice.reducer;
