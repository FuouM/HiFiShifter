/**
 * Session fields the timeline panel reads, as memoized bundles built from the
 * per-field session selectors.
 *
 * - `selectTimelineSession`: what the panel subscribes to (`s`).
 * - `selectTimelineLiveSession`: what `sessionRef` and the gesture helpers read
 *   synchronously; a superset of the subscription.
 */
import {
    createFieldBundleSelector,
    type FieldBundle,
} from "../../../../features/session/selectors/sessionRoot";
import {
    selectBeats,
    selectBpm,
    selectClipFormantStatus,
    selectClips,
    selectDisabledGroupIds,
    selectGrid,
    selectProject,
    selectProjectSec,
    selectTempoMap,
    selectTracks,
} from "../../../../features/session/selectors/document";
import {
    selectAutoCrossfadeEnabled,
    selectAutoScrollEnabled,
    selectAutoScrollMode,
    selectClipFormantToolWindow,
    selectIgnoreGrouping,
    selectLockParamLinesEnabled,
    selectParamEditorSyncTimeline,
    selectParamEditorTimelineClickSelectTrackEnabled,
    selectPlayheadZoomEnabled,
    selectPrimaryTimeUnit,
    selectRippleEnabled,
    selectRippleScope,
    selectRulerLabelSpacingPx,
    selectSecondaryTimeUnit,
    selectShowAllTakes,
    selectShowPlayheadTimeInTrackHeader,
    selectSnapEnabled,
    selectTempoMapVisible,
    selectTimelineSnap,
    selectToolMode,
} from "../../../../features/session/selectors/editorPrefs";
import { selectCustomScalePresets } from "../../../../features/session/selectors/presets";
import {
    selectClipSelectionIds,
    selectMultiSelectedClipIds,
    selectMultiSelectionIntentional,
    selectPrimaryClipId,
    selectSelectedClipId,
    selectSelectedTrackId,
} from "../../../../features/session/selectors/selection";
import {
    selectPendingPlayheadRevealSec,
    selectPlaybackRateVersion,
    selectPlayheadSec,
} from "../../../../features/session/selectors/transport";

/**
 * Panel subscription fields. The list is kept apart from the parameter editor's
 * (`pianoRoll/panel/panelSessionSubscription.ts`); see `timelineSessionEqual` for
 * which keys do not trigger a re-render.
 */
const timelineSessionFields = {
    autoCrossfadeEnabled: selectAutoCrossfadeEnabled,
    showAllTakes: selectShowAllTakes,
    autoScrollEnabled: selectAutoScrollEnabled,
    autoScrollMode: selectAutoScrollMode,
    beats: selectBeats,
    bpm: selectBpm,
    clips: selectClips,
    clipFormantStatus: selectClipFormantStatus,
    clipFormantToolWindow: selectClipFormantToolWindow,
    customScalePresets: selectCustomScalePresets,
    grid: selectGrid,
    snapEnabled: selectSnapEnabled,
    timelineSnap: selectTimelineSnap,
    playheadSec: selectPlayheadSec,
    pendingPlayheadRevealSec: selectPendingPlayheadRevealSec,
    playheadZoomEnabled: selectPlayheadZoomEnabled,
    paramEditorSyncTimeline: selectParamEditorSyncTimeline,
    projectSec: selectProjectSec,
    paramEditorTimelineClickSelectTrackEnabled: selectParamEditorTimelineClickSelectTrackEnabled,
    primaryTimeUnit: selectPrimaryTimeUnit,
    playbackRateVersion: selectPlaybackRateVersion,
    project: selectProject,
    rulerLabelSpacingPx: selectRulerLabelSpacingPx,
    secondaryTimeUnit: selectSecondaryTimeUnit,
    selectedClipId: selectSelectedClipId,
    selectedTrackId: selectSelectedTrackId,
    multiSelectionIntentional: selectMultiSelectionIntentional,
    showPlayheadTimeInTrackHeader: selectShowPlayheadTimeInTrackHeader,
    tempoMap: selectTempoMap,
    tempoMapVisible: selectTempoMapVisible,
    tracks: selectTracks,
};

/** The panel's session subscription (`s`). */
export type TimelineSessionSlice = FieldBundle<typeof timelineSessionFields>;

export const selectTimelineSession = createFieldBundleSelector(timelineSessionFields);

const timelineLiveSessionFields = {
    ...timelineSessionFields,
    disabledGroupIds: selectDisabledGroupIds,
    ignoreGrouping: selectIgnoreGrouping,
    lockParamLinesEnabled: selectLockParamLinesEnabled,
    multiSelectedClipIds: selectMultiSelectedClipIds,
    rippleEnabled: selectRippleEnabled,
    rippleScope: selectRippleScope,
};

/** The session view behind `sessionRef`: read synchronously by gesture handlers. */
export type TimelineLiveSession = FieldBundle<typeof timelineLiveSessionFields>;

export const selectTimelineLiveSession = createFieldBundleSelector(timelineLiveSessionFields);

/** The session fields `TimelineKernelView` subscribes to. */
export const selectTimelineKernelViewSession = createFieldBundleSelector({
    tracks: selectTracks,
    clips: selectClips,
    projectSec: selectProjectSec,
    bpm: selectBpm,
    beats: selectBeats,
    grid: selectGrid,
    primaryTimeUnit: selectPrimaryTimeUnit,
    secondaryTimeUnit: selectSecondaryTimeUnit,
    rulerLabelSpacingPx: selectRulerLabelSpacingPx,
    timelineSnap: selectTimelineSnap,
    tempoMap: selectTempoMap,
    playheadZoomEnabled: selectPlayheadZoomEnabled,
    selectedClipIds: selectClipSelectionIds,
    primaryClipId: selectPrimaryClipId,
    selectedClipId: selectSelectedClipId,
    multiSelectedClipIds: selectMultiSelectedClipIds,
});

/**
 * The session fields `useTimelineClipActions` subscribes to. Its host (`TimelinePanel`)
 * already re-renders on `clips` through `selectTimelineSession`.
 */
export const selectClipActionsSession = createFieldBundleSelector({
    clips: selectClips,
    multiSelectedClipIds: selectMultiSelectedClipIds,
    selectedClipId: selectSelectedClipId,
    toolMode: selectToolMode,
});
