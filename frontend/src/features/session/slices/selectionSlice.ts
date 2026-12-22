// Track, clip and parameter selection (plus the pending parameter-selection restore).
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import { registerSelectionCases } from "./selectionCases";
import { isPluginMode } from "../../../services/hostCapabilities";
import type { ParamSelectionSnapshot } from "../sessionSlice/types";
import {
    EMPTY_CLIP_SELECTION,
    clearClipSelection,
    normalizeClipSelection,
    replaceClipSelection,
    selectOnlyClip,
    type ClipSelectionSnapshot,
} from "../../selection/clipSelectionModel";

export interface SelectionState {
    selectedTrackId: string | null;
    /**
     * Clip 选择的**唯一真值**。
     *
     * 【为什么是一个快照而不是三个字段】`selectedClipId` + `multiSelectedClipIds` +
     * `multiSelectionIntentional` 可以组合出五种互相矛盾的状态，渲染层只能靠
     * "或"去兜底 —— 于是 Ctrl 框选把 multi 清空后，最后点击的那条 clip 仍然留着
     * 描边。快照里 `ids` 是全部被选中的对象，`primaryId` 只是焦点，空集合是合法
     * 状态（此时 primary 必须为 null）。见 `features/selection/clipSelectionModel`。
     */
    clipSelection: ClipSelectionSnapshot;
    /**
     * **投影**：主目标（= `clipSelection.primaryId`）。
     *
     * 【为什么还留着】尚未迁移的消费者仍在读它。它由同一个 reducer 与快照一起
     * 写入，因此不可能与 `ids` 打架 —— 但它**不是**真值，新代码请用
     * `selectPrimaryClipId` / `clipSelection`。
     */
    selectedClipId: string | null;
    /** **投影**：= `clipSelection.ids`（框选 / 主修饰键 + 点击）。 */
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
    /** **投影**：= `clipSelection.intentional`（见上）。 */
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
    clipSelection: EMPTY_CLIP_SELECTION,
    selectedClipId: null,
    multiSelectedClipIds: [],
    multiSelectionIntentional: false,
    paramSelectionActive: false,
    selectionContext: null,
    pendingParamSelectionRestore: null,
    _paramSelectionRestoreSeq: 0,
};

/**
 * 把一份 Clip 选择快照写进状态，并同步三个**投影**字段。
 *
 * 【为什么只能有一个写入口】选择有两个真值的时候，渲染层必然要靠"或"兜底，
 * 而"或"会让"multi 已清空、selected 还在"变成一条永远擦不掉的描边。这里把
 * 快照与投影写在同一次 reducer 里：任何一次选择写入之后，三者必然自洽。
 */
export function writeClipSelection(state: SelectionState, next: ClipSelectionSnapshot): void {
    const snapshot = normalizeClipSelection(next);
    state.clipSelection = snapshot;
    state.multiSelectedClipIds = [...snapshot.ids];
    state.selectedClipId = snapshot.primaryId;
    state.multiSelectionIntentional = snapshot.intentional;
    state.selectionContext = "clips";
}

/**
 * 设主目标：对象已经在集合里 ⇒ 只挪焦点；不在（或传 null）⇒ 整份替换。
 * `setSelectedClip`（coordinator）与 `setSelectedClipPreservingTrack` 共用。
 */
export function writePrimaryClip(state: SelectionState, id: string | null): void {
    if (id == null) {
        writeClipSelection(state, clearClipSelection());
        return;
    }
    writeClipSelection(
        state,
        state.clipSelection.ids.includes(id)
            ? { ...state.clipSelection, primaryId: id }
            : selectOnlyClip(id),
    );
}

const selectionSlice = createSlice({
    name: "selection",
    initialState: () =>
        isPluginMode()
            ? { ...initialSelectionState, selectedTrackId: null }
            : initialSelectionState,
    reducers: {
        setSelectedClipPreservingTrack(state, action: PayloadAction<string | null>) {
            // 与 setSelectedClip 同语义，只是不联动"选中轨道"。
            writePrimaryClip(state, action.payload);
        },
        setMultiSelectedClipIds(state, action: PayloadAction<string[]>) {
            // 本 action 是**用户显式选择**的入口（框选 / 修饰键点击 / 范围选择 /
            // 全选 / 取消选择），因此标记为有意图。
            writeClipSelection(state, replaceClipSelection(action.payload, { intentional: true }));
        },
        /**
         * 一次写入完整快照（框选 / Ctrl 翻转 / Shift 范围）。
         *
         * 【为什么必须有它】`setMultiSelectedClipIds` 只能表达"集合是什么"，
         * 表达不了"这次是翻转还是替换"，也带不上锚点。框选提交需要三样一起写。
         */
        setClipSelection(state, action: PayloadAction<ClipSelectionSnapshot>) {
            writeClipSelection(state, action.payload);
        },
        /**
         * 动作驱动的批量选中（粘贴 / 复制拖拽 / 分割 / 导入等）。
         *
         * 与 `setMultiSelectedClipIds` 的唯一差别是把
         * `multiSelectionIntentional` 置为 `false`：这些动作只是"把新产生的东西
         * 设为当前选中"，用户并未表达"我要整组拖动"，因此内核拖拽起手会收敛选区。
         */
        setMultiSelectedClipIdsFromAction(state, action: PayloadAction<string[]>) {
            writeClipSelection(state, replaceClipSelection(action.payload, { intentional: false }));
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
    setClipSelection,
    setMultiSelectedClipIds,
    setMultiSelectedClipIdsFromAction,
    setParamSelectionActive,
} = selectionSlice.actions;

export default selectionSlice.reducer;
