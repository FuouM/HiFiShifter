// Root reducer: the combined slice reducers, the session coordinator and the cross-window
// snapshot action. `store.ts` builds the store from `appReducer`; tests build stores from it too.
import { combineReducers } from "@reduxjs/toolkit";
import jobsReducer from "../features/session/slices/jobsSlice";
import presetsReducer from "../features/session/slices/presetsSlice";
import timelinePrefsReducer from "../features/session/slices/timelinePrefsSlice";
import paramEditorPrefsReducer from "../features/session/slices/paramEditorPrefsSlice";
import appPrefsReducer from "../features/session/slices/appPrefsSlice";
import selectionReducer from "../features/session/slices/selectionSlice";
import transportReducer from "../features/session/slices/transportSlice";
import documentReducer from "../features/session/slices/documentSlice";
import editPipelineReducer from "../features/session/slices/editPipelineSlice";
import { coordinateSession } from "../features/session/coordinator";
import dockReducer from "../features/dock/dockSlice";
import fileBrowserReducer from "../features/fileBrowser/fileBrowserSlice";
import keybindingsReducer from "../features/keybindings/keybindingsSlice";
import notebookReducer from "../features/notebook/notebookSlice";
import recordingReducer from "../features/recording/recordingSlice";
import interactionReducer from "../features/session/interactionSlice";
import { BRIDGE_SNAPSHOT_ACTION } from "../features/dock/detachBridge";

const rootReducer = combineReducers({
    // 工程会话：跨切片的事务（撤销/重做、时间线快照等）由 coordinator 统一处理。
    document: documentReducer,
    selection: selectionReducer,
    transport: transportReducer,
    editPipeline: editPipelineReducer,
    jobs: jobsReducer,
    presets: presetsReducer,
    timelinePrefs: timelinePrefsReducer,
    paramEditorPrefs: paramEditorPrefsReducer,
    appPrefs: appPrefsReducer,
    // 停靠布局独立成切片：它不参与工程会话（不写工程文件、不进工程撤销），
    // 放进会话切片只会让它跟着 `persistUiSettings` 的大 payload 一起流动，
    // 还会与工程切换耦合。
    dock: dockReducer,
    fileBrowser: fileBrowserReducer,
    keybindings: keybindingsReducer,
    notebook: notebookReducer,
    recording: recordingReducer,
    // 跨窗口瞬态交互状态（手势快照 / 提交闸门 / 选区 / 加载 / 活动编辑窗口）。
    // 它是 detachBridge 动作复制的一部分，不是独立 IPC 协议。
    interaction: interactionReducer,
});

type RootState = ReturnType<typeof rootReducer>;

/**
 * 根 reducer：额外接受"应用跨窗口快照"这一个动作。
 *
 * 【为什么需要】独立窗口启动时要把主窗口的状态整份搬过来（见 `detachBridge`）。
 * 逐切片 replay 动作既慢又不完整；一次整体替换最简单，也最不容易出错 —— 快照就是
 * 权威状态本身，不存在"合并"语义。
 *
 * 【为什么按切片合并而不是整体替换】快照来自主窗口（可能因重载与卫星存在版本
 * 偏差）：整体替换会让缺切片的快照把本窗口对应切片置成 `undefined` 并一路渗到
 * UI。`{ ...state, ...payload }` 对快照里**存在**的切片仍是权威替换，缺的切片
 * 则保留本窗口 reducer 的当前值。
 */
/**
 * 快照切片的最小运行时校验：只接受「对象形态」的已知切片。
 *
 * 【为什么只做这么少】快照来自另一个窗口的 JSON，可能存在版本偏差（主窗口
 * 重载后旧卫星仍在线）。旧实现 `{ ...state, ...payload } as RootState` 把任何
 * 畸形载荷（null / 数组 / 未知结构）原样并入，错误以"某个面板渲染炸掉"的形态
 * 深处爆发。逐字段深校验又不现实（session 切片巨大）。折中：逐切片检查"是纯
 * 对象"，不认识的**键**不并入 —— 版本偏差降级为"新字段本窗口暂时没有"，
 * 与缺切片同一语义。
 */
function mergeSnapshot(state: RootState | undefined, payload: object): RootState {
    const merged: Record<string, unknown> = { ...(state as Record<string, unknown>) };
    let accepted = 0;
    for (const [key, slice] of Object.entries(payload)) {
        if (slice !== null && typeof slice === "object" && !Array.isArray(slice)) {
            merged[key] = slice;
            accepted += 1;
        }
    }
    if (accepted === 0) {
        return rootReducer(state, { type: "@@hsBridgeUnusableSnapshot" });
    }
    return merged as RootState;
}

export function appReducer(state: RootState | undefined, action: unknown): RootState {
    if (
        action !== null &&
        typeof action === "object" &&
        (action as { type?: unknown }).type === BRIDGE_SNAPSHOT_ACTION
    ) {
        const payload = (action as { payload?: Partial<RootState> }).payload;
        if (!payload || typeof payload !== "object") {
            return rootReducer(state, { type: "@@hsBridgeEmptySnapshot" });
        }
        return mergeSnapshot(state, payload);
    }
    const typed = action as Parameters<typeof rootReducer>[1];
    // Slice reducers first, then the cross-slice transactions (see `coordinator.ts`).
    return coordinateSession(rootReducer(state, typed), typed);
}
