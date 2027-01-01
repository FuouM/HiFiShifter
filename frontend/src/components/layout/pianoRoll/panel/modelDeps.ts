/**
 * Captured-value types exposed by the panel model (generated file, do not hand-edit).
 * Breaks the type cycle model ← executors ← `Pick<model>` that degrades to `any`.
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/modelDeps.md
 */
import type { AppDispatch, RootState } from "../../../../app/store";
import type { PianoRollSession } from "./panelSessionSubscription";
import type { BaselineMode, VibratoPreset } from "../../../../features/vibrato/vibratoTypes";
import type { MessageKey } from "../../../../i18n/messages";
import type { ThemeMode } from "../../../../theme/AppThemeProvider";
import type { ProcessorParamDescriptor } from "../../../../types/api";
import type { ScaleLike } from "../../../../utils/musicalScales";
import type { TimelineAxis } from "../../renderKernel/timelineAxis";
import type {
    MutablePianoRollKernelData,
    PianoRollCurveLayer,
    PianoRollSelectionBandSpec,
} from "../kernel/host/pianoRollKernelData";
import type { PianoRollKernelHost } from "../kernel/host/pianoRollKernelHost";
import type { ParamAxisUnit } from "../paramAxisUnits";
import type { PanAxisDirections } from "../paramPan";
import type { ParamClipboardData } from "../paramClipboardMapping";
import type { FrameRange, ParamSelection } from "../paramSelection";
import type { ClipPitchOverlay } from "../clipPitchOverlay";
import type { ReferencePitchOverlay } from "../render";
import type { ParamMorphOverlay, ParamName, ParamViewSegment, ValueViewport } from "../types";
import type { PitchMidiExportDraft } from "../../pitchMidiExport/pitchMidiExportDraft";
import type { LiveEditOverride } from "../useLiveParamEditing";
import type { Dispatch, RefObject, SetStateAction } from "react";
import type { Store } from "redux";

/** 拆出去的执行体可以取用的模型字段（各自按需 `Pick`）。 */
export type ModelDeps = {
    activeVibratoPresetId: string;
    axisCanvasRef: RefObject<HTMLCanvasElement | null>;
    buildCurveLayers: (
        axis: TimelineAxis,
        frameView?: ParamViewSegment | null,
    ) => PianoRollCurveLayer[];
    buildSelectionBandSpec: (selection: ParamSelection | null) => PianoRollSelectionBandSpec | null;
    bumpRefreshToken: () => void;
    canvasRef: RefObject<HTMLCanvasElement | null>;
    childPitchHardDisableReason: string | null;
    clampViewport: (param: ParamName, v: ValueViewport) => ValueViewport;
    clipboardRef: RefObject<ParamClipboardData | null>;
    currentParamDefaultValue: number;
    currentParamQuantizeUnit: number;
    currentParamRange: { min: number; max: number } | undefined;
    clipPitchOverlays: ClipPitchOverlay[];
    dispatch: AppDispatch;
    editParam: string;
    editParamAxisUnit: ParamAxisUnit;
    dynamicProjectSec: number;
    effectiveProjectScale: ScaleLike;
    fontFamily: string;
    getCurrentViewportForScrollbar: (param: ParamName) => ValueViewport;
    getParamValueBoundsForScrollbar: (param: ParamName) => { min: number; max: number };
    handleEditOp: (op: string, data?: Record<string, unknown>) => Promise<void>;
    hostRef: RefObject<PianoRollKernelHost | null>;
    invalidate: () => void;
    kernelDataRef: RefObject<MutablePianoRollKernelData>;
    lastMirroredScrollTopRef: RefObject<number>;
    liveEditOverrideRef: RefObject<LiveEditOverride | null>;
    loudnessAnalysisPending: boolean;
    midiDialogOpenParamsRef: RefObject<{ editParam: string; toolMode: string }>;
    midiDialogSourceRef: RefObject<"reaperClipboard" | "paramEditor">;
    paramEditorRef: RefObject<HTMLDivElement | null>;
    paramMorphOverlays: ParamMorphOverlay[] | null;
    paramView: ParamViewSegment | null;
    paramAxisDirectionsRef: RefObject<PanAxisDirections>;
    paramViewRef: RefObject<ParamViewSegment | null>;
    paramViewsRef: RefObject<Record<string, ValueViewport>>;
    pitchDeltaToDegreeSteps: (basePitch: number, targetPitch: number, scale: ScaleLike) => number;
    pitchMidiExportDraft: PitchMidiExportDraft | null;
    pitchEnabled: boolean;
    pitchHardDisableReason: string | null;
    pitchViewRef: RefObject<ValueViewport>;
    prAxis: TimelineAxis;
    processorParamsRef: RefObject<ProcessorParamDescriptor[]>;
    projectScaleAtSec: (sec: number) => ScaleLike | undefined;
    pxPerSecRef: RefObject<number>;
    referencePitchOverlays: ReferencePitchOverlay[];
    refreshNow: () => Promise<void>;
    resolveScaleFromToken: (scaleToken: string, atSec?: number) => ScaleLike;
    resolvedVibratoPresets: VibratoPreset[];
    rootTrackId: string | null;
    s: PianoRollSession;
    scrollLeftRef: RefObject<number>;
    scrollerRef: RefObject<HTMLDivElement | null>;
    secSpanClipRect: (
        axis: TimelineAxis,
        startSec: number,
        endSec: number,
    ) => { x: number; y: number; w: number; h: number } | null;
    secondaryParamViews: Partial<Record<string, ParamViewSegment>>;
    selectAllParamRange: () => boolean;
    selectionClipRect: (
        axis: TimelineAxis,
        range: FrameRange,
    ) => { x: number; y: number; w: number; h: number } | null;
    selectionRef: RefObject<ParamSelection | null>;
    setClipboardGuid: Dispatch<SetStateAction<string | null>>;
    setMidiDialogOpen: Dispatch<SetStateAction<boolean>>;
    setMidiDialogSelection: Dispatch<SetStateAction<ParamSelection | null>>;
    setMidiPath: Dispatch<SetStateAction<string | null>>;
    setPitchMidiExportDraft: Dispatch<SetStateAction<PitchMidiExportDraft | null>>;
    setParamView: Dispatch<SetStateAction<ParamViewSegment | null>>;
    setSelectionUi: Dispatch<SetStateAction<ParamSelection | null>>;
    store: Store<RootState>;
    t: (key: MessageKey) => string;
    tf: (key: string) => string;
    themeMode: ThemeMode;
    valueToY: (param: ParamName, v: number, h: number) => number;
    vibratoBaseline: BaselineMode;
    viewSize: { w: number; h: number };
    viewSizeRef: RefObject<{ w: number; h: number }>;
    visibleSecondaryParamIds: string[];
    visualPlayheadSecRef: RefObject<number>;
};
