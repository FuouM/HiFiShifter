// Track, clip and parameter selection (plus the pending parameter-selection restore).
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import { registerSelectionCases } from "./selectionCases";
import { isPluginMode } from "../../../services/hostCapabilities";
import type { ParamSelectionSnapshot } from "../sessionSlice/types";

export interface SelectionState {
    selectedTrackId: string | null;
    selectedClipId: string | null;
    /** 多选 clip 的 id 列表（框选 / 主修饰键 + 点击） */
    multiSelectedClipIds: string[];
    /**
     * 多选集合是否来自**用户显式选择**。
     *
     * 【为什么需要它】集合有两种来源，用户意图完全不同：
     * - `true`（框选 / 主修饰键点击 / Shift 范围选择 / 全选）="我要操作这几个"，
     *   拖动其中任一成员时**整组一起移动**是正确行为；
     * - `false`（多文件导入 / 打开工程 / 粘贴 / 分割 / 复制拖拽）=只是"把新产生的
     *   东西设为当前选中"，**不表示**想整组拖动。
     *
     * 时间轴内核据此决定拖拽起手是否收敛选区：不区分来源时，导入后同轨相邻的
     * 多个 clip 都在集合里，用户随手抓一个拖，右邻就跟着走——这正是
     * 「拖一个 clip，右边的 clip 也跟着动」的根因（多选描边仅 2px，看不出来）。
     */
    multiSelectionIntentional: boolean;
    /** 参数编辑器当前是否存在参数线选区（PianoRollPanel selectionUi 同步；
     *  复制/剪切路由依据之一，见 focusRouting.resolveCopyCutRoute） */
    paramSelectionActive: boolean;
    /** 最近被触碰的选区上下文：轨道选中变化（换轨 = 参数编辑器重定向）与
     *  参数线选区变化记 "param"，Clip 选中变化记 "clips"。两者并存时由它
     *  仲裁复制/剪切的归属。 */
    selectionContext: "param" | "clips" | null;

    /**
     * 待参数编辑器消费的选区恢复请求（撤销/重做命中拉伸步骤时登记）。
     * requestId 单调递增，消费方按 id 幂等应用一次即可（无需回写清除）。
     */
    pendingParamSelectionRestore: {
        requestId: number;
        selection: ParamSelectionSnapshot | null;
    } | null;

    /** 选区恢复请求序号（单调递增）。 */
    _paramSelectionRestoreSeq: number;
}

const initialSelectionState: SelectionState = {
    selectedTrackId: "track_main",
    selectedClipId: null,
    multiSelectedClipIds: [],
    multiSelectionIntentional: false,
    paramSelectionActive: false,
    selectionContext: null,
    pendingParamSelectionRestore: null,
    _paramSelectionRestoreSeq: 0,
};

const selectionSlice = createSlice({
    name: "selection",
    initialState: () =>
        isPluginMode()
            ? { ...initialSelectionState, selectedTrackId: null }
            : initialSelectionState,
    reducers: {
        setSelectedClipPreservingTrack(state, action: PayloadAction<string | null>) {
            state.selectedClipId = action.payload;
            state.selectionContext = "clips";
        },
        setMultiSelectedClipIds(state, action: PayloadAction<string[]>) {
            state.multiSelectedClipIds = action.payload;
            // 本 action 是**用户显式选择**的入口（框选 / 修饰键点击 / 范围选择 /
            // 全选 / 取消选择），因此标记为有意图。
            state.multiSelectionIntentional = true;
            state.selectionContext = "clips";
        },
        /**
         * 动作驱动的批量选中（粘贴 / 复制拖拽 / 分割 / 导入等）。
         *
         * 与 `setMultiSelectedClipIds` 的唯一差别是把
         * `multiSelectionIntentional` 置为 `false`：这些动作只是"把新产生的东西
         * 设为当前选中"，用户并未表达"我要整组拖动"，因此内核拖拽起手会收敛选区。
         */
        setMultiSelectedClipIdsFromAction(state, action: PayloadAction<string[]>) {
            state.multiSelectedClipIds = action.payload;
            state.multiSelectionIntentional = false;
            state.selectionContext = "clips";
        },
        /** 参数线选区存在性同步（PianoRollPanel 在 selectionUi 变化时派发），
         *  同时把剪贴板上下文标记为参数侧。拖拽期间的重复派发值不变，
         *  immer 判定无修改直接跳过，不触发重渲染。 */
        setParamSelectionActive(state, action: PayloadAction<boolean>) {
            state.paramSelectionActive = action.payload;
            state.selectionContext = "param";
        },
    },
    extraReducers: (builder) => registerSelectionCases(builder),
});

export const {
    setSelectedClipPreservingTrack,
    setMultiSelectedClipIds,
    setMultiSelectedClipIdsFromAction,
    setParamSelectionActive,
} = selectionSlice.actions;

export default selectionSlice.reducer;
