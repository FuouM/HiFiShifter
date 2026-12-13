/**
 * 运行时相关异步 thunk。
 *
 * 负责刷新运行时状态、清理波形缓存，以及读写 UI 持久化设置。
 */
import { createAsyncThunk } from "@reduxjs/toolkit";
import { webApi } from "../../../services/webviewApi";
import { settingsApi } from "../../../services/api";
import { waveformMipmapStore } from "../../../utils/waveformMipmapStore";
import { resolvePlayheadTimePlacement } from "../playheadTimePlacement";
import {
    selectActiveVibratoPresetId,
    selectBuiltinVibratoPresetOrder,
    selectCustomScalePresets,
    selectDisabledVibratoPresetIds,
    selectVibratoBaseline,
    selectVibratoPresets,
} from "../selectors/presets";
import {
    selectAlwaysShowParamBlocks,
    selectAutoBackgroundRender,
    selectAutoCrossfadeEnabled,
    selectAutoScrollEnabled,
    selectAutoScrollMode,
    selectChannelImportPolicy,
    selectDefaultHifiganMelStretch,
    selectDefaultStretchAlgorithm,
    selectDrawDragDirection,
    selectEdgeSmoothnessPercent,
    selectIgnoreGrouping,
    selectLineVibratoDragDirection,
    selectLockParamLinesEnabled,
    selectLoopNewClipsEnabled,
    selectMetronomeAccent,
    selectMetronomeEnabled,
    selectMetronomeGain,
    selectMetronomeMode,
    selectMetronomeSound,
    selectOrtDeviceKey,
    selectOrtEp,
    selectParamAxisDirections,
    selectParamAxisUnits,
    selectParamBlockFollowPitch,
    selectParamEditorSeekPlayheadEnabled,
    selectParamEditorSyncTimeline,
    selectParamEditorTimelineClickSelectTrackEnabled,
    selectPenInput,
    selectPitchSnapEnabled,
    selectPitchSnapScale,
    selectPitchSnapToleranceCents,
    selectPitchSnapUnit,
    selectPlayheadTimePlacement,
    selectPlayheadZoomEnabled,
    selectPrimaryTimeUnit,
    selectQuickSearchAutoNormalizeEnabled,
    selectReaperAutoTakePitchWrite,
    selectRenderCache,
    selectRippleEnabled,
    selectRippleScope,
    selectRulerLabelSpacingPx,
    selectSaveUndoHistoryByDefault,
    selectScaleHighlightMode,
    selectSearchSettings,
    selectSecondaryTimeUnit,
    selectSelectDragDirection,
    selectSelectToolMode,
    selectShowAllTakes,
    selectShowClipPitchOverlay,
    selectShowClipboardPreview,
    selectShowParamValuePopup,
    selectSilenceDetectOptions,
    selectSnapEnabled,
    selectSplitTransitionCurve,
    selectSplitTransitionDurationPercent,
    selectSplitTransitionDurationSec,
    selectSplitTransitionDurationUnit,
    selectSplitTransitionEnabled,
    selectSplitTransitionMode,
    selectSplitTransitionOverlapCrossfade,
    selectSyncEditsAcrossTakes,
    selectTempoMapVisible,
    selectTimelineSnap,
    selectToolMode,
    selectVisibleReferenceRootTrackIds,
} from "../selectors/editorPrefs";
import {
    selectFileBrowserFavorites,
    selectFileBrowserView,
    selectFolderImportOptions,
} from "../selectors/fileBrowserPrefs";
import { selectProject } from "../selectors/document";
import type { SessionRoot } from "../selectors/sessionRoot";

export const refreshRuntime = createAsyncThunk("session/refreshRuntime", async () => {
    return webApi.getRuntimeInfo();
});

export const clearWaveformCacheRemote = createAsyncThunk(
    "session/clearWaveformCacheRemote",
    async () => {
        const result = await webApi.clearWaveformCache();
        // 同步清除前端内存中的 mipmap 缓存，确保后端磁盘缓存和前端内存缓存一致
        waveformMipmapStore.clear();
        return result;
    },
);

/**
 * 清除全部渲染缓存（磁盘）。
 *
 * 与「清除波形缓存」不同，渲染缓存没有前端镜像需要在本地同步清理；清理只
 * 删除磁盘文件，正在播放/等待渲染的片段仍持有内存 PCM，因此不会中断播放。
 */
export const clearRenderCacheRemote = createAsyncThunk(
    "session/clearRenderCacheRemote",
    async () => {
        return webApi.clearRenderCache("all");
    },
);

export const loadUiSettings = createAsyncThunk("session/loadUiSettings", async () => {
    return settingsApi.getUiSettings();
});

/** Read current UI toggle state from Redux and persist to backend config. */
export const persistUiSettings = createAsyncThunk(
    "session/persistUiSettings",
    async (_, { getState }) => {
        const state = getState() as SessionRoot;
        return settingsApi.saveUiSettings({
            autoCrossfade: selectAutoCrossfadeEnabled(state),
            showAllTakes: selectShowAllTakes(state),
            syncEditsAcrossTakes: selectSyncEditsAcrossTakes(state),
            loopNewClips: selectLoopNewClipsEnabled(state),
            splitTransitionEnabled: selectSplitTransitionEnabled(state),
            splitTransitionMode: selectSplitTransitionMode(state),
            splitTransitionDurationUnit: selectSplitTransitionDurationUnit(state),
            splitTransitionDurationSec: selectSplitTransitionDurationSec(state),
            splitTransitionDurationPercent: selectSplitTransitionDurationPercent(state),
            splitTransitionCurve: selectSplitTransitionCurve(state),
            splitTransitionOverlapCrossfade: selectSplitTransitionOverlapCrossfade(state),
            snapEnabled: selectSnapEnabled(state),
            timelineSnap: selectTimelineSnap(state),
            tempoMapVisible: selectTempoMapVisible(state),
            primaryTimeUnit: selectPrimaryTimeUnit(state),
            secondaryTimeUnit: selectSecondaryTimeUnit(state),
            rulerLabelSpacingPx: selectRulerLabelSpacingPx(state),
            playheadTimePlacement: selectPlayheadTimePlacement(state),
            // 【旧字段继续写】旧后端 / 旧前端只认它；取值按放置策略派生，
            // 两边读到的语义才不会互相矛盾。
            showPlayheadTimeInTrackHeader:
                resolvePlayheadTimePlacement(selectPlayheadTimePlacement(state)) === "trackHeader",
            paramEditorSyncTimeline: selectParamEditorSyncTimeline(state),
            paramEditorTimelineClickSelectTrack:
                selectParamEditorTimelineClickSelectTrackEnabled(state),
            pitchSnap: selectPitchSnapEnabled(state),
            pitchSnapUnit: selectPitchSnapUnit(state),
            pitchSnapScale: selectPitchSnapScale(state),
            pitchSnapToleranceCents: selectPitchSnapToleranceCents(state),
            paramBlockFollowPitch: selectParamBlockFollowPitch(state),
            alwaysShowParamBlocks: selectAlwaysShowParamBlocks(state),
            scaleHighlightMode: selectScaleHighlightMode(state),
            ignoreGrouping: selectIgnoreGrouping(state),
            rippleEnabled: selectRippleEnabled(state),
            // 磁盘上仍然写"方向"而不是"生效模式"：关闭时也要记住用户上次选的方向，
            // 否则重启后打开开关会莫名其妙回到"按轨道"。
            rippleMode: selectRippleScope(state),
            playheadZoom: selectPlayheadZoomEnabled(state),
            autoScroll: selectAutoScrollEnabled(state),
            autoScrollMode: selectAutoScrollMode(state),
            paramEditorSeekPlayhead: selectParamEditorSeekPlayheadEnabled(state),
            showClipboardPreview: selectShowClipboardPreview(state),
            showParamValuePopup: selectShowParamValuePopup(state),
            showClipPitchOverlay: selectShowClipPitchOverlay(state),
            reaperAutoTakePitchWrite: selectReaperAutoTakePitchWrite(state),
            paramAxisUnits: selectParamAxisUnits(state),
            paramAxisDirections: selectParamAxisDirections(state),
            lastProjectSaveFormat: selectProject(state).lastSaveFormat,
            lockParamLines: selectLockParamLinesEnabled(state),
            metronomeEnabled: selectMetronomeEnabled(state),
            metronomeGain: selectMetronomeGain(state),
            metronomeMode: selectMetronomeMode(state),
            metronomeAccent: selectMetronomeAccent(state),
            metronomeSound: selectMetronomeSound(state),
            silenceDetectOptions: selectSilenceDetectOptions(state),
            search: selectSearchSettings(state),
            fileBrowser: selectFileBrowserView(state),
            fileBrowserFavorites: selectFileBrowserFavorites(state),
            folderImport: selectFolderImportOptions(state),
            quickSearchAutoNormalize: selectQuickSearchAutoNormalizeEnabled(state),
            saveUndoHistoryByDefault: selectSaveUndoHistoryByDefault(state),
            visibleReferenceRootTrackIds: selectVisibleReferenceRootTrackIds(state),
            defaultStretchAlgorithm: selectDefaultStretchAlgorithm(state),
            defaultHifiganMelStretch: selectDefaultHifiganMelStretch(state),
            ortEp: selectOrtEp(state),
            ortDeviceKey: selectOrtDeviceKey(state),
            autoBackgroundRender: selectAutoBackgroundRender(state),
            renderCache: selectRenderCache(state),
            channelImportPolicy: selectChannelImportPolicy(state),
            penInput: selectPenInput(state),
            selectDragDirection: selectSelectDragDirection(state),
            drawDragDirection: selectDrawDragDirection(state),

            lineVibratoDragDirection: selectLineVibratoDragDirection(state),
            // 参数编辑器上次使用的工具族（`select` / `draw` / `line` / `vibrato`；
            // 不含 block，块是选择族子模式）。与拖动方向同属"本地记忆"。
            paramEditorTool: selectToolMode(state),
            // 选择族当前 / 上次子模式；与工具族分开存，Tab 才能恢复上次的 range/block。
            paramEditorSelectionMode: selectSelectToolMode(state),
            smoothnessPercent: selectEdgeSmoothnessPercent(state),
            customScalePresets: selectCustomScalePresets(state),
            // `null` 在线上格式里表示"没设过"，因此转成 `undefined` 让字段整个
            // 缺席，而不是写一个 `null` 回去（后端那两个字段是 Option<f64>，
            // 但缺席更贴合"用户从没调过"的语义）。
            vibratoPresets: selectVibratoPresets(state),
            activeVibratoPresetId: selectActiveVibratoPresetId(state),
            vibratoBaseline: selectVibratoBaseline(state),
            disabledVibratoPresetIds: selectDisabledVibratoPresetIds(state),
            builtinVibratoPresetOrder: selectBuiltinVibratoPresetOrder(state),
        });
    },
);
