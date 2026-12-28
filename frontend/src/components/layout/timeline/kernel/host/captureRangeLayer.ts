/**
 * Timeline kernel host · live capture bands and the presented frontier line, written in the same
 * frame commit as the playhead line. React only owns the (empty) pool and head elements.
 *
 * Coordinates are **content** coordinates: the outer container is translated as a whole, so the
 * projection uses scrollLeft 0 and the content width as its viewport.
 */
import { syncCaptureBandElements } from "../../../../../features/capture/captureBandDom";
import {
    gateCaptureBands,
    type CaptureBandFrontierGate,
    type CaptureBands,
} from "../../../../../features/capture/captureRange";
import { verticalHairlineGeometry } from "../../../../../utils/devicePixelLine";
import { CLIP_BODY_PADDING_Y } from "../../constants";

/** 捕获带前沿线的物理像素宽。 */
const HEAD_PHYSICAL_PX = 2;

const BAND_STYLE =
    "position:absolute;left:0;background:var(--qt-danger-border);opacity:0.45;" +
    "pointer-events:none;will-change:transform;";

export interface CaptureRangeLayerFrame {
    /** Per-host monotonic gate: within one capture the right edge never moves back. */
    gate: CaptureBandFrontierGate;
    /** Pool element; its children are managed here alone. */
    pool: HTMLElement | null;
    head: HTMLElement | null;
    capture: CaptureBands | null;
    tracks: ReadonlyArray<{ readonly id: string }>;
    rowHeight: number;
    pxPerSec: number;
    contentWidthPx: number;
    dpr: number;
}

function setPx(element: HTMLElement, key: "left" | "width" | "top" | "height", px: number): void {
    const value = `${px}px`;
    if (element.style[key] !== value) element.style[key] = value;
}

export function syncCaptureRangeLayer(frame: CaptureRangeLayerFrame): void {
    const { pool, head, dpr, pxPerSec } = frame;
    const rowHeight = Math.max(1, frame.rowHeight);
    // The capture track id carries a session prefix (`hfs-ui-<pid>-<n>-capture-track`).
    const rowIndex = frame.tracks.findIndex(
        (track) => track.id === "capture-track" || track.id.endsWith("-capture-track"),
    );
    const top = Math.max(0, rowIndex) * rowHeight + CLIP_BODY_PADDING_Y;
    const height = Math.max(2, rowHeight - CLIP_BODY_PADDING_Y * 2);
    const gated = gateCaptureBands(frame.gate, frame.capture);
    if (pool !== null) {
        syncCaptureBandElements(
            pool,
            gated?.bands ?? null,
            { pxPerSec, scrollLeftPx: 0, viewportWidthPx: frame.contentWidthPx, dpr },
            { attribute: "data-capture-range-band", baseStyle: BAND_STYLE, top, height },
        );
    }
    if (head === null) return;
    const display = gated === null ? "none" : "";
    if (head.style.display !== display) head.style.display = display;
    if (gated === null) return;
    // 前沿线 = 呈现前沿（不是内容写头）。与带子右缘同源：两者都来自 frontierSec。
    const line = verticalHairlineGeometry(gated.frontierSec * pxPerSec, HEAD_PHYSICAL_PX, dpr);
    setPx(head, "left", line.left);
    setPx(head, "width", line.width);
    setPx(head, "top", top);
    setPx(head, "height", height);
}
