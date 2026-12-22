// Timeline editing preferences: time units, takes, split transitions, snapping, scrolling, ripple.
import type {
    SplitTransitionCurveType,
    TimelineSnapSettings,
    TimeUnit,
    TimeUnitChoice,
} from "../sessionTypes";
import {
    type PlayheadTimePlacement,
    isPlayheadTimePlacement,
    resolvePlayheadTimePlacement,
} from "../playheadTimePlacement";
import { type AutoScrollMode, DEFAULT_AUTO_SCROLL_MODE } from "../../../utils/autoFollowScroll";
import { type RippleScope, DEFAULT_RIPPLE_SCOPE } from "../rippleMode";
import {
    DEFAULT_PRIMARY_TIME_UNIT,
    DEFAULT_SECONDARY_TIME_UNIT,
    DEFAULT_RULER_LABEL_SPACING_PX,
    createDefaultTimelineSnapSettings,
    normalizeTimelineSnapSettings,
    VALID_TIME_UNITS,
} from "../sessionSlice/settings";
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import { clamp } from "../sessionSlice/helpersCore";
import { setAutoScrollModeReducer, toggleAutoScrollReducer } from "../sessionSlice/autoScroll";
import { setRippleScopeReducer, toggleRippleEnabledReducer } from "../sessionSlice/ripple";
import {
    DEFAULT_MIDI_EDITOR_SETTINGS,
    normalizeMidiEditorSettings,
    type MidiEditorSettings,
} from "../../midiEditor/settings";

export interface TimelinePrefsState {
    primaryTimeUnit: TimeUnit;
    secondaryTimeUnit: TimeUnitChoice;
    rulerLabelSpacingPx: number;
    /**
     * 播放光标时间读数放在哪里。
     *
     * 【为什么是"放置"而不是一个布尔】旧字段只能表达"轨道头里显不显示"，而读数的
     * 主实例一直在工具栏 —— 用户既不能把它挪走，也不能关掉。放置策略是一个用户偏好，
     * 取值见 `playheadTimePlacement.ts`。
     */
    playheadTimePlacement: PlayheadTimePlacement;
    /** 旧字段：只作为**迁移来源**与写回兼容保留，不再是主判据。 */
    showPlayheadTimeInTrackHeader: boolean;

    autoCrossfadeEnabled: boolean;
    /** 空间足够时显示 Clip 内全部 Take 波形。 */
    showAllTakes: boolean;
    /** 同步编辑所有 Take：内容级编辑同步到同一 Clip 的全部 Take。 */
    syncEditsAcrossTakes: boolean;
    /** 为新的音频块启用循环（Loop / 循环源，默认开启；仅影响新建 Clip）。 */
    loopNewClipsEnabled: boolean;
    /** 分割过渡 */
    splitTransitionEnabled: boolean;
    splitTransitionMode: "fade" | "overlap";
    splitTransitionDurationUnit: "seconds" | "percent";
    splitTransitionDurationSec: number;
    splitTransitionDurationPercent: number;
    /** 淡化曲线（新版 REAPER 预设；"keep" = 分割后保留原 Clip 曲线，默认）。 */
    splitTransitionCurve: SplitTransitionCurveType;
    splitTransitionOverlapCrossfade: "auto" | "always";
    /** 吸附总开关（兼容旧字段 gridSnapEnabled）。 */
    snapEnabled: boolean;
    /** 完整的时间轴吸附/网格设置（snapEnabled 仅作为旧字段镜像 enabled）。 */
    timelineSnap: TimelineSnapSettings;
    /**
     * MIDI 编辑器自己的网格 / 吸附 / 默认值设置片。
     *
     * 【为什么与 timelineSnap 并列而不是塞进它】两者服务不同的编辑对象：
     * 时间轴吸附对 clip 边界与光标，MIDI 吸附对音符起止。共用一份会让
     * “为把音符对到 1/16 而改整个工程网格”成为唯一路径（见 features/midiEditor/settings.ts）。
     */
    midiEditor: MidiEditorSettings;
    /** Tempo Map 标尺行可见性（视图菜单开关，默认开启）。 */
    tempoMapVisible: boolean;
    /** 播放头缩放 */
    playheadZoomEnabled: boolean;
    /** 自动滚动（播放时跟随播放头） */
    autoScrollEnabled: boolean;
    /**
     * 自动滚屏模式：
     * - `scroll`：滚动式（实时跟随，默认）；
     * - `page`：翻页式（光标越出可见范围才整页翻一次）。
     *
     * 与 `autoScrollEnabled` 是**两根正交的轴**：开关决定"要不要滚"，模式决定"怎么滚"。
     * 取值语义与几何都在 `utils/autoFollowScroll`，这里只存一个枚举。
     */
    autoScrollMode: AutoScrollMode;
    /** 忽略编组（启用后编组同步编辑操作不生效） */
    ignoreGrouping: boolean;
    /**
     * 波纹编辑（自动跟进）总开关。
     *
     * 与 `rippleScope` 是**两根正交的轴**（与相邻的"自动滚屏"同构）：开关决定
     * "要不要跟进"，方向决定"跟进谁"。旧版把两者压成三值的 `rippleMode`，于是
     * 左键只能在三档之间循环 —— 从"全部轨道"关掉要先绕到"按轨道"。
     */
    rippleEnabled: boolean;
    /**
     * 波纹编辑方向（开关打开时才有意义）：
     * - `"track"`：仅被编辑的轨道上的后续剪辑一起跟进（默认）。
     * - `"all"`：所有轨道上位于编辑点之后的剪辑一起跟进。
     *
     * 关闭时仍然保留 —— 用户下次打开开关应当回到他上次选的方向，而不是被重置。
     */
    rippleScope: RippleScope;
    /** 剪贴板预览（在参数编辑器选区内显示剪贴板曲线预览） */
    showClipboardPreview: boolean;
}

const initialTimelinePrefsState: TimelinePrefsState = {
    primaryTimeUnit: DEFAULT_PRIMARY_TIME_UNIT,
    secondaryTimeUnit: DEFAULT_SECONDARY_TIME_UNIT,
    rulerLabelSpacingPx: DEFAULT_RULER_LABEL_SPACING_PX,
    playheadTimePlacement: "auto",
    showPlayheadTimeInTrackHeader: true,

    autoCrossfadeEnabled: true,
    showAllTakes: true,
    syncEditsAcrossTakes: true,
    loopNewClipsEnabled: true,
    splitTransitionEnabled: true,
    splitTransitionMode: "overlap",
    splitTransitionDurationUnit: "seconds",
    splitTransitionDurationSec: 0.01,
    splitTransitionDurationPercent: 1,
    splitTransitionCurve: "keep",
    splitTransitionOverlapCrossfade: "auto",
    snapEnabled: true,
    timelineSnap: createDefaultTimelineSnapSettings(),
    midiEditor: { ...DEFAULT_MIDI_EDITOR_SETTINGS },
    tempoMapVisible: true,
    playheadZoomEnabled: false,
    autoScrollEnabled: false,
    autoScrollMode: DEFAULT_AUTO_SCROLL_MODE,
    ignoreGrouping: false,
    rippleEnabled: false,
    rippleScope: DEFAULT_RIPPLE_SCOPE,
    showClipboardPreview: true,
};

const timelinePrefsSlice = createSlice({
    name: "timelinePrefs",
    initialState: initialTimelinePrefsState,
    reducers: {
        setPrimaryTimeUnit(state, action: PayloadAction<TimeUnit>) {
            if (VALID_TIME_UNITS.has(action.payload)) {
                state.primaryTimeUnit = action.payload;
            }
        },
        setSecondaryTimeUnit(state, action: PayloadAction<TimeUnitChoice>) {
            if (action.payload === "none" || VALID_TIME_UNITS.has(action.payload)) {
                state.secondaryTimeUnit = action.payload;
            }
        },
        setRulerLabelSpacingPx(state, action: PayloadAction<number>) {
            state.rulerLabelSpacingPx = Math.max(
                40,
                Math.min(320, Math.round(Number(action.payload) || 110)),
            );
        },
        setPlayheadTimePlacement(state, action: PayloadAction<PlayheadTimePlacement>) {
            if (isPlayheadTimePlacement(action.payload)) {
                state.playheadTimePlacement = action.payload;
                // 旧字段跟着走：旧后端 / 旧前端读它时才不会与新的放置策略打架。
                state.showPlayheadTimeInTrackHeader =
                    resolvePlayheadTimePlacement(action.payload) === "trackHeader";
            }
        },
        setShowPlayheadTimeInTrackHeader(state, action: PayloadAction<boolean>) {
            state.showPlayheadTimeInTrackHeader = Boolean(action.payload);
            // 【迁移入口】旧调用点（设置页的历史复选框、外部脚本）仍然只给一个布尔：
            // 打开 = 放到轨道头，关闭 = 回到自动（状态栏），而不是"什么都不显示"。
            state.playheadTimePlacement = action.payload ? "trackHeader" : "auto";
        },
        toggleAutoCrossfade(state) {
            state.autoCrossfadeEnabled = !state.autoCrossfadeEnabled;
        },
        toggleShowAllTakes(state) {
            state.showAllTakes = !state.showAllTakes;
        },
        toggleSyncEditsAcrossTakes(state) {
            state.syncEditsAcrossTakes = !state.syncEditsAcrossTakes;
        },
        toggleSplitTransition(state) {
            state.splitTransitionEnabled = !state.splitTransitionEnabled;
        },
        setSplitTransitionMode(state, action: PayloadAction<"fade" | "overlap">) {
            state.splitTransitionMode = action.payload;
        },
        setSplitTransitionDurationUnit(state, action: PayloadAction<"seconds" | "percent">) {
            state.splitTransitionDurationUnit = action.payload;
        },
        setSplitTransitionDurationSec(state, action: PayloadAction<number>) {
            state.splitTransitionDurationSec = clamp(Number(action.payload) || 0.01, 0.001, 10);
        },
        setSplitTransitionDurationPercent(state, action: PayloadAction<number>) {
            state.splitTransitionDurationPercent = clamp(Number(action.payload) || 1, 0.01, 100);
        },
        setSplitTransitionCurve(state, action: PayloadAction<SplitTransitionCurveType>) {
            state.splitTransitionCurve = action.payload;
        },
        setSplitTransitionOverlapCrossfade(state, action: PayloadAction<"auto" | "always">) {
            state.splitTransitionOverlapCrossfade = action.payload;
        },
        toggleSnap(state) {
            const next = !state.timelineSnap.enabled;
            state.timelineSnap.enabled = next;
            state.snapEnabled = next;
        },
        setTimelineSnapSettings(state, action: PayloadAction<Partial<TimelineSnapSettings>>) {
            state.timelineSnap = normalizeTimelineSnapSettings(state.timelineSnap, action.payload);
            state.snapEnabled = state.timelineSnap.enabled;
        },
        /**
         * MIDI 编辑器自己的设置片。
         *
         * 【为什么不复用 setTimelineSnapSettings】那份会写回 `state.snapEnabled`
         * —— 改 MIDI 网格顺手关掉时间轴吸附，正是这一轮要删掉的行为。
         */
        setMidiEditorSettings(state, action: PayloadAction<Partial<MidiEditorSettings>>) {
            state.midiEditor = normalizeMidiEditorSettings(state.midiEditor, action.payload);
        },
        setTempoMapVisible(state, action: PayloadAction<boolean>) {
            state.tempoMapVisible = action.payload;
        },
        toggleTempoMapVisible(state) {
            state.tempoMapVisible = !state.tempoMapVisible;
        },
        togglePlayheadZoom(state) {
            state.playheadZoomEnabled = !state.playheadZoomEnabled;
        },
        toggleAutoScroll: toggleAutoScrollReducer,
        setAutoScrollMode: setAutoScrollModeReducer,
        toggleIgnoreGrouping(state) {
            state.ignoreGrouping = !state.ignoreGrouping;
        },
        toggleRippleEnabled: toggleRippleEnabledReducer,
        setRippleScope: setRippleScopeReducer,
        toggleClipboardPreview(state) {
            state.showClipboardPreview = !state.showClipboardPreview;
        },
    },
});

export const {
    setPrimaryTimeUnit,
    setSecondaryTimeUnit,
    setRulerLabelSpacingPx,
    setPlayheadTimePlacement,
    setShowPlayheadTimeInTrackHeader,
    toggleAutoCrossfade,
    toggleShowAllTakes,
    toggleSyncEditsAcrossTakes,
    toggleSplitTransition,
    setSplitTransitionMode,
    setSplitTransitionDurationUnit,
    setSplitTransitionDurationSec,
    setSplitTransitionDurationPercent,
    setSplitTransitionCurve,
    setSplitTransitionOverlapCrossfade,
    toggleSnap,
    setTimelineSnapSettings,
    setMidiEditorSettings,
    setTempoMapVisible,
    toggleTempoMapVisible,
    togglePlayheadZoom,
    toggleAutoScroll,
    setAutoScrollMode,
    toggleIgnoreGrouping,
    toggleRippleEnabled,
    setRippleScope,
    toggleClipboardPreview,
} = timelinePrefsSlice.actions;

export default timelinePrefsSlice.reducer;
