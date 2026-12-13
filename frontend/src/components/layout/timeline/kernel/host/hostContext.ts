/**
 * Timeline kernel host · shared context `h` passed to every host module.
 * It bundles the mutable `state`, the immutable wiring built by the factory (DOM, GL,
 * scroll kernel, render loop, callbacks), and every module's operations, so modules
 * can call each other through `h.<operation>()` without import cycles at runtime.
 */
import type { GlCanvasHandle } from "../../../renderKernel/gl/glContext";
import type { PlayheadElementWriter } from "../../../renderKernel/playheadElements";
import type { RenderLoop } from "../../../renderKernel/renderLoop";
import type { ScrollKernel } from "../../../renderKernel/scrollKernel";
import type { TimelineAxis } from "../../../renderKernel/timelineAxis";
import type { WheelZoomAccumulator } from "../input/wheelZoomIntent";
import type { ClipInstanceBuilder } from "../scene/clipInstances";
import type { TimelineKernelInteractions } from "./hostInteractions";
import type { TimelineHostState } from "./hostState";
import type {
    TimelineKernelData,
    TimelineKernelDomSync,
    TimelineKernelHostArgs,
} from "./hostTypes";
import type { HitIndexOps } from "./hitIndex";
import type { SceneOps } from "./scene";
import type { ScrollZoomOps } from "./scrollZoom";
import type { ElementValueWriter } from "./timelineDomWriteGuards";
import type { BoxSelectGestureOps } from "./gestures/boxSelect";
import type { CrossfadeGripGestureOps } from "./gestures/crossfade";
import type { FadeGestureOps } from "./gestures/fade";
import type { GainGestureOps } from "./gestures/gain";
import type { MoveGestureOps } from "./gestures/move";
import type { GesturePointerOps } from "./gestures/pointer";
import type { PressGestureOps } from "./gestures/press";
import type { SnapOffsetGestureOps } from "./gestures/snapOffset";
import type { TrimGestureOps } from "./gestures/trim";

/** Immutable wiring created once by `createTimelineKernelHost`. */
export interface TimelineHostDeps {
    readonly args: TimelineKernelHostArgs;
    readonly container: HTMLElement;
    readonly canvas: HTMLCanvasElement;
    readonly hScrollbarThumb: HTMLElement;
    readonly vScrollbarThumb: HTMLElement;
    readonly hScrollbarTrack: HTMLElement | undefined;
    readonly vScrollbarTrack: HTMLElement | undefined;
    readonly data: () => TimelineKernelData;
    readonly sync: TimelineKernelDomSync | undefined;
    readonly onRowHeightChange: TimelineKernelHostArgs["onRowHeightChange"];
    readonly onZoomChange: TimelineKernelHostArgs["onZoomChange"];
    readonly onZoomRequest: TimelineKernelHostArgs["onZoomRequest"];
    readonly onVisibleRowsChange: TimelineKernelHostArgs["onVisibleRowsChange"];
    readonly onScrollLeftCommit: TimelineKernelHostArgs["onScrollLeftCommit"];
    readonly onScrollLeftFrame: TimelineKernelHostArgs["onScrollLeftFrame"];
    readonly onViewportWidthChange: TimelineKernelHostArgs["onViewportWidthChange"];
    readonly onViewportSizeChange: TimelineKernelHostArgs["onViewportSizeChange"];
    readonly interactions: TimelineKernelInteractions | undefined;
    readonly glCanvas: GlCanvasHandle;
    readonly gl: GlCanvasHandle["gl"];
    readonly readDpr: () => number;
    readonly clipBuilder: ClipInstanceBuilder;
    readonly detailCanvas: HTMLCanvasElement;
    readonly detailCtx: CanvasRenderingContext2D | null;
    readonly boxSelectEl: HTMLDivElement;
    readonly state: TimelineHostState;
    readonly scroll: ScrollKernel;
    readonly playheadWriter: PlayheadElementWriter;
    readonly layerTransformWriter: ElementValueWriter<string>;
    readonly viewportLayers: Array<{
        name: string;
        paint: (axis: TimelineAxis) => void;
        order: number;
    }>;
    readonly loop: RenderLoop;
    readonly wheelZoomAccumulator: WheelZoomAccumulator;
}

/** Operations still defined inside the factory that extracted modules call. */
export interface TimelineHostFactoryOps {
    readPlayheadSec(): number;
    dispatchContextMenuAt(clientX: number, clientY: number): void;
}

/** The host context: wiring plus every module's operations. */
export interface TimelineHostContext
    extends
        TimelineHostDeps,
        SceneOps,
        HitIndexOps,
        ScrollZoomOps,
        PressGestureOps,
        GesturePointerOps,
        MoveGestureOps,
        TrimGestureOps,
        FadeGestureOps,
        CrossfadeGripGestureOps,
        GainGestureOps,
        SnapOffsetGestureOps,
        BoxSelectGestureOps,
        TimelineHostFactoryOps {}
