/** Editor preferences and tool state (persisted UI settings, tool modes, snapping, display options). Every read of these session fields goes through here. */
import { createFieldBundleSelector, type SessionRoot } from "./sessionRoot";

export const selectToolMode = (state: SessionRoot) => state.paramEditorPrefs.toolMode;
export const selectSelectToolMode = (state: SessionRoot) => state.paramEditorPrefs.selectToolMode;
export const selectDrawToolMode = (state: SessionRoot) => state.paramEditorPrefs.drawToolMode;
export const selectEditParam = (state: SessionRoot) => state.paramEditorPrefs.editParam;
export const selectPrimaryTimeUnit = (state: SessionRoot) => state.timelinePrefs.primaryTimeUnit;
export const selectSecondaryTimeUnit = (state: SessionRoot) =>
    state.timelinePrefs.secondaryTimeUnit;
export const selectRulerLabelSpacingPx = (state: SessionRoot) =>
    state.timelinePrefs.rulerLabelSpacingPx;
export const selectPlayheadTimePlacement = (state: SessionRoot) =>
    state.timelinePrefs.playheadTimePlacement;
export const selectShowPlayheadTimeInTrackHeader = (state: SessionRoot) =>
    state.timelinePrefs.showPlayheadTimeInTrackHeader;
export const selectParamEditorSyncTimeline = (state: SessionRoot) =>
    state.paramEditorPrefs.paramEditorSyncTimeline;
export const selectParamEditorSeekPlayheadEnabled = (state: SessionRoot) =>
    state.paramEditorPrefs.paramEditorSeekPlayheadEnabled;
export const selectParamEditorTimelineClickSelectTrackEnabled = (state: SessionRoot) =>
    state.paramEditorPrefs.paramEditorTimelineClickSelectTrackEnabled;
export const selectAutoCrossfadeEnabled = (state: SessionRoot) =>
    state.timelinePrefs.autoCrossfadeEnabled;
export const selectShowAllTakes = (state: SessionRoot) => state.timelinePrefs.showAllTakes;
export const selectSyncEditsAcrossTakes = (state: SessionRoot) =>
    state.timelinePrefs.syncEditsAcrossTakes;
export const selectLoopNewClipsEnabled = (state: SessionRoot) =>
    state.timelinePrefs.loopNewClipsEnabled;
export const selectSplitTransitionEnabled = (state: SessionRoot) =>
    state.timelinePrefs.splitTransitionEnabled;
export const selectSplitTransitionMode = (state: SessionRoot) =>
    state.timelinePrefs.splitTransitionMode;
export const selectSplitTransitionDurationUnit = (state: SessionRoot) =>
    state.timelinePrefs.splitTransitionDurationUnit;
export const selectSplitTransitionDurationSec = (state: SessionRoot) =>
    state.timelinePrefs.splitTransitionDurationSec;
export const selectSplitTransitionDurationPercent = (state: SessionRoot) =>
    state.timelinePrefs.splitTransitionDurationPercent;
export const selectSplitTransitionCurve = (state: SessionRoot) =>
    state.timelinePrefs.splitTransitionCurve;
export const selectSplitTransitionOverlapCrossfade = (state: SessionRoot) =>
    state.timelinePrefs.splitTransitionOverlapCrossfade;
export const selectSnapEnabled = (state: SessionRoot) => state.timelinePrefs.snapEnabled;
export const selectTimelineSnap = (state: SessionRoot) => state.timelinePrefs.timelineSnap;
export const selectMidiEditorSettings = (state: SessionRoot) => state.timelinePrefs.midiEditor;
export const selectTempoMapVisible = (state: SessionRoot) => state.timelinePrefs.tempoMapVisible;
export const selectPitchSnapEnabled = (state: SessionRoot) =>
    state.paramEditorPrefs.pitchSnapEnabled;
export const selectPitchSnapUnit = (state: SessionRoot) => state.paramEditorPrefs.pitchSnapUnit;
export const selectPitchSnapScale = (state: SessionRoot) => state.paramEditorPrefs.pitchSnapScale;
export const selectPitchSnapToleranceCents = (state: SessionRoot) =>
    state.paramEditorPrefs.pitchSnapToleranceCents;
export const selectParamBlockFollowPitch = (state: SessionRoot) =>
    state.paramEditorPrefs.paramBlockFollowPitch;
export const selectAlwaysShowParamBlocks = (state: SessionRoot) =>
    state.paramEditorPrefs.alwaysShowParamBlocks;
export const selectScaleHighlightMode = (state: SessionRoot) =>
    state.paramEditorPrefs.scaleHighlightMode;
export const selectPlayheadZoomEnabled = (state: SessionRoot) =>
    state.timelinePrefs.playheadZoomEnabled;
export const selectAutoScrollEnabled = (state: SessionRoot) =>
    state.timelinePrefs.autoScrollEnabled;
export const selectAutoScrollMode = (state: SessionRoot) => state.timelinePrefs.autoScrollMode;
export const selectIgnoreGrouping = (state: SessionRoot) => state.timelinePrefs.ignoreGrouping;
export const selectRippleEnabled = (state: SessionRoot) => state.timelinePrefs.rippleEnabled;
export const selectRippleScope = (state: SessionRoot) => state.timelinePrefs.rippleScope;
export const selectShowClipboardPreview = (state: SessionRoot) =>
    state.timelinePrefs.showClipboardPreview;
export const selectShowParamValuePopup = (state: SessionRoot) =>
    state.paramEditorPrefs.showParamValuePopup;
export const selectShowClipPitchOverlay = (state: SessionRoot) =>
    state.paramEditorPrefs.showClipPitchOverlay;
export const selectReaperAutoTakePitchWrite = (state: SessionRoot) =>
    state.paramEditorPrefs.reaperAutoTakePitchWrite;
export const selectParamAxisUnits = (state: SessionRoot) => state.paramEditorPrefs.paramAxisUnits;
export const selectParamAxisDirections = (state: SessionRoot) =>
    state.paramEditorPrefs.paramAxisDirections;
export const selectSelectDragDirection = (state: SessionRoot) =>
    state.paramEditorPrefs.selectDragDirection;
export const selectDrawDragDirection = (state: SessionRoot) =>
    state.paramEditorPrefs.drawDragDirection;
export const selectLineVibratoDragDirection = (state: SessionRoot) =>
    state.paramEditorPrefs.lineVibratoDragDirection;
export const selectEdgeSmoothnessPercent = (state: SessionRoot) =>
    state.paramEditorPrefs.edgeSmoothnessPercent;
export const selectLockParamLinesEnabled = (state: SessionRoot) =>
    state.paramEditorPrefs.lockParamLinesEnabled;
export const selectMetronomeEnabled = (state: SessionRoot) => state.appPrefs.metronomeEnabled;
export const selectMetronomeGain = (state: SessionRoot) => state.appPrefs.metronomeGain;
export const selectMetronomeMode = (state: SessionRoot) => state.appPrefs.metronomeMode;
export const selectMetronomeSound = (state: SessionRoot) => state.appPrefs.metronomeSound;
export const selectMetronomeAccent = (state: SessionRoot) => state.appPrefs.metronomeAccent;
export const selectSilenceDetectOptions = (state: SessionRoot) =>
    state.appPrefs.silenceDetectOptions;
export const selectSearchSettings = (state: SessionRoot) => state.appPrefs.searchSettings;
export const selectSearchSettingsDialogOpen = (state: SessionRoot) =>
    state.appPrefs.searchSettingsDialogOpen;
export const selectQuickSearchAutoNormalizeEnabled = (state: SessionRoot) =>
    state.appPrefs.quickSearchAutoNormalizeEnabled;
export const selectSaveUndoHistoryByDefault = (state: SessionRoot) =>
    state.appPrefs.saveUndoHistoryByDefault;
export const selectVisibleReferenceRootTrackIds = (state: SessionRoot) =>
    state.paramEditorPrefs.visibleReferenceRootTrackIds;
export const selectDefaultStretchAlgorithm = (state: SessionRoot) =>
    state.appPrefs.defaultStretchAlgorithm;
export const selectDefaultHifiganMelStretch = (state: SessionRoot) =>
    state.appPrefs.defaultHifiganMelStretch;
export const selectOrtEp = (state: SessionRoot) => state.appPrefs.ortEp;
export const selectOrtDeviceKey = (state: SessionRoot) => state.appPrefs.ortDeviceKey;
export const selectAutoBackgroundRender = (state: SessionRoot) =>
    state.appPrefs.autoBackgroundRender;
export const selectRenderCache = (state: SessionRoot) => state.appPrefs.renderCache;
export const selectChannelImportPolicy = (state: SessionRoot) => state.appPrefs.channelImportPolicy;
export const selectPenInput = (state: SessionRoot) => state.appPrefs.penInput;
export const selectVslibAvailable = (state: SessionRoot) => state.appPrefs.vslibAvailable;
export const selectClipFormantToolWindow = (state: SessionRoot) =>
    state.paramEditorPrefs.clipFormantToolWindow;

/** The three tool-mode fields, for helpers that resolve the active tool. */
export const selectToolModes = createFieldBundleSelector({
    toolMode: selectToolMode,
    selectToolMode: selectSelectToolMode,
    drawToolMode: selectDrawToolMode,
});

/** Tool modes plus the per-tool drag directions (`resolveDragDirection` input). */
export const selectDragDirectionScope = createFieldBundleSelector({
    toolMode: selectToolMode,
    drawToolMode: selectDrawToolMode,
    selectDragDirection: selectSelectDragDirection,
    drawDragDirection: selectDrawDragDirection,
    lineVibratoDragDirection: selectLineVibratoDragDirection,
});
