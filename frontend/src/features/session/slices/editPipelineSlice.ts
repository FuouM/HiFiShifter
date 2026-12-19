// Edit pipeline bookkeeping: params epoch, timeline revision, interaction / gesture locks,
// in-flight request ids and the undo history mirror.
import { type DeferredSnapshot, type GestureKind, beginGestureSession } from "../gestureSession";
import { registerEditPipelineCases } from "./editPipelineCases";
import type { HistoryRecordSummary } from "../../../types/api";
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import { isPluginMode } from "../../../services/hostCapabilities";
import { abortGestureReducer, beginGestureReducer } from "../sessionSlice/gestureReducers";
import { applyHistoryDepths } from "../sessionSlice/history";

export interface EditPipelineState {
    // Monotonic bump token for invalidating parameter curve caches.
    // - Not included in undo/redo snapshots.
    // - Should be bumped on any timeline/undo/redo operation that may affect param rendering.
    paramsEpoch: number;
    /**
     * 上一次看到的时间线载荷里的参数模型版本（缺省 = 旧后端 / 还没收到过）。
     *
     * 用来区分「参数真的变了」与「只是一次与参数无关的时间线刷新」；后者不再
     * 推进 paramsEpoch，参数编辑器因此不会为没变的窗口反复取数。
     */
    lastParamsRevision?: number;

    /**
     * 交互锁计数器：当用户正在进行连续操作（拖动、滑动等）时 > 0。
     * 在锁定期间，连续操作类 thunk 的 fulfilled handler 将跳过 applyTimelineState()，
     * 避免后端返回的过期快照覆盖前端乐观更新导致的闪烁。
     */
    _interactionLockCount: number;
    /** 插件自动刷新只接纳同一交互代次的响应，不能覆盖在途宿主写入。 */
    _pluginTimelineEpoch: number;
    _pluginTimelineFetchEpochs: Record<string, number>;
    _pluginClipEditRequests: Record<string, boolean>;

    /**
     * 最近一次 undo/redo 请求的 requestId。快速连续撤销/重做会产生多个
     * in-flight thunk；fulfilled/rejected 到达时与该字段比对，丢弃过期
     * 响应，防止旧快照以 force 覆盖新状态（与 seekPlayhead 的乱序防护同理）。
     */
    _latestHistoryOpRequestId: string | null;

    /**
     * 撤销栈深度镜像（后端权威：`history_state` 事件 / 撤销·重做响应同步）。
     * 0 = 无可撤销 —— 菜单项置灰、快捷键静默失败都以此为准。
     */
    historyUndoDepth: number;

    /** 重做栈深度镜像。0 = 无可重做。 */
    historyRedoDepth: number;

    /**
     * 历史跳转版本号：每次 undo / redo / 操作记录跳转成功后 +1。
     *
     * 【为什么需要它】MIDI 编辑器此前只订阅 `clip.midiTakeContentHash`，而宿主
     * undo 的载荷是时间线快照 —— 它**不保证**推进 MIDI take 的 hash（尤其宿主 MIDI
     * take 要等下一次清单枚举才更新）。于是“撤销之后画布继续画旧音符，直到用户
     * 再点一下”。版本号是一个**无条件**的重读信号：不看 hash，只看“发生过一次
     * 历史跳转”。
     */
    historyRevision: number;

    /**
     * 「操作记录」条目（后端权威：`history_state` 事件同步）。
     *
     * 下标即历史位置：`records[historyUndoDepth]` 是当前状态；其后的条目是
     * 可重做的部分；`records[0]` 是初始状态行。
     */
    historyRecords: HistoryRecordSummary[];

    /**
     * 最近一次**已落地**的时间线载荷版本号（后端 `TimelineStatePayload.revision`）。
     *
     * 【为什么需要它】后端给每份时间线载荷盖一个单调版本号（见
     * `AppState::timeline_payload`）。前端据此判断「这份快照比我手上那份新吗」，
     * 而不是判断「这份快照是不是我最近一次请求的回包」。旧做法（单槽
     * `_latestEditRequestId`）把**请求身份**当成**状态新旧**，代价是不同动作
     * 互相作废：分割的回包会被随后一个改音量的回包挤掉，用户看到「切了但没切」。
     *
     * `-1` = 还没落地过任何带版本号的载荷（旧后端 / 插件宿主快照），此时
     * 仲裁回落到单槽 requestId 的兼容分支。
     */
    timelineRevision: number;

    /**
     * 手势会话深度（可嵌套）。> 0 时到达的时间线快照**不落地**，只保留最新一份
     * 到 `_deferredSnapshot`，等深度归零时落地一次。见 `features/session/gestureSession.ts`。
     */
    _gestureDepth: number;

    /** 当前手势的种类（诊断用；深度为 0 时为 null）。 */
    _gestureKind: GestureKind | null;

    /** 手势开始时的 `timelineRevision`（诊断用）。 */
    _gestureBaseRevision: number;

    /** 手势期间被推迟的最新一份快照（深度归零时落地一次后清空）。 */
    _deferredSnapshot: DeferredSnapshot | null;

    /**
     * 当前手势会话开启的墙钟时刻（ms）；0 = 没有会话。
     *
     * 【为什么它必须进 store】会话深度只能靠一次**成功执行完**的 reducer 递减。
     * 任何一次抛异常都会把深度永久留在 1，而"永远为 1"= 所有后端快照被无限推迟、
     * 时间轴冻死。有了这个时间戳，下一份载荷到达时就能判定"这个会话已经死了"
     * 并强制收尾（见 `expireStaleGesture`）。
     */
    _gestureOpenedAtMs: number;

    /** 上一次手势会话是被谁中止的（`null` = 正常结束 / 从未中止）。诊断用。 */
    _gestureAbortReason: string | null;

    /**
     * 最近一次**编辑类**请求的 requestId（setClipState / bulk / move 族）。
     * 编辑 thunk 的 fulfilled 会 force-apply 后端全量快照；多选批量等场景
     * 若旧请求的响应迟到（或后端返回中间状态），会覆盖更新的乐观状态、
     * 造成"闪回原状 / 部分 Clip 还原"。pending 记录、fulfilled 比对，
     * 过期响应直接丢弃 —— 最新一次编辑的响应（含此前所有已提交变更）
     * 总是最后一个生效，撤/重做等权威操作不受影响。
     */
    _latestEditRequestId: string | null;
}

const initialEditPipelineState: EditPipelineState = {
    paramsEpoch: 0,
    _interactionLockCount: 0,
    _pluginTimelineEpoch: 0,
    _pluginTimelineFetchEpochs: {},
    _pluginClipEditRequests: {},
    _latestHistoryOpRequestId: null,
    historyUndoDepth: 0,
    historyRedoDepth: 0,
    historyRevision: 0,
    historyRecords: [],
    timelineRevision: -1,
    _gestureDepth: 0,
    _gestureKind: null,
    _gestureBaseRevision: -1,
    _deferredSnapshot: null,
    _gestureOpenedAtMs: 0,
    _gestureAbortReason: null,
    _latestEditRequestId: null,
};

const editPipelineSlice = createSlice({
    name: "editPipeline",
    initialState: initialEditPipelineState,
    reducers: {
        /**
         * 标记连续交互开始（拖动/滑动等）。
         * 在交互期间，连续操作类 thunk 的 fulfilled handler 会跳过 applyTimelineState()。
         */
        beginInteraction(state) {
            state._interactionLockCount = Math.max(0, state._interactionLockCount) + 1;
            if (isPluginMode()) state._pluginTimelineEpoch += 1;
            // 交互锁与手势会话是**同一段生命周期**的两个视角：前者给「哪些回包要
            // 跳过」用（轨道列表、插件纪元等旁路），后者给「快照推迟到何时」用。
            // 一起入账，才不会出现「锁在但会话不在」的半开状态。
            beginGestureSession(state, { kind: "interaction" }, state.timelineRevision);
        },
        /**
         * 开始一次手势会话（任意画布）。参数编辑器用它声明「正在画参数线」，
         * 从而让 `applyTimelineState` 在笔画期间不落地任何后端快照。
         */
        beginGesture: beginGestureReducer,
        /**
         * 显式中止一次手势会话（窗口失焦 / 页面隐藏 / `pointercancel`）。
         *
         * 【为什么需要它】会话深度只能靠一次成功执行完的 reducer 递减。指针事件
         * 丢了（切窗口、被系统打断、触摸被浏览器接管）时，收尾的 reducer 永远不会
         * 被派发，深度就永久停在 1 —— 之后所有后端快照被无限推迟，时间轴冻死。
         * 中止是一条不依赖指针事件的收尾通道。
         */
        abortGesture: abortGestureReducer,
        /**
         * 同步「操作记录」与撤销/重做可用性（`history_state` 后端事件 /
         * 挂载时的 get_history_state）。深度为 0 时对应的菜单项置灰、
         * 快捷键静默失败。
         */
        setHistoryState(
            state,
            action: PayloadAction<{
                undoDepth: number;
                redoDepth: number;
                backend?: "local" | "host";
                records?: HistoryRecordSummary[];
            }>,
        ) {
            applyHistoryDepths(state, action.payload.undoDepth, action.payload.redoDepth);
            const records = action.payload.records;
            if (Array.isArray(records)) {
                // 把顶层 `backend` 盖到每条记录上：`labelOf` 要按**记录来源**决定是否
                // 加 `history_op_` 前缀（宿主字符串原样显示，本地 op key 才查表）。
                const backend = action.payload.backend ?? "local";
                state.historyRecords = records.map((record) => ({
                    ...record,
                    backend: record.backend ?? backend,
                }));
            }
        },
        bumpParamsEpoch(state) {
            state.paramsEpoch = (Number(state.paramsEpoch) || 0) + 1;
        },
    },
    extraReducers: (builder) => registerEditPipelineCases(builder),
});

export const { beginInteraction, beginGesture, abortGesture, setHistoryState, bumpParamsEpoch } =
    editPipelineSlice.actions;

export default editPipelineSlice.reducer;
