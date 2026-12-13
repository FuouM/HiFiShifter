/** Editor preferences and tool state (persisted UI settings, tool modes, snapping, display options). Every read of these session fields goes through here. */
import { createFieldBundleSelector, type SessionRoot } from "./sessionRoot";

export const selectToolMode = (state: SessionRoot) => state.session.toolMode;
export const selectSelectToolMode = (state: SessionRoot) => state.session.selectToolMode;
export const selectDrawToolMode = (state: SessionRoot) => state.session.drawToolMode;
export const selectEditParam = (state: SessionRoot) => state.session.editParam;
export const selectPrimaryTimeUnit = (state: SessionRoot) => state.session.primaryTimeUnit;
export const selectSecondaryTimeUnit = (state: SessionRoot) => state.session.secondaryTimeUnit;
export const selectRulerLabelSpacingPx = (state: SessionRoot) => state.session.rulerLabelSpacingPx;
export const selectPlayheadTimePlacement = (state: SessionRoot) =>
    state.session.playheadTimePlacement;
export const selectShowPlayheadTimeInTrackHeader = (state: SessionRoot) =>
    state.session.showPlayheadTimeInTrackHeader;
export const selectParamEditorSyncTimeline = (state: SessionRoot) =>
    state.session.paramEditorSyncTimeline;
export const selectParamEditorSeekPlayheadEnabled = (state: SessionRoot) =>
    state.session.paramEditorSeekPlayheadEnabled;
export const selectParamEditorTimelineClickSelectTrackEnabled = (state: SessionRoot) =>
    state.session.paramEditorTimelineClickSelectTrackEnabled;
export const selectAutoCrossfadeEnabled = (state: SessionRoot) =>
    state.session.autoCrossfadeEnabled;
export const selectShowAllTakes = (state: SessionRoot) => state.session.showAllTakes;
export const selectSyncEditsAcrossTakes = (state: SessionRoot) =>
    state.session.syncEditsAcrossTakes;
export const selectLoopNewClipsEnabled = (state: SessionRoot) => state.session.loopNewClipsEnabled;
export const selectSplitTransitionEnabled = (state: SessionRoot) =>
    state.session.splitTransitionEnabled;
export const selectSplitTransitionMode = (state: SessionRoot) => state.session.splitTransitionMode;
export const selectSplitTransitionDurationUnit = (state: SessionRoot) =>
    state.session.splitTransitionDurationUnit;
export const selectSplitTransitionDurationSec = (state: SessionRoot) =>
    state.session.splitTransitionDurationSec;
export const selectSplitTransitionDurationPercent = (state: SessionRoot) =>
    state.session.splitTransitionDurationPercent;
export const selectSplitTransitionCurve = (state: SessionRoot) =>
    state.session.splitTransitionCurve;
export const selectSplitTransitionOverlapCrossfade = (state: SessionRoot) =>
    state.session.splitTransitionOverlapCrossfade;
export const selectSnapEnabled = (state: SessionRoot) => state.session.snapEnabled;
export const selectTimelineSnap = (state: SessionRoot) => state.session.timelineSnap;
export const selectTempoMapVisible = (state: SessionRoot) => state.session.tempoMapVisible;
export const selectPitchSnapEnabled = (state: SessionRoot) => state.session.pitchSnapEnabled;
export const selectPitchSnapUnit = (state: SessionRoot) => state.session.pitchSnapUnit;
export const selectPitchSnapScale = (state: SessionRoot) => state.session.pitchSnapScale;
export const selectPitchSnapToleranceCents = (state: SessionRoot) =>
    state.session.pitchSnapToleranceCents;
export const selectParamBlockFollowPitch = (state: SessionRoot) =>
    state.session.paramBlockFollowPitch;
export const selectAlwaysShowParamBlocks = (state: SessionRoot) =>
    state.session.alwaysShowParamBlocks;
export const selectScaleHighlightMode = (state: SessionRoot) => state.session.scaleHighlightMode;
export const selectPlayheadZoomEnabled = (state: SessionRoot) => state.session.playheadZoomEnabled;
export const selectAutoScrollEnabled = (state: SessionRoot) => state.session.autoScrollEnabled;
export const selectAutoScrollMode = (state: SessionRoot) => state.session.autoScrollMode;
export const selectIgnoreGrouping = (state: SessionRoot) => state.session.ignoreGrouping;
export const selectRippleEnabled = (state: SessionRoot) => state.session.rippleEnabled;
export const selectRippleScope = (state: SessionRoot) => state.session.rippleScope;
export const selectShowClipboardPreview = (state: SessionRoot) =>
    state.session.showClipboardPreview;
export const selectShowParamValuePopup = (state: SessionRoot) => state.session.showParamValuePopup;
export const selectShowClipPitchOverlay = (state: SessionRoot) =>
    state.session.showClipPitchOverlay;
export const selectReaperAutoTakePitchWrite = (state: SessionRoot) =>
    state.session.reaperAutoTakePitchWrite;
export const selectParamAxisUnits = (state: SessionRoot) => state.session.paramAxisUnits;
export const selectParamAxisDirections = (state: SessionRoot) => state.session.paramAxisDirections;
export const selectSelectDragDirection = (state: SessionRoot) => state.session.selectDragDirection;
export const selectDrawDragDirection = (state: SessionRoot) => state.session.drawDragDirection;
export const selectLineVibratoDragDirection = (state: SessionRoot) =>
    state.session.lineVibratoDragDirection;
export const selectEdgeSmoothnessPercent = (state: SessionRoot) =>
    state.session.edgeSmoothnessPercent;
export const selectLockParamLinesEnabled = (state: SessionRoot) =>
    state.session.lockParamLinesEnabled;
export const selectMetronomeEnabled = (state: SessionRoot) => state.session.metronomeEnabled;
export const selectMetronomeGain = (state: SessionRoot) => state.session.metronomeGain;
export const selectMetronomeMode = (state: SessionRoot) => state.session.metronomeMode;
export const selectMetronomeSound = (state: SessionRoot) => state.session.metronomeSound;
export const selectMetronomeAccent = (state: SessionRoot) => state.session.metronomeAccent;
export const selectSilenceDetectOptions = (state: SessionRoot) =>
    state.session.silenceDetectOptions;
export const selectSearchSettings = (state: SessionRoot) => state.session.searchSettings;
export const selectSearchSettingsDialogOpen = (state: SessionRoot) =>
    state.session.searchSettingsDialogOpen;
export const selectQuickSearchAutoNormalizeEnabled = (state: SessionRoot) =>
    state.session.quickSearchAutoNormalizeEnabled;
export const selectSaveUndoHistoryByDefault = (state: SessionRoot) =>
    state.session.saveUndoHistoryByDefault;
export const selectVisibleReferenceRootTrackIds = (state: SessionRoot) =>
    state.session.visibleReferenceRootTrackIds;
export const selectDefaultStretchAlgorithm = (state: SessionRoot) =>
    state.session.defaultStretchAlgorithm;
export const selectDefaultHifiganMelStretch = (state: SessionRoot) =>
    state.session.defaultHifiganMelStretch;
export const selectOrtEp = (state: SessionRoot) => state.session.ortEp;
export const selectOrtDeviceKey = (state: SessionRoot) => state.session.ortDeviceKey;
export const selectAutoBackgroundRender = (state: SessionRoot) =>
    state.session.autoBackgroundRender;
export const selectRenderCache = (state: SessionRoot) => state.session.renderCache;
export const selectChannelImportPolicy = (state: SessionRoot) => state.session.channelImportPolicy;
export const selectPenInput = (state: SessionRoot) => state.session.penInput;
export const selectVslibAvailable = (state: SessionRoot) => state.session.vslibAvailable;
export const selectClipFormantToolWindow = (state: SessionRoot) =>
    state.session.clipFormantToolWindow;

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
