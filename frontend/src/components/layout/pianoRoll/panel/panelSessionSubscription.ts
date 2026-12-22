/**
 * 面板的会话订阅口径：订阅字段表 + 高频字段剔除表 + 引用比较器。
 *
 * 【为什么单独成文件】usePianoRollPanelModel 已在超大文件预算内（见
 * tests/fileSizeBudget.test.ts），这块与模型主体无关的纯订阅口径先搬出来。
 */
import {
    createFieldBundleSelector,
    type FieldBundle,
} from "../../../../features/session/selectors/sessionRoot";
import {
    selectBeats,
    selectBpm,
    selectClipPitchCurves,
    selectClips,
    selectGrid,
    selectProject,
    selectProjectSec,
    selectTempoMap,
    selectTracks,
} from "../../../../features/session/selectors/document";
import {
    selectHistoryRedoDepth,
    selectHistoryUndoDepth,
    selectParamsEpoch,
} from "../../../../features/session/selectors/editPipeline";
import {
    selectAlwaysShowParamBlocks,
    selectDrawDragDirection,
    selectDrawToolMode,
    selectLineVibratoDragDirection,
    selectSelectDragDirection,
    selectEdgeSmoothnessPercent,
    selectEditParam,
    selectLockParamLinesEnabled,
    selectMidiEditorSettings,
    selectParamAxisDirections,
    selectParamAxisUnits,
    selectParamBlockFollowPitch,
    selectParamEditorSeekPlayheadEnabled,
    selectParamEditorSyncTimeline,
    selectPitchSnapEnabled,
    selectPitchSnapToleranceCents,
    selectPitchSnapUnit,
    selectPlayheadZoomEnabled,
    selectPrimaryTimeUnit,
    selectReaperAutoTakePitchWrite,
    selectRulerLabelSpacingPx,
    selectScaleHighlightMode,
    selectSecondaryTimeUnit,
    selectSelectToolMode,
    selectShowClipPitchOverlay,
    selectShowClipboardPreview,
    selectShowParamValuePopup,
    selectSnapEnabled,
    selectTempoMapVisible,
    selectTimelineSnap,
    selectToolMode,
    selectVisibleReferenceRootTrackIds,
    selectVslibAvailable,
} from "../../../../features/session/selectors/editorPrefs";
import { selectCustomScalePresets } from "../../../../features/session/selectors/presets";
import {
    selectMultiSelectedClipIds,
    selectParamSelectionActive,
    selectPendingParamSelectionRestore,
    selectSelectedClipId,
    selectSelectedTrackId,
} from "../../../../features/session/selectors/selection";
import { selectPlayheadSec } from "../../../../features/session/selectors/transport";

/** 空选中集合的共享实例：避免每次渲染换引用让 `paramBlockSpec` 的 memo 白跑一次。 */
export const EMPTY_BLOCK_ID_SET: ReadonlySet<string> = new Set<string>();

/**
 * The session fields the panel model reads (`s`, and `sLive` in pointer handlers).
 * The panel subscribes to exactly these; other session changes do not re-render it.
 */
const pianoRollSessionFields = {
    alwaysShowParamBlocks: selectAlwaysShowParamBlocks,
    beats: selectBeats,
    bpm: selectBpm,
    clipPitchCurves: selectClipPitchCurves,
    clips: selectClips,
    customScalePresets: selectCustomScalePresets,
    drawToolMode: selectDrawToolMode,
    edgeSmoothnessPercent: selectEdgeSmoothnessPercent,
    editParam: selectEditParam,
    grid: selectGrid,
    historyRedoDepth: selectHistoryRedoDepth,
    historyUndoDepth: selectHistoryUndoDepth,
    lockParamLinesEnabled: selectLockParamLinesEnabled,
    midiEditor: selectMidiEditorSettings,
    multiSelectedClipIds: selectMultiSelectedClipIds,
    paramAxisDirections: selectParamAxisDirections,
    paramAxisUnits: selectParamAxisUnits,
    paramBlockFollowPitch: selectParamBlockFollowPitch,
    paramEditorSeekPlayheadEnabled: selectParamEditorSeekPlayheadEnabled,
    paramEditorSyncTimeline: selectParamEditorSyncTimeline,
    paramSelectionActive: selectParamSelectionActive,
    paramsEpoch: selectParamsEpoch,
    pendingParamSelectionRestore: selectPendingParamSelectionRestore,
    pitchSnapEnabled: selectPitchSnapEnabled,
    pitchSnapToleranceCents: selectPitchSnapToleranceCents,
    pitchSnapUnit: selectPitchSnapUnit,
    playheadSec: selectPlayheadSec,
    playheadZoomEnabled: selectPlayheadZoomEnabled,
    primaryTimeUnit: selectPrimaryTimeUnit,
    project: selectProject,
    projectSec: selectProjectSec,
    reaperAutoTakePitchWrite: selectReaperAutoTakePitchWrite,
    rulerLabelSpacingPx: selectRulerLabelSpacingPx,
    scaleHighlightMode: selectScaleHighlightMode,
    secondaryTimeUnit: selectSecondaryTimeUnit,
    selectToolMode: selectSelectToolMode,
    selectedClipId: selectSelectedClipId,
    selectedTrackId: selectSelectedTrackId,
    showClipPitchOverlay: selectShowClipPitchOverlay,
    showClipboardPreview: selectShowClipboardPreview,
    showParamValuePopup: selectShowParamValuePopup,
    snapEnabled: selectSnapEnabled,
    tempoMap: selectTempoMap,
    tempoMapVisible: selectTempoMapVisible,
    timelineSnap: selectTimelineSnap,
    toolMode: selectToolMode,
    selectDragDirection: selectSelectDragDirection,
    drawDragDirection: selectDrawDragDirection,
    lineVibratoDragDirection: selectLineVibratoDragDirection,
    tracks: selectTracks,
    visibleReferenceRootTrackIds: selectVisibleReferenceRootTrackIds,
    vslibAvailable: selectVslibAvailable,
};

export type PianoRollSession = FieldBundle<typeof pianoRollSessionFields>;

export const selectPianoRollSession = createFieldBundleSelector(pianoRollSessionFields);

/**
 * 高频会话字段：它们由 `PianoRollPlayheadBridge` 单独订阅，面板主体不因它们重渲染。
 *
 * 【为什么必须从面板选择器里剔除】`playheadSec` 在播放时约 30Hz 更新；
 * 面板有数百个 hook / 子组件，若随每次轮询重渲染，60Hz 的光标与自动滚屏会被 React
 * 提交拖慢。这里只忽略它，其余会话字段仍按引用浅比较。（`runtime` 与
 * `playheadSampledAtMs` 不在订阅字段表里，本来就不会触发重渲染。）
 */
const PIANO_ROLL_VOLATILE_SESSION_KEYS = new Set<keyof PianoRollSession>(["playheadSec"]);

export function pianoRollSessionEqual(left: PianoRollSession, right: PianoRollSession): boolean {
    if (left === right) return true;
    for (const key of Object.keys(left) as Array<keyof PianoRollSession>) {
        if (PIANO_ROLL_VOLATILE_SESSION_KEYS.has(key)) continue;
        if (left[key] !== right[key]) return false;
    }
    return true;
}
