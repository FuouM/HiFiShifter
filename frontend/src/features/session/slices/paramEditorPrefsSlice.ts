// Parameter editor preferences and tool state: tool modes, pitch snap, axes, drag directions.
import type {
    DrawToolMode,
    DragDirection,
    DrawDragDirection,
    EditParam,
    PitchSnapUnit,
    SelectToolMode,
    ToolMode,
} from "../sessionTypes";
import {
    type ParamAxisUnits,
    nextParamAxisUnit,
    resolveParamAxisUnit,
    supportsParamAxisUnit,
} from "../../../components/layout/pianoRoll/paramAxisUnits";
import {
    type PanAxisDirections,
    isPanParam,
    nextPanAxisDirection,
    resolvePanAxisDirection,
} from "../../../components/layout/pianoRoll/paramPan";
import { DEFAULT_DRAG_DIRECTION_BY_TOOL } from "../dragDirection";
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import {
    applyAlwaysShowParamBlocks,
    applySelectToolMode,
    applyToolMode,
} from "../sessionSlice/settings";
import { clamp } from "../sessionSlice/helpersCore";
import { cycleDragDirectionReducer, setDragDirectionReducer } from "../sessionSlice/dragDirection";

type ClipFormantToolWindowState = {
    open: boolean;
    clipId: string | null;
    x: number;
    y: number;
    hasMoved: boolean;
};

export interface ParamEditorPrefsState {
    toolMode: ToolMode;
    /** 选择族的当前 / 上次子模式；block 只在选择族激活时参与派生。 */
    selectToolMode: SelectToolMode;
    drawToolMode: DrawToolMode;
    editParam: EditParam;
    paramEditorSyncTimeline: boolean;
    /** 音高吸附 */
    pitchSnapEnabled: boolean;
    pitchSnapUnit: PitchSnapUnit;
    /** 音高吸附容差（分）用于微调吸附强度 */
    pitchSnapToleranceCents: number;
    /** 基准音阶键名，如 "C" "Db" 等 */
    pitchSnapScale: import("../../../utils/musicalScales").ScaleKey;
    /** 新建块后把音高按原曲线形状归一化到音阶。 */
    paramBlockFollowPitch: boolean;
    /**
     * 参数块图层是否**始终**显示（功能设置，随 UiSettings 落盘，默认关）。
     *
     * 【为什么不是「当前是否可见」】可见性是 alwaysShowParamBlocks 与
     * isBlockSelectionActive(...) 的派生结果。把它存成状态就会出现三个写入者
     * （用户 / 进块模式 / 水合），并且必须靠「关图层就收回 range」来维持自洽 ——
     * 一个视图开关反向改工具状态。见 isParamBlockLayerVisible。
     */
    alwaysShowParamBlocks: boolean;
    /** 音阶高亮模式：始终 / 关闭 */
    scaleHighlightMode: "always" | "off";
    /** 允许参数编辑器点击时调整播放头 */
    paramEditorSeekPlayheadEnabled: boolean;
    /** 允许时间轴上的点击操作自动切换当前轨道 */
    paramEditorTimelineClickSelectTrackEnabled: boolean;
    /** 参数线附近显示参数值浮窗 */
    showParamValuePopup: boolean;
    /**
     * 音高模式下是否绘制各 Clip 自己的源音高参考线。
     *
     * 与 `pv.orig`（根轨道组的单值合成基线）互补：Clip 重合、音高参考块覆盖时，
     * 只有它还能表达「每个 Clip 原本的音高」。纯展示开关，不进工程、不进 undo。
     */
    showClipPitchOverlay: boolean;
    /**
     * 「自动写入 Take 音高」：插件里每一次音高参数的编辑是否自动写成 REAPER 的 take
     * 音高包络（入口在参数编辑器的「Take 音高互转」按钮右键菜单里）。
     *
     * 【为什么它是会话状态而不是纯设置】菜单要画勾选态，而菜单拿不到「设置」——
     * 仓库里所有用户可见的开关都走这条（读取时由设置水合，切换时落盘）。
     *
     * 【默认关】它会在用户没点任何东西的时候改写宿主工程；判据在插件侧（会话 actor
     * 读的是进程级设置副本），前端这份只负责显示与切换。
     */
    reaperAutoTakePitchWrite: boolean;
    /**
     * 纵轴标尺的展示单位（参数 id → `"ratio"` | `"db"`）。
     *
     * 只对音量 / 动态这类**线性幅值倍率**参数有意义（`1× = 0 dB`）：同一个值既能
     * 读成倍率也能读成 dB，用户需要按习惯切换读法。缺项 = 倍率（默认）。
     * 换算与解析见 `components/layout/pianoRoll/paramAxisUnits`。
     */
    paramAxisUnits: ParamAxisUnits;
    /**
     * 参数编辑器纵轴方向（参数 id → `"left-bottom"` | `"left-top"`）。
     *
     * 目前只有 pan 使用；缺项 = left-bottom。与 paramAxisUnits 同构，
     * 合法性由 normalizePanAxisDirections 收口。
     */
    paramAxisDirections: PanAxisDirections;
    /** 参数编辑器（选择工具）拖动方向限制 */
    selectDragDirection: DragDirection;
    /** 参数编辑器（绘制工具）拖动方向限制 */
    drawDragDirection: DrawDragDirection;
    /** 参数编辑器（直线工具与颤音工具共用）拖动方向限制 */
    lineVibratoDragDirection: DrawDragDirection;

    /** 参数编辑器选区拖拽时的边缘平滑度（0-100%） */
    edgeSmoothnessPercent: number;

    /** 在粘贴/创建时是否锁定参数线以应用 linked params */
    lockParamLinesEnabled: boolean;
    /** PianoRoll 中显示的其他 root track 参考线 */
    visibleReferenceRootTrackIds: string[];
    clipFormantToolWindow: ClipFormantToolWindowState;
}

const initialParamEditorPrefsState: ParamEditorPrefsState = {
    toolMode: "draw",
    selectToolMode: "range",
    drawToolMode: "draw",
    editParam: "pitch",
    paramEditorSyncTimeline: true,
    pitchSnapEnabled: false,
    pitchSnapUnit: "semitone",
    pitchSnapToleranceCents: 0,
    pitchSnapScale: "C",
    paramBlockFollowPitch: false,
    alwaysShowParamBlocks: false,
    scaleHighlightMode: "off",
    paramEditorSeekPlayheadEnabled: true,
    paramEditorTimelineClickSelectTrackEnabled: true,
    showParamValuePopup: true,
    showClipPitchOverlay: true,
    // 自动改写宿主工程的功能默认关（见 ParamEditorPrefsState 上的字段说明）。
    reaperAutoTakePitchWrite: false,
    // 空映射 = 全部参数按倍率显示（历史行为）。
    paramAxisUnits: {},
    paramAxisDirections: {},
    selectDragDirection: DEFAULT_DRAG_DIRECTION_BY_TOOL.select,
    drawDragDirection: DEFAULT_DRAG_DIRECTION_BY_TOOL.draw,
    lineVibratoDragDirection: DEFAULT_DRAG_DIRECTION_BY_TOOL.vibrato,
    edgeSmoothnessPercent: 0,
    lockParamLinesEnabled: true,
    visibleReferenceRootTrackIds: [],
    clipFormantToolWindow: {
        open: false,
        clipId: null,
        x: 160,
        y: 120,
        hasMoved: false,
    },
};

const paramEditorPrefsSlice = createSlice({
    name: "paramEditorPrefs",
    initialState: initialParamEditorPrefsState,
    reducers: {
        setToolMode(state, action: PayloadAction<ToolMode>) {
            // 工具切换是纯视图状态：不修改工程内容。
            // 不入 undo 历史（否则 Ctrl+Z 会先回退一次"不存在的内容变更"），
            // 也不标记 project.dirty（否则仅切工具就会触发"未保存"退出确认）。
            applyToolMode(state, action.payload);
        },
        /** 选择族子模式：参数线 range ↔ 参数块 block（进入 block 自动显示图层）。 */
        setSelectToolMode(state, action: PayloadAction<SelectToolMode>) {
            applySelectToolMode(state, action.payload);
        },
        setEditParam(state, action: PayloadAction<EditParam>) {
            state.editParam = action.payload;
        },
        setParamEditorSyncTimeline(state, action: PayloadAction<boolean>) {
            state.paramEditorSyncTimeline = Boolean(action.payload);
        },
        togglePitchSnap(state) {
            state.pitchSnapEnabled = !state.pitchSnapEnabled;
        },
        setPitchSnapUnit(state, action: PayloadAction<PitchSnapUnit>) {
            state.pitchSnapUnit = action.payload;
        },
        setPitchSnapScale(
            state,
            action: PayloadAction<import("../../../utils/musicalScales").ScaleKey>,
        ) {
            state.pitchSnapScale = action.payload;
        },
        setPitchSnapToleranceCents(state, action: PayloadAction<number>) {
            state.pitchSnapToleranceCents = clamp(action.payload, 0, 1000);
        },
        setParamBlockFollowPitch(state, action: PayloadAction<boolean>) {
            state.paramBlockFollowPitch = action.payload;
        },
        setScaleHighlightMode(state, action: PayloadAction<"always" | "off">) {
            state.scaleHighlightMode = action.payload;
        },
        toggleLockParamLines(state) {
            state.lockParamLinesEnabled = !state.lockParamLinesEnabled;
        },
        setVisibleReferenceRootTrackIds(state, action: PayloadAction<string[]>) {
            state.visibleReferenceRootTrackIds = Array.from(
                new Set(
                    action.payload.filter(
                        (id): id is string => typeof id === "string" && id.trim().length > 0,
                    ),
                ),
            );
        },
        toggleAlwaysShowParamBlocks(state) {
            applyAlwaysShowParamBlocks(state, !state.alwaysShowParamBlocks);
        },
        setAlwaysShowParamBlocks(state, action: PayloadAction<boolean>) {
            applyAlwaysShowParamBlocks(state, action.payload);
        },
        toggleParamEditorSeekPlayhead(state) {
            state.paramEditorSeekPlayheadEnabled = !state.paramEditorSeekPlayheadEnabled;
        },
        toggleParamEditorTimelineClickSelectTrack(state) {
            state.paramEditorTimelineClickSelectTrackEnabled =
                !state.paramEditorTimelineClickSelectTrackEnabled;
        },
        toggleParamValuePopup(state) {
            state.showParamValuePopup = !state.showParamValuePopup;
        },
        /** 切换 Clip 源音高参考线图层（视图菜单的显示开关，默认开）。 */
        toggleClipPitchOverlay(state) {
            state.showClipPitchOverlay = !state.showClipPitchOverlay;
        },
        /**
         * 切换「自动写入 Take 音高」（参数编辑器工具栏的 Take 音高互转菜单）。
         *
         * 【为什么只是一个布尔翻转】真正生效的判据在插件侧：会话 actor 每 100 ms 读一次
         * 进程级设置副本，而这个字段落盘后由 `ui_settings_apply` 同步过去。前端这份只负责
         * 画勾选态与把用户的意图写进设置文件。
         */
        toggleReaperAutoTakePitchWrite(state) {
            state.reaperAutoTakePitchWrite = !state.reaperAutoTakePitchWrite;
        },
        /**
         * 切换某参数纵轴标尺的展示单位（倍率 ↔ dB）。
         *
         * 只对支持切换的参数生效（音量 / 动态）；其余参数点击纵轴不应有任何反应，
         * 因此这里静默忽略而不是写入无效键 —— 无效键会让持久化里堆出无意义配置。
         */
        toggleParamAxisUnit(state, action: PayloadAction<string>) {
            const param = action.payload;
            if (!supportsParamAxisUnit(param)) return;
            const next = nextParamAxisUnit(resolveParamAxisUnit(state.paramAxisUnits, param));
            state.paramAxisUnits = { ...state.paramAxisUnits, [param]: next };
        },
        toggleParamAxisDirection(state, action: PayloadAction<string>) {
            const param = action.payload;
            if (!isPanParam(param)) return;
            const next = nextPanAxisDirection(
                resolvePanAxisDirection(state.paramAxisDirections, param),
            );
            state.paramAxisDirections = { ...state.paramAxisDirections, [param]: next };
        },
        /* 拖动方向的循环 / 直设住在 `./sessionSlice/dragDirection`：每个工具的可用
           方向集不同，规则与"为什么没有开关"一并写在那里。 */
        cycleDragDirection: cycleDragDirectionReducer,
        setDragDirection: setDragDirectionReducer,
        setEdgeSmoothnessPercent(state, action: PayloadAction<number>) {
            state.edgeSmoothnessPercent = clamp(Number(action.payload) || 0, 0, 100);
        },
        openClipFormantToolWindow(
            state,
            action: PayloadAction<{
                clipId: string;
                anchor: { x: number; y: number };
            }>,
        ) {
            const { clipId, anchor } = action.payload;
            state.clipFormantToolWindow.open = true;
            state.clipFormantToolWindow.clipId = clipId;
            if (!state.clipFormantToolWindow.hasMoved) {
                state.clipFormantToolWindow.x = Math.max(12, Math.round(anchor.x));
                state.clipFormantToolWindow.y = Math.max(12, Math.round(anchor.y));
            }
        },
        setClipFormantToolWindowPosition(
            state,
            action: PayloadAction<{
                x: number;
                y: number;
            }>,
        ) {
            state.clipFormantToolWindow.x = Math.max(0, Math.round(action.payload.x));
            state.clipFormantToolWindow.y = Math.max(0, Math.round(action.payload.y));
            state.clipFormantToolWindow.hasMoved = true;
        },
        closeClipFormantToolWindow(state) {
            state.clipFormantToolWindow.open = false;
            state.clipFormantToolWindow.clipId = null;
        },
    },
});

export const {
    setToolMode,
    setSelectToolMode,
    setEditParam,
    setParamEditorSyncTimeline,
    togglePitchSnap,
    setPitchSnapUnit,
    setPitchSnapScale,
    setPitchSnapToleranceCents,
    setParamBlockFollowPitch,
    setScaleHighlightMode,
    toggleLockParamLines,
    setVisibleReferenceRootTrackIds,
    toggleAlwaysShowParamBlocks,
    setAlwaysShowParamBlocks,
    toggleParamEditorSeekPlayhead,
    toggleParamEditorTimelineClickSelectTrack,
    toggleParamValuePopup,
    toggleClipPitchOverlay,
    toggleReaperAutoTakePitchWrite,
    toggleParamAxisUnit,
    toggleParamAxisDirection,
    cycleDragDirection,
    setDragDirection,
    setEdgeSmoothnessPercent,
    openClipFormantToolWindow,
    setClipFormantToolWindowPosition,
    closeClipFormantToolWindow,
} = paramEditorPrefsSlice.actions;

export default paramEditorPrefsSlice.reducer;
