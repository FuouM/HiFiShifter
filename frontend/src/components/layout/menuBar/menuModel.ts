/**
 * Pure model of the main menu bar: the session subset the menus read, the
 * enabled/checked predicates, and the parameter-dependent dialog defaults.
 * No React, no dispatch — menu builders and MenuBar consume these.
 */
import type { RootState } from "../../../app/store";
import type { SessionState } from "../../../features/session/sessionSlice/types";
import type { TimeUnit } from "../../../features/session/sessionTypes";
import type { ScaleLike } from "../../../utils/musicalScales";
import { scaleChangesInRange, scaleLikeEquals } from "../../../utils/tempoMap";
import {
    isChildPitchOffsetCentsParam,
    isChildPitchOffsetDegreesParam,
} from "../pianoRoll/childPitchOffsetParams";
import { isDynParam } from "../pianoRoll/paramRanges";
import {
    selectAutoBackgroundRender,
    selectDefaultHifiganMelStretch,
    selectDefaultStretchAlgorithm,
    selectEdgeSmoothnessPercent,
    selectEditParam,
    selectOrtDeviceKey,
    selectOrtEp,
    selectPitchSnapToleranceCents,
    selectPrimaryTimeUnit,
    selectSearchSettingsDialogOpen,
    selectSecondaryTimeUnit,
    selectShowAllTakes,
    selectShowClipPitchOverlay,
    selectShowClipboardPreview,
    selectShowParamValuePopup,
    selectSyncEditsAcrossTakes,
    selectTempoMapVisible,
    selectToolMode,
} from "../../../features/session/selectors/editorPrefs";
import {
    selectHistoryRedoDepth,
    selectHistoryUndoDepth,
} from "../../../features/session/selectors/editPipeline";
import {
    selectMultiSelectedClipIds,
    selectParamSelectionActive,
    selectSelectedClipId,
    selectSelectedTrackId,
    selectSelectionContext,
} from "../../../features/session/selectors/selection";
import {
    selectProject,
    selectProjectSec,
    selectTempoMap,
    selectTracks,
} from "../../../features/session/selectors/document";

/** Session fields the menu bar consumes. */
export type MenuBarSession = Pick<
    SessionState,
    | "autoBackgroundRender"
    | "defaultHifiganMelStretch"
    | "defaultStretchAlgorithm"
    | "edgeSmoothnessPercent"
    | "editParam"
    | "historyRedoDepth"
    | "historyUndoDepth"
    | "multiSelectedClipIds"
    | "ortDeviceKey"
    | "ortEp"
    | "paramSelectionActive"
    | "pitchSnapToleranceCents"
    | "primaryTimeUnit"
    | "project"
    | "projectSec"
    | "searchSettingsDialogOpen"
    | "secondaryTimeUnit"
    | "selectedClipId"
    | "selectedTrackId"
    | "selectionContext"
    | "showAllTakes"
    | "showClipboardPreview"
    | "showParamValuePopup"
    | "showClipPitchOverlay"
    | "syncEditsAcrossTakes"
    | "tempoMap"
    | "tempoMapVisible"
    | "toolMode"
    | "tracks"
>;

/** MenuBar 实际消费的 session 字段子集（配合 shallowEqual 阻断播放轮询的重渲染）。
 *  新增消费字段时必须同步补充到这里。 */
export const selectMenuBarSession = (state: RootState): MenuBarSession => {
    return {
        autoBackgroundRender: selectAutoBackgroundRender(state),
        defaultHifiganMelStretch: selectDefaultHifiganMelStretch(state),
        defaultStretchAlgorithm: selectDefaultStretchAlgorithm(state),
        edgeSmoothnessPercent: selectEdgeSmoothnessPercent(state),
        editParam: selectEditParam(state),
        historyRedoDepth: selectHistoryRedoDepth(state),
        historyUndoDepth: selectHistoryUndoDepth(state),
        multiSelectedClipIds: selectMultiSelectedClipIds(state),
        ortDeviceKey: selectOrtDeviceKey(state),
        ortEp: selectOrtEp(state),
        paramSelectionActive: selectParamSelectionActive(state),
        pitchSnapToleranceCents: selectPitchSnapToleranceCents(state),
        primaryTimeUnit: selectPrimaryTimeUnit(state),
        project: selectProject(state),
        projectSec: selectProjectSec(state),
        searchSettingsDialogOpen: selectSearchSettingsDialogOpen(state),
        secondaryTimeUnit: selectSecondaryTimeUnit(state),
        selectedClipId: selectSelectedClipId(state),
        selectedTrackId: selectSelectedTrackId(state),
        selectionContext: selectSelectionContext(state),
        showAllTakes: selectShowAllTakes(state),
        showClipboardPreview: selectShowClipboardPreview(state),
        showParamValuePopup: selectShowParamValuePopup(state),
        showClipPitchOverlay: selectShowClipPitchOverlay(state),
        syncEditsAcrossTakes: selectSyncEditsAcrossTakes(state),
        tempoMap: selectTempoMap(state),
        tempoMapVisible: selectTempoMapVisible(state),
        toolMode: selectToolMode(state),
        tracks: selectTracks(state),
    };
};

/** Radio-like menu label: filled dot when active. */
export const withCheck = (active: boolean, label: string) => `${active ? "●" : "○"} ${label}`;

export function timeUnitLabelKey(unit: TimeUnit): string {
    switch (unit) {
        case "barBeats":
            return "time_unit_bar_beats";
        case "barDivisions":
            return "time_unit_bar_divisions";
        case "seconds":
            return "time_unit_seconds";
        case "clock":
            return "time_unit_clock";
    }
}

export const STRETCH_ALGORITHMS = ["linear", "signalsmith", "soundtouch"] as const;
export type StretchAlgorithm = (typeof STRETCH_ALGORITHMS)[number];

export function stretchAlgorithmLabelKey(value: StretchAlgorithm): string {
    switch (value) {
        case "linear":
            return "stretch_option_linear";
        case "signalsmith":
            return "stretch_option_signalsmith";
        case "soundtouch":
        default:
            return "stretch_option_soundtouch";
    }
}

/** Track menu: "remove selected track" is possible. */
export function canRemoveSelectedTrack(
    s: Pick<MenuBarSession, "selectedTrackId" | "tracks">,
): boolean {
    if (!s.selectedTrackId) return false;
    // 只剩最后一个根轨道时，禁止删除根轨道
    const lastRoot = s.tracks.filter((track) => !track.parentId).length <= 1;
    const selectedIsRoot = !s.tracks.find((track) => track.id === s.selectedTrackId)?.parentId;
    return !(lastRoot && selectedIsRoot);
}

/** "Set to value" dialog default for the parameter being edited. */
export function setToDefaultValue(editParam: string): number {
    if (editParam === "pitch") return 60;
    if (isChildPitchOffsetCentsParam(editParam) || isChildPitchOffsetDegreesParam(editParam)) {
        return 0;
    }
    return editParam === "volume" || isDynParam(editParam) ? 1 : 0;
}

/** Quantize dialogs: default unit for the parameter being edited. */
export function quantizeDefaultUnit(editParam: string): number {
    if (isChildPitchOffsetCentsParam(editParam)) return 100;
    if (isChildPitchOffsetDegreesParam(editParam)) return 1;
    switch (editParam) {
        case "volume":
        case "dyn":
        case "dyn_edit":
            return 0.05;
        case "formant_shift_cents":
            return 100;
        case "breath_gain":
        case "hifigan_tension":
        case "hifigan_growl":
            return 0.05;
        case "pan":
            return 0.1;
        case "breathiness":
            return 250;
        default:
            return 1;
    }
}

export interface PianoRollSelectionRange {
    startFrame: number;
    frameCount: number;
    framePeriodMs: number;
}

/**
 * “工程音阶”选项受 Tempo Map 影响：选区（无选区时整个工程）内存在“与工程音阶
 * 不同”的音阶变化（或管辖范围起点的变化与工程音阶不同）时为真 —— 变化点音阶
 * 等于工程音阶时选区并未真正受到影响。
 */
export function tempoMapAffectsProjectScale(
    s: Pick<MenuBarSession, "tempoMap" | "projectSec" | "project">,
    selection: PianoRollSelectionRange | null,
): boolean {
    if (!s.tempoMap) return false;
    const startSec = selection ? (selection.startFrame * selection.framePeriodMs) / 1000 : 0;
    const endSec = selection
        ? ((selection.startFrame + Math.max(0, selection.frameCount)) * selection.framePeriodMs) /
          1000
        : Math.max(1, s.projectSec);
    const projectScale: ScaleLike | null =
        s.project.useCustomScale && s.project.customScale
            ? s.project.customScale.notes
            : s.project.baseScale;
    const changes = scaleChangesInRange(s.tempoMap, startSec, endSec);
    if (changes.length === 0) return false;
    return !changes.every((c) => scaleLikeEquals(c.scale, projectScale));
}
