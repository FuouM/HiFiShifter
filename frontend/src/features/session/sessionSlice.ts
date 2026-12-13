// Session 同步 reducers。拆自 sessionSlice，按原顺序汇总。
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import { isPluginMode } from "../../services/hostCapabilities";
import { beginGestureReducer } from "./sessionSlice/gestureReducers";
import { beginGestureSession } from "./gestureSession";
import type { HistoryRecordSummary } from "../../types/api";
import type {
    ClipFormantAnalysisState,
    EditParam,
    GridSize,
    PitchSnapUnit,
    SelectToolMode,
    SplitTransitionCurveType,
    TimelineSnapSettings,
    TimeUnit,
    TimeUnitChoice,
    SilenceDetectSettings,
    TrackMeterInfo,
    ToolMode,
} from "./sessionTypes";
import { normalizeSearchSettings, type SearchSettings } from "../search/searchSettings";
import {
    DEFAULT_SORT_DESCENDING,
    normalizeFileBrowserViewOptions,
    type FileBrowserViewOptions,
} from "../fileBrowser/fileBrowserViewOptions";
import {
    normalizeFolderImportOptions,
    type FolderImportOptions,
} from "../fileBrowser/folderImportOptions";
import { clampGain } from "../../utils/gainDb";
import {
    isPlayheadTimePlacement,
    resolvePlayheadTimePlacement,
    type PlayheadTimePlacement,
} from "./playheadTimePlacement";
import {
    type ChannelImportPolicy,
    type PenInputSettings,
    type RenderCacheSettings,
} from "../../services/api/settings";
import type { ScaleLike } from "../../utils/musicalScales";
import {
    nextParamAxisUnit,
    resolveParamAxisUnit,
    supportsParamAxisUnit,
} from "../../components/layout/pianoRoll/paramAxisUnits";
import {
    isPanParam,
    nextPanAxisDirection,
    resolvePanAxisDirection,
} from "../../components/layout/pianoRoll/paramPan";
import type { TempoMap } from "../../utils/tempoMap";
import { clampDenominator, normalizeTempoMap } from "../../utils/tempoMap";
import { markProjectDirty } from "./sessionDirtyState";
import type { ClipColor, StretchAlgorithmOption } from "./sessionSlice/types";
import type { ProjectSaveFormat } from "../../services/api/project";
import { applyHistoryDepths } from "./sessionSlice/history";
import { intentPlayheadSec } from "./sessionSlice/playheadIntent";
import {
    applyAlwaysShowParamBlocks,
    applySelectToolMode,
    applyToolMode,
    normalizeTimelineSnapSettings,
    VALID_TIME_UNITS,
    MAX_TRACK_VOLUME,
} from "./sessionSlice/settings";
import { clamp, normalizeClipColor } from "./sessionSlice/helpersCore";
import { applyHostFadeAxesPreviewToClip } from "./fadeAxesPreview";
import { initialState } from "./sessionSlice/initialState";
import { setAutoScrollModeReducer, toggleAutoScrollReducer } from "./sessionSlice/autoScroll";
import { setRippleScopeReducer, toggleRippleEnabledReducer } from "./sessionSlice/ripple";
import { cycleDragDirectionReducer, setDragDirectionReducer } from "./sessionSlice/dragDirection";
export { rejectedMessage } from "./sessionSlice/helpersCore";
export type { FadeCurveType } from "./sessionTypes";
export type {
    ClipInfo,
    ClipTemplate,
    DrawToolMode,
    DragDirection,
    DrawDragDirection,
    EditParam,
    GridSize,
    SelectToolMode,
    ToolMode,
    TrackInfo,
} from "./sessionTypes";
export type {
    ParamSelectionSnapshot,
    PendingImportRecord,
    SessionState,
} from "./sessionSlice/types";
export {
    undoRemote,
    redoRemote,
    setHistoryPositionRemote,
    setProjectSaveUndoHistoryRemote,
    newProjectRemote,
    openProjectFromDialog,
    openProjectFromPath,
    openProjectFromPathForced,
    pickProjectToImport,
    importProjectFromPath,
    openVocalShifterFromDialog,
    openVocalShifterFromPath,
    openReaperFromDialog,
    openReaperFromPath,
    saveProjectRemote,
    saveProjectAsFormat,
    saveProjectToPathRemote,
    setProjectBaseScaleRemote,
    setProjectCustomScaleRemote,
    setProjectStretchSettingsRemote,
    setProjectTimelineSettingsRemote,
} from "./thunks/projectThunks";
export {
    fetchTimeline,
    seekPlayhead,
    updateTransportBpm,
    syncPlaybackState,
    playOriginal,
    stopAudioPlayback,
} from "./thunks/transportThunks";
export {
    addTrackRemote,
    createHostTrackRemote,
    removeTrackRemote,
    moveTrackRemote,
    selectTrackRemote,
    setProjectLengthRemote,
    fetchSelectedTrackSummary,
    addClipOnTrack,
    createClipsRemote,
    pasteTimelineClipboardRemote,
    removeClipRemote,
    removeClipsRemote,
    moveClipRemote,
    moveClipsRemote,
    closeTrackGapsRemote,
    analyzeSilenceRemote,
    removeSilenceRemote,
    duplicateClipsBulkRemote,
    duplicateTrackRemote,
    setClipStateRemote,
    setClipsStateBulkRemote,
    setClipActiveTakeRemote,
    cycleClipTakesRemote,
    packClipsIntoTakesRemote,
    explodeClipTakesRemote,
    duplicateClipTakeRemote,
    removeClipTakeRemote,
    renameClipTakeRemote,
    setClipTakeReversedRemote,
    setClipTakeChannelModeRemote,
    scanAndConvertFakeStereoRemote,
    addClipTakeFromMediaRemote,
    replaceClipSourceRemote,
    replaceMidiClipDataRemote,
    splitClipRemote,
    splitClipsAtRemote,
    convertClipsToPitchReferenceRemote,
    updatePitchReferenceRemote,
    glueClipsRemote,
    selectClipRemote,
} from "./thunks/timelineThunks";
export { setTrackStateRemote, removeSelectedClipRemote } from "./thunks/trackThunks";
export {
    refreshRuntime,
    clearWaveformCacheRemote,
    clearRenderCacheRemote,
    loadUiSettings,
    persistUiSettings,
} from "./thunks/runtimeThunks";
export { updateMetronome } from "./thunks/transportThunks";
export { loadModel, loadDefaultModel } from "./thunks/modelThunks";

export {
    processAudio,
    pickOutputPath,
    applyPitchShift,
    synthesizeAudio,
    exportAudio,
    exportAudioAdvanced,
    exportSeparated,
    pasteVocalShifterClipboard,
    pasteReaperClipboard,
} from "./thunks/audioThunks";

export {
    importAudioFromDialog,
    importAudioFromPath,
    importAudioAtPosition,
    importAudioFileAtPosition,
    importMidiAsClip,
    importMultipleAudioAtPosition,
    importMultipleAudioFilesAtPosition,
} from "./thunks/importThunks";

export {
    createDefaultTimelineSnapSettings,
    isParamBlockLayerVisible,
} from "./sessionSlice/settings";

const sessionSlice = createSlice({
    name: "session",
    initialState: () =>
        isPluginMode() ? { ...initialState, tracks: [], selectedTrackId: null } : initialState,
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
        /** 乐观更新轨道名称（立即反映到 UI，不等后端响应） */
        setTrackName(state, action: PayloadAction<{ trackId: string; name: string }>) {
            const track = state.tracks.find((entry) => entry.id === action.payload.trackId);
            if (track) {
                track.name = action.payload.name;
                // 同上：轨道名是工程数据。
                markProjectDirty(state.project);
            }
        },
        setTrackMeters(state, action: PayloadAction<Record<string, TrackMeterInfo>>) {
            state.trackMeters = action.payload;
        },
        clearTrackMeters(state) {
            state.trackMeters = {};
        },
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

        markProjectEdited(state) {
            markProjectDirty(state.project);
        },
        bumpParamsEpoch(state) {
            state.paramsEpoch = (Number(state.paramsEpoch) || 0) + 1;
        },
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
        setBpm(state, action: PayloadAction<number>) {
            // 与 Tempo Map 变化点一致的 BPM 范围（10-960）。
            state.bpm = clamp(action.payload, 10, 960);
        },
        setBeats(state, action: PayloadAction<number>) {
            state.beats = clamp(action.payload, 1, 32);
        },
        setGrid(state, action: PayloadAction<GridSize>) {
            state.grid = action.payload;
        },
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
        setParamEditorSyncTimeline(state, action: PayloadAction<boolean>) {
            state.paramEditorSyncTimeline = Boolean(action.payload);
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
        togglePitchSnap(state) {
            state.pitchSnapEnabled = !state.pitchSnapEnabled;
        },
        setPitchSnapUnit(state, action: PayloadAction<PitchSnapUnit>) {
            state.pitchSnapUnit = action.payload;
        },
        setPitchSnapScale(
            state,
            action: PayloadAction<import("../../utils/musicalScales").ScaleKey>,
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
        setTempoMap(state, action: PayloadAction<TempoMap | null>) {
            const projectScale: ScaleLike | null =
                state.project.useCustomScale && state.project.customScale
                    ? state.project.customScale.notes
                    : state.project.baseScale;
            state.tempoMap = normalizeTempoMap(action.payload, state.bpm, state.beats || 4, {
                projectScale: projectScale ?? undefined,
                projectScaleName: state.project.useCustomScale
                    ? (state.project.customScale?.name ?? undefined)
                    : undefined,
                projectDenominator: state.project.timeSignatureDenominator,
            });
            // 保持工程基准值（bpm / 拍号）与 0 位置点一致，删除 Tempo Map 后回退一致。
            if (state.tempoMap) {
                const first = state.tempoMap.points[0];
                state.bpm = clamp(first.bpm, 10, 960);
                const firstSig = first.timeSignature ?? { numerator: 4, denominator: 4 };
                state.beats = Math.min(32, Math.max(1, Math.round(firstSig.numerator)));
                state.project.timeSignatureDenominator = clampDenominator(firstSig.denominator);
            }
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
        toggleLockParamLines(state) {
            state.lockParamLinesEnabled = !state.lockParamLinesEnabled;
        },
        /** 更新节拍器配置（引擎应用 + 持久化由 thunk `updateMetronome` 负责）。 */
        setMetronomeConfig(
            state,
            action: PayloadAction<
                Partial<{
                    metronomeEnabled: boolean;
                    metronomeGain: number;
                    metronomeMode: "grid" | "beat" | "bar";
                    metronomeSound: "click" | "woodblock" | "beep";
                    metronomeAccent: boolean;
                }>
            >,
        ) {
            const p = action.payload;
            if (p.metronomeEnabled != null) state.metronomeEnabled = p.metronomeEnabled;
            if (p.metronomeGain != null)
                state.metronomeGain = Math.min(1, Math.max(0, Number(p.metronomeGain) || 0));
            if (
                p.metronomeMode === "grid" ||
                p.metronomeMode === "beat" ||
                p.metronomeMode === "bar"
            )
                state.metronomeMode = p.metronomeMode;
            if (
                p.metronomeSound === "click" ||
                p.metronomeSound === "woodblock" ||
                p.metronomeSound === "beep"
            )
                state.metronomeSound = p.metronomeSound;
            if (p.metronomeAccent != null) state.metronomeAccent = p.metronomeAccent;
        },
        /** 设置/清除静音检测预览覆盖层（对话框打开期间存在，任何时间线提交即失效）。 */
        setSilencePreview(
            state,
            action: PayloadAction<Record<string, Array<[number, number]>> | null>,
        ) {
            state.silencePreviewSegments = action.payload;
            // 清除预览（关闭 / 应用）时一并作废在途分析请求：否则对话框
            // 关闭后迟到的 fulfilled 仍通过 requestId 守卫，把过期的静音
            // 区域重新画回时间线（甚至画到切除后的新剪辑上）。
            if (action.payload === null) {
                state._silencePreviewRequestId = null;
            }
        },
        /** 更新静音检测对话框参数（持久化由调用方走 persistUiSettings）。 */
        setSilenceDetectOptions(state, action: PayloadAction<Partial<SilenceDetectSettings>>) {
            state.silenceDetectOptions = {
                ...state.silenceDetectOptions,
                ...action.payload,
            };
        },
        /**
         * 更新搜索匹配设置（部分字段；持久化由调用方走 persistUiSettings）。
         *
         * 合并后统一过一遍 `normalizeSearchSettings`：调用点只传改动的那一项，
         * 未传的项保持不变，非法值（旧配置 / 手改文件）在这里被收敛。
         */
        setSearchSettings(state, action: PayloadAction<Partial<SearchSettings>>) {
            state.searchSettings = normalizeSearchSettings({
                ...state.searchSettings,
                ...action.payload,
            });
        },
        setSearchSettingsDialogOpen(state, action: PayloadAction<boolean>) {
            state.searchSettingsDialogOpen = action.payload;
        },
        /**
         * 更新文件浏览器视图选项（部分字段；持久化由调用方走 `persistUiSettings`）。
         *
         * 合并后统一过一遍 `normalizeFileBrowserViewOptions`：调用点只传改动的那一项，
         * 非法值（旧配置 / 手改文件）在这里被收敛。
         *
         * 【切换排序依据时为什么要连带改方向】"按日期"几乎总是想看最新的，
         * 沿用上一次的方向会让它默认排成最旧在前。见 `DEFAULT_SORT_DESCENDING`。
         */
        setFileBrowserView(state, action: PayloadAction<Partial<FileBrowserViewOptions>>) {
            const patch = action.payload;
            const next = normalizeFileBrowserViewOptions({
                ...state.fileBrowserView,
                ...patch,
            });
            if (patch.sortMode !== undefined && patch.sortDescending === undefined) {
                next.sortDescending = DEFAULT_SORT_DESCENDING[patch.sortMode];
            }
            state.fileBrowserView = next;
        },
        /**
         * 目录导入选项（部分覆盖）。
         *
         * 【为什么与视图选项一样"改动即生效"】它们是**下次导入的默认值**，没有
         * "应用"这一步可言 —— 用户改完就关掉对话框，不该还需要再点一次确定。
         */
        setFolderImportOptions(state, action: PayloadAction<Partial<FolderImportOptions>>) {
            state.folderImportOptions = normalizeFolderImportOptions({
                ...state.folderImportOptions,
                ...action.payload,
            });
        },
        /** 覆盖常用位置列表（顺序即显示顺序；去重与去空白在此收口）。 */
        setFileBrowserFavorites(state, action: PayloadAction<string[]>) {
            const seen = new Set<string>();
            state.fileBrowserFavorites = action.payload
                .map((path) => path.trim())
                .filter((path) => {
                    if (!path || seen.has(path)) return false;
                    seen.add(path);
                    return true;
                });
        },
        toggleQuickSearchAutoNormalize(state) {
            state.quickSearchAutoNormalizeEnabled = !state.quickSearchAutoNormalizeEnabled;
        },
        setSaveUndoHistoryByDefault(state, action: PayloadAction<boolean>) {
            state.saveUndoHistoryByDefault = Boolean(action.payload);
        },
        setDefaultStretchAlgorithm(state, action: PayloadAction<StretchAlgorithmOption>) {
            state.defaultStretchAlgorithm = action.payload;
        },
        setDefaultHifiganMelStretch(state, action: PayloadAction<boolean>) {
            state.defaultHifiganMelStretch = action.payload;
        },
        setOrtEp(state, action: PayloadAction<string>) {
            state.ortEp = action.payload;
        },
        /** 记录 vslib 可用性（启动探测一次）。null = 未知，按不可用处理。 */
        setVslibAvailable(state, action: PayloadAction<boolean | null>) {
            state.vslibAvailable = action.payload;
        },
        setOrtDeviceKey(state, action: PayloadAction<string | null>) {
            state.ortDeviceKey = action.payload;
        },
        toggleAutoBackgroundRender(state) {
            state.autoBackgroundRender = !state.autoBackgroundRender;
        },
        /** 覆盖整块渲染缓存设置（对话框保存时调用）。 */
        setRenderCacheSettings(state, action: PayloadAction<Partial<RenderCacheSettings>>) {
            state.renderCache = { ...state.renderCache, ...action.payload };
        },
        /** 覆盖整块导入声道策略（对话框保存时调用）。 */
        setChannelImportPolicy(state, action: PayloadAction<Partial<ChannelImportPolicy>>) {
            state.channelImportPolicy = { ...state.channelImportPolicy, ...action.payload };
        },
        /** 覆盖整块指针设备偏好（设置面板保存时调用）。 */
        setPenInputSettings(state, action: PayloadAction<Partial<PenInputSettings>>) {
            state.penInput = { ...state.penInput, ...action.payload };
        },
        /** 镜像后端 `playback_rendering_state` 事件的 active/target（进度走 App 本地状态）。
         *  `blocking` 为阻塞式前台预渲染（target="original"）的独立镜像；缺省时按
         *  active+target 推导（测试夹具与旧调用方的兼容路径）。 */
        setPlaybackRenderingState(
            state,
            action: PayloadAction<{
                active: boolean;
                target: string | null;
                blocking?: boolean;
            }>,
        ) {
            state.playbackRenderingActive = action.payload.active;
            state.playbackRenderingTarget = action.payload.target;
            state.playbackBlockingRenderActive =
                action.payload.blocking ??
                (action.payload.active && action.payload.target === "original");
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
        toggleAutoScroll: toggleAutoScrollReducer,
        setAutoScrollMode: setAutoScrollModeReducer,
        toggleIgnoreGrouping(state) {
            state.ignoreGrouping = !state.ignoreGrouping;
        },
        toggleRippleEnabled: toggleRippleEnabledReducer,
        setRippleScope: setRippleScopeReducer,
        toggleGroupDisabledLocal(state, action: PayloadAction<string>) {
            const idx = state.disabledGroupIds.indexOf(action.payload);
            if (idx >= 0) {
                state.disabledGroupIds.splice(idx, 1);
            } else {
                state.disabledGroupIds.push(action.payload);
            }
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
        toggleClipboardPreview(state) {
            state.showClipboardPreview = !state.showClipboardPreview;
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
        /** 切换 pan 纵轴方向；其它参数静默忽略。 */
        setProjectLastSaveFormat(state, action: PayloadAction<ProjectSaveFormat>) {
            state.project.lastSaveFormat = action.payload;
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
        setPlayheadSec: {
            reducer(state, action: PayloadAction<{ sec: number; atMs: number }>) {
                // 【为什么这里是全仓的单一闸门】乐观写播放光标只有这一个入口，而"跳转"
                // 在非 ARA 宿主里必然失败（`set_transport` 需要 ARA 播放请求）。闸在
                // 入口上，十几处"先写乐观值再打后端"的调用点就一起被覆盖 —— 否则每一处
                // 都要自己判一次，而漏掉任何一处都会重现"先跳过去再跳回来"。
                if (!intentPlayheadSec(state, action.payload.sec)) return;
                state.playheadLocalAtMs = action.payload.atMs;
            },
            // 【为什么时间戳走 `prepare`】reducer 必须纯：卫星窗口会重放广播动作
            // （detachBridge），"同一 action 对象必须得到同一新状态"。此前在 reducer
            // 里读时钟，两个窗口为同一条跳转算出不同的避让窗口。墙钟（而非
            // performance.now()）是因为它跨窗口可比 —— 比较对象是轮询采样携带的
            // 到达时刻（见 transport.ts 的 localWriteRecent），两者必须同一时间基
            // （与 saveDockPreset 的 createdAtMs 同一模式）。
            prepare(sec: number) {
                return { payload: { sec, atMs: Date.now() } };
            },
        },
        /** 设置/清除待执行的“聚焦播放光标”请求（见 pendingPlayheadRevealSec 注释）。 */
        setPendingPlayheadReveal(state, action: PayloadAction<number | null>) {
            state.pendingPlayheadRevealSec = action.payload;
        },
        setAudioPath(state, action: PayloadAction<string>) {
            state.audioPath = action.payload;
        },
        setProjectNotesMarkdown(state, action: PayloadAction<string>) {
            const next = action.payload;
            if (state.project.notesMarkdown === next) {
                return;
            }
            state.project.notesMarkdown = next;
            state.project.dirty = true;
        },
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
        moveClipStart(state, action: PayloadAction<{ clipId: string; startSec: number }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (clip) {
                clip.startSec = Math.max(0, action.payload.startSec);
                // 拖动超出边界时自动扩展工程时长
                const clipEnd = clip.startSec + clip.lengthSec;
                if (clipEnd > state.projectSec) {
                    state.projectSec = Math.ceil(clipEnd);
                }
            }
        },
        /**
         * 批量起点平移（波纹实时预览用）。
         *
         * 与 `moveClipStart` 语义逐条一致（钳零 + 越界自动扩展工程时长），但
         * 波纹 "all" 模式每帧要对 K 个跟随 clip 派发；逐条 `moveClipStart` 各自
         * 跑一次 immer producer 并做 O(N) 的 `clips.find`，合计 O(K·N)/帧，大工程
         * 拖拽明显卡顿。这里先建一次 id 索引，复杂度压回 O(N+K)（与
         * `applyOptimisticBulkClipState` 同法）。
         */
        moveClipsStartBulk(
            state,
            action: PayloadAction<Array<{ clipId: string; startSec: number }>>,
        ) {
            const clipsById = new Map(state.clips.map((clip) => [clip.id, clip]));
            for (const { clipId, startSec } of action.payload) {
                const clip = clipsById.get(clipId);
                if (!clip) continue;
                clip.startSec = Math.max(0, startSec);
                // 拖动超出边界时自动扩展工程时长
                const clipEnd = clip.startSec + clip.lengthSec;
                if (clipEnd > state.projectSec) {
                    state.projectSec = Math.ceil(clipEnd);
                }
            }
        },
        moveClipTrack(state, action: PayloadAction<{ clipId: string; trackId: string }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (clip) {
                clip.trackId = action.payload.trackId;
            }
        },
        setClipLength(state, action: PayloadAction<{ clipId: string; lengthSec: number }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (clip) {
                clip.lengthSec = Math.max(0.0, action.payload.lengthSec);
                // 与后端及 applyOptimisticClipState 一致：偏移必须落在
                // [0, length] 内，否则留下越界的"幻影吸附目标"。
                if (clip.snapOffsetSec > clip.lengthSec) {
                    clip.snapOffsetSec = clip.lengthSec;
                }
            }
        },
        /** SnapOffset（吸附偏移）乐观更新：拖拽三角手柄实时预览。 */
        setClipSnapOffset(state, action: PayloadAction<{ clipId: string; snapOffsetSec: number }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            // 与后端一致：偏移必须落在 [0, length] 内。
            const offset = Math.max(0, Number(action.payload.snapOffsetSec) || 0);
            clip.snapOffsetSec = Math.min(offset, clip.lengthSec);
        },
        setClipFades(
            state,
            action: PayloadAction<{
                clipId: string;
                fadeInSec?: number;
                fadeOutSec?: number;
                fadeInShape?: number;
                fadeOutShape?: number;
                fadeInDir?: number;
                fadeOutDir?: number;
                fadeInS?: number;
                fadeOutS?: number;
            }>,
        ) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            if (action.payload.fadeInSec !== undefined) {
                clip.fadeInSec = Math.max(0, action.payload.fadeInSec);
            }
            if (action.payload.fadeOutSec !== undefined) {
                clip.fadeOutSec = Math.max(0, action.payload.fadeOutSec);
            }
            // 形状原样透传（REAPER 允许小数变体）；曲率夹紧到 [-1, 1]。
            if (action.payload.fadeInShape !== undefined) {
                clip.fadeInShape = action.payload.fadeInShape;
            }
            if (action.payload.fadeOutShape !== undefined) {
                clip.fadeOutShape = action.payload.fadeOutShape;
            }
            if (action.payload.fadeInDir !== undefined) {
                clip.fadeInDir = Math.min(1, Math.max(-1, action.payload.fadeInDir));
            }
            if (action.payload.fadeOutDir !== undefined) {
                clip.fadeOutDir = Math.min(1, Math.max(-1, action.payload.fadeOutDir));
            }
            // S 轴：REAPER ≥7.81 的第二根连续轴，同样夹紧到 [-1, 1]。
            if (action.payload.fadeInS !== undefined) {
                clip.fadeInS = Math.min(1, Math.max(-1, Number(action.payload.fadeInS) || 0));
            }
            if (action.payload.fadeOutS !== undefined) {
                clip.fadeOutS = Math.min(1, Math.max(-1, Number(action.payload.fadeOutS) || 0));
            }
            // hostFades 是显示投影，不是持久化字段：本地镜像只服务当前编辑，
            // 下一次权威 TimelineState 快照会整份替换它。形状补丁还会把本地
            // dir/S 纠正成后端实际写入的预设轴，保证下一次拖拽从画面上的轴起步。
            applyHostFadeAxesPreviewToClip(clip, action.payload);
        },
        /** 自动交叉淡化长度（与手动 fade 分离，见 autoCrossfade.ts 的模型说明）。 */
        setClipAutoFades(
            state,
            action: PayloadAction<{
                clipId: string;
                autoFadeInSec?: number;
                autoFadeOutSec?: number;
            }>,
        ) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            if (action.payload.autoFadeInSec !== undefined) {
                clip.autoFadeInSec = Math.max(0, action.payload.autoFadeInSec);
            }
            if (action.payload.autoFadeOutSec !== undefined) {
                clip.autoFadeOutSec = Math.max(0, action.payload.autoFadeOutSec);
            }
        },
        /**
         * 乐观预览"旋钮的增益"。
         *
         * 【为什么写 clip_gain 而不是 gain】旋钮编辑的是 **item** 层（REAPER 的 D_VOL），
         * take 层归 take 属性面板。写错层会让 header 读数与实际听感分叉。
         */
        setClipGain(state, action: PayloadAction<{ clipId: string; gain: number }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            clip.clip_gain = clampGain(Number(action.payload.gain));
        },
        setClipMuted(state, action: PayloadAction<{ clipId: string; muted: boolean }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            clip.muted = Boolean(action.payload.muted);
        },
        setClipsGroupId(
            state,
            action: PayloadAction<{ clipIds: string[]; groupId: string | null }>,
        ) {
            const ids = new Set(action.payload.clipIds);
            for (const clip of state.clips) {
                if (ids.has(clip.id)) {
                    clip.groupId = action.payload.groupId ?? undefined;
                }
            }
        },
        /** 乐观更新 clip 颜色（立即反映到 UI，后端确认前先行生效）。*/
        optimisticUpdateClipColor(
            state,
            action: PayloadAction<{ clipId: string; color: ClipColor }>,
        ) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            clip.color = normalizeClipColor(action.payload.color);
        },
        /** 回滚 clip 颜色（后端失败时恢复到旧值） */
        rollbackClipColor(state, action: PayloadAction<{ clipId: string; color: ClipColor }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            clip.color = normalizeClipColor(action.payload.color);
        },
        setTrackVolume(state, action: PayloadAction<{ trackId: string; volume: number }>) {
            const track = state.tracks.find((entry) => entry.id === action.payload.trackId);
            if (track) {
                track.volume = clamp(action.payload.volume, 0, MAX_TRACK_VOLUME);
                // 轨道音量写进工程文件：改了不标脏，切工程时会被静默丢弃。
                markProjectDirty(state.project);
            }
        },
        setClipFormantStatus(
            state,
            action: PayloadAction<{
                clipId: string;
                status: "ready" | "rebuilding" | "failed";
            }>,
        ) {
            state.clipFormantStatus[action.payload.clipId] = action.payload.status;
        },
        /** 写入某个 clip 的源共振峰分析结果（loading/ready/failed 三态）。 */
        setClipFormantAnalysis(
            state,
            action: PayloadAction<{ clipId: string; analysis: ClipFormantAnalysisState }>,
        ) {
            state.clipFormantAnalysis[action.payload.clipId] = action.payload.analysis;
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
    setParamBlockFollowPitch,
    beginInteraction,
    beginGesture,
    setTrackName,
    setTrackMeters,
    clearTrackMeters,
    setHistoryState,
    markProjectEdited,
    setToolMode,
    setSelectToolMode,
    setEditParam,
    setBpm,
    setBeats,
    setGrid,
    setPrimaryTimeUnit,
    setSecondaryTimeUnit,
    setRulerLabelSpacingPx,
    setPlayheadTimePlacement,
    setShowPlayheadTimeInTrackHeader,
    setParamEditorSyncTimeline,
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
    setTempoMap,
    setTempoMapVisible,
    toggleTempoMapVisible,
    togglePitchSnap,
    setPitchSnapUnit,
    setPitchSnapScale,
    togglePlayheadZoom,
    toggleAutoScroll,
    setAutoScrollMode,
    toggleIgnoreGrouping,
    toggleRippleEnabled,
    setRippleScope,
    toggleAlwaysShowParamBlocks,
    setAlwaysShowParamBlocks,
    toggleParamEditorSeekPlayhead,
    toggleParamEditorTimelineClickSelectTrack,
    toggleClipboardPreview,
    toggleParamValuePopup,
    toggleClipPitchOverlay,
    toggleReaperAutoTakePitchWrite,
    toggleParamAxisUnit,
    toggleParamAxisDirection,
    setProjectLastSaveFormat,
    cycleDragDirection,
    setDragDirection,
    setEdgeSmoothnessPercent,
    setPlayheadSec,
    setPlaybackRenderingState,
    setPendingPlayheadReveal,
    setAudioPath,
    setProjectNotesMarkdown,
    setPitchSnapToleranceCents,
    setScaleHighlightMode,
    toggleLockParamLines,
    setMetronomeConfig,
    setSilencePreview,
    setSilenceDetectOptions,
    setSearchSettings,
    setFileBrowserView,
    setFolderImportOptions,
    setFileBrowserFavorites,
    setSearchSettingsDialogOpen,
    toggleQuickSearchAutoNormalize,
    setSaveUndoHistoryByDefault,
    setDefaultStretchAlgorithm,
    setDefaultHifiganMelStretch,
    setOrtEp,
    setVslibAvailable,
    setOrtDeviceKey,
    toggleAutoBackgroundRender,
    setRenderCacheSettings,
    setChannelImportPolicy,
    setPenInputSettings,
    setVisibleReferenceRootTrackIds,
    setSelectedClipPreservingTrack,
    setMultiSelectedClipIds,
    setMultiSelectedClipIdsFromAction,
    setParamSelectionActive,
    moveClipStart,
    moveClipsStartBulk,
    moveClipTrack,
    setClipLength,
    setClipSnapOffset,
    setClipFades,
    setClipAutoFades,
    setClipGain,
    setClipMuted,
    setClipsGroupId,
    optimisticUpdateClipColor,
    rollbackClipColor,
    setTrackVolume,
    setClipFormantStatus,
    setClipFormantAnalysis,
    openClipFormantToolWindow,
    setClipFormantToolWindowPosition,
    closeClipFormantToolWindow,
    bumpParamsEpoch,
} = sessionSlice.actions;

export default sessionSlice.reducer;
