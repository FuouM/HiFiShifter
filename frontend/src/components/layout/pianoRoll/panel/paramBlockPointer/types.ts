/**
 * Shared types of the parameter-block pointer-down gesture: hook deps, pointer hit,
 * and the press context handed to the per-branch handlers in this directory.
 */
import { type Dispatch, type MutableRefObject, type RefObject, type SetStateAction } from "react";
import type { AppDispatch } from "../../../../../app/store";
import type { useAppStore } from "../../../../../app/hooks";
import type { ClipSourceGeometry } from "../../../../../features/session/clipGeometryTypes";
import type { ClipInfo } from "../../../../../features/session/sessionTypes";
import type { SessionState } from "../../../../../features/session/sessionSlice";
import type { KeybindingMap } from "../../../../../features/keybindings/types";
import type { ScaleLike } from "../../../../../utils/musicalScales";
import type { EdgeScrollDriver } from "../../kernel/edgeScrollDriver";
import type {
    MutablePianoRollKernelData,
    PianoRollParamBlockSpec,
} from "../../kernel/host/pianoRollKernelData";
import type { PianoRollKernelHost } from "../../kernel/host/pianoRollKernelHost";
import type { LiveEditFlag } from "../../liveEditFlag";
import type { ParamBlock, ParamBlockEditResult, ParamBlockState } from "../../paramBlocks";
import type {
    ParamBlockDragActivity,
    ParamBlockDragCommit,
    ParamBlockDragSnapshot,
    ParamBlockDragStart,
} from "../../paramBlockDrag";
import type { ParamBlockSpecColors } from "../../paramBlockRenderSpec";
import type { ParamBlockSelectionAnchor } from "../../paramBlockSelectionGesture";
import type { ParamBlockView } from "../../paramBlockTypes";
import type {
    ParamBlockEpoch,
    ParamBlockVisualTransaction,
    ParamBlockVisualTransactionKind,
} from "../../paramBlockVisualTransaction";
import type { ParamAuthoritySnapshot } from "../../paramBlockTransaction";
import type { ParamSelection } from "../../paramSelection";
import type { ParamName, ParamViewSegment, StrokeMode } from "../../types";
import type { useParamBlockEditOps } from "../useParamBlockEditOps";
import type { useParamBlockPersistence } from "../../useParamBlockPersistence";
import type { ParamBlockResizePreview } from "../useParamBlockRenderSpec";
import type { ParamValuePreviewPayload } from "../useParamValuePreviewPublisher";
import type { usePianoRollInteractions } from "../../usePianoRollInteractions";
import type {
    sortParamBlocksByTime,
    hitTestParamBlockTransitionHandles,
    ParamBlockEdgeHit,
} from "../../paramBlocks";

/**
 * 新建块松手后的交接（模型里的局部类型，随回调搬过来）。
 */
export type ParamBlockCreateHandoff = {
    readonly blockId: string;
    /** 松手提交的时刻；`resolveParamBlockRelease` 用它算超时。 */
    readonly startedAt: number;
    readonly curveRevisionAtStart: number;
    authorityRequestSeqAtCommit: number;
    requiresCurveAuthority: boolean;
    /** 提交成功回包里的新后端曲线代次（预览释放的唯一证据）。 */
    curveRevisionCommitted?: number;
    committedSegments?: readonly { startFrame: number; values: readonly number[] }[];
    committed: boolean;
};

export interface ParamBlockPointerDownDeps {
    applyDenseToLiveEdit: (
        pv: ParamViewSegment,
        denseStartFrame: number,
        dense: number[] | null,
        minF: number,
        maxF: number,
        mode: StrokeMode,
    ) => void;
    applyParamBlockEditRef: RefObject<((result: ParamBlockEditResult) => void) | null>;
    beginBlockDrag: (args: ParamBlockDragStart) => boolean;
    beginParamBlockMorphRef: RefObject<
        ReturnType<typeof usePianoRollInteractions>["beginParamBlockMorph"]
    >;
    blockPersistence: ReturnType<typeof useParamBlockPersistence>;
    bounds: { min: number; max: number };
    bumpParamBlockStructure: () => void;
    bumpRefreshToken: () => void;
    clearStaleBlockCentersAfterParamEdit: (op: string) => void;
    dispatch: AppDispatch;
    editParam: string;
    effectiveProjectScale: ScaleLike;
    ensureLiveEditBase: (pv: ParamViewSegment) => void;
    getAuthorityWatermark: () => { issuedRequestSeq: number; appliedRequestSeq: number };
    hostRef: RefObject<PianoRollKernelHost | null>;
    invalidate: () => void;
    invalidateParamBlockSpec: () => void;
    kernelDataRef: RefObject<MutablePianoRollKernelData>;
    liveEditActiveRef: LiveEditFlag;
    mergedKeybindings: KeybindingMap;
    onParamCommitSucceeded: () => void;
    paramAuthoritySnapshot: ParamAuthoritySnapshot;
    paramBlockActiveGestureTokenRef: RefObject<number | null>;
    paramBlockAnchorRef: RefObject<ParamBlockSelectionAnchor | null>;
    paramBlockClickCandidateRef: RefObject<{
        readonly blockId: string;
        readonly at: number;
    } | null>;
    paramBlockClips: ClipInfo[];
    paramBlockCreateCommitRef: RefObject<ParamBlockCreateHandoff | null>;
    paramBlockCreateReleaseRafRef: RefObject<number | null>;
    paramBlockDragActivityRef: RefObject<ParamBlockDragActivity>;
    paramBlockDragCommitRef: RefObject<ParamBlockDragCommit | null>;
    paramBlockDragSnapshotRef: RefObject<ParamBlockDragSnapshot | null>;
    paramBlockEpochRef: MutableRefObject<ParamBlockEpoch>;
    paramBlockGestureSerialRef: RefObject<number>;
    paramBlockHitSlopPx: number;
    paramBlockInteractionCurveRef: RefObject<ParamViewSegment | null>;
    paramBlockResizeRef: RefObject<ParamBlockResizePreview | null>;
    paramBlockSourceClipsRef: RefObject<readonly ClipSourceGeometry[]>;
    /** 迟声明值：thunk 保持与原闭包相同的渲染绑定（见文件头）。 */
    paramBlockSpec: () => PianoRollParamBlockSpec | null;
    paramBlockSpecColors: ParamBlockSpecColors;
    paramBlockStateRef: RefObject<ParamBlockState>;
    paramBlockToolActive: boolean;
    paramBlockValueCacheRef: RefObject<
        Map<string, { readonly value: number; readonly startSec: number; readonly endSec: number }>
    >;
    paramBlockViewRef: RefObject<ParamBlockView | null>;
    paramBlockVisualTransactionRef: RefObject<ParamBlockVisualTransaction | null>;
    paramBlocksWithValues: ParamBlock[];
    paramViewRef: RefObject<ParamViewSegment | null>;
    persistBlockTransition: (
        left: ParamBlock,
        right: ParamBlock,
        widthSec: number,
    ) => Promise<void>;
    persistParamBlockEdits: (state: ParamBlockState) => void;
    persistPitchTransitionCurve: (
        left: ParamBlock,
        right: ParamBlock,
        widthSec: number,
        options?: { readonly restoreOriginal?: boolean },
    ) => Promise<void>;
    projectScaleAtSec: (sec: number) => ScaleLike | undefined;
    publishParamBlockVisualTransaction: (
        kind: ParamBlockVisualTransactionKind,
        spec: PianoRollParamBlockSpec,
    ) => void;
    publishParamValuePreview: (next: ParamValuePreviewPayload | null) => void;
    pxPerSecRef: RefObject<number>;
    requestWaveformRepaint: () => void;
    resetLiveEditPreview: (pv: ParamViewSegment, opts?: { keepWrittenRange?: boolean }) => void;
    rootTrackId: string | null;
    s: SessionState;
    selectedParamBlockIdSet: Set<string>;
    selectedParamBlockIds: string[];
    selectionFrameBlocks: {
        startFrame: number;
        endFrameExclusive: number;
        userBlockId?: string;
        id: string;
    }[];
    selectionRef: RefObject<ParamSelection | null>;
    setParamBlockContextMenu: Dispatch<SetStateAction<{ x: number; y: number } | null>>;
    setParamBlockSelection: (next: ParamSelection | null) => void;
    setParamBlockState: (
        next: ParamBlockState | ((prev: ParamBlockState) => ParamBlockState),
    ) => void;
    splitParamBlockAtSecRef: RefObject<
        ReturnType<typeof useParamBlockEditOps>["splitParamBlockAtSec"] | null
    >;
    store: ReturnType<typeof useAppStore>;
    suppressBlockDoubleClickUntilRef: RefObject<number>;
    tf: (key: string) => string;
    valueToY: (param: ParamName, v: number, h: number) => number;
    yToValue: (param: ParamName, y: number, h: number) => number;
}

/** What the canvas dispatcher hands to `onParamBlockPointerDown`. */
export interface ParamBlockPointerHit {
    sec: number;
    localY: number;
    clientX: number;
    clientY: number;
    contextMenu: boolean;
    add: boolean;
    toggle: boolean;
    multiSelect: boolean;
    rangeSelect: boolean;
    pointerFrame?: (clientX: number) => number;
    clampSelectionFrame?: (frame: number) => number;
    edgeScroll?: EdgeScrollDriver;
    pointerType: string;
    nativeEvent: globalThis.PointerEvent;
    pointerId: number;
    captureTarget: HTMLCanvasElement;
    setActivePointerGestureEnd: (endGesture: () => void) => void;
    clearActivePointerGestureEnd: (endGesture?: () => void) => void;
    pointerValue: (clientY: number) => number;
    secAtClientX: (clientX: number) => number;
    altKey?: boolean;
    shiftKey?: boolean;
    ctrlKey?: boolean;
    metaKey?: boolean;
}

/** Per-press values every branch handler reads (resolved once at pointer down). */
export interface ParamBlockPressContext {
    readonly deps: ParamBlockPointerDownDeps;
    readonly hit: ParamBlockPointerHit;
    /** Block render spec read at press time (`deps.paramBlockSpec()`). */
    readonly paramBlockSpec: PianoRollParamBlockSpec | null;
    /** Live session state read from the store at press time. */
    readonly sLive: SessionState;
}

/** Host hit rects sorted by time, as hit-tested at press time. */
export type ParamBlockFramedHits = ReturnType<
    typeof sortParamBlocksByTime<ReturnType<PianoRollKernelHost["getParamBlockHitRects"]>[number]>
>;

export type ParamBlockFramedHit = ParamBlockFramedHits[number];

export type ParamBlockTouchedHandle = NonNullable<
    ReturnType<typeof hitTestParamBlockTransitionHandles<ParamBlockFramedHit>>
>;

export type ParamBlockFramedEdgeHit = ParamBlockEdgeHit<ParamBlockFramedHit>;

export type ParamBlockNoSnapKeyHeld = (event: {
    ctrlKey: boolean;
    shiftKey: boolean;
    altKey: boolean;
    metaKey?: boolean;
}) => boolean;
