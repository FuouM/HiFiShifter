/**
 * Refs and frame getters of the live capture bands of the timeline kernel.
 * Design notes: docs/frontend/features/capture/captureBandDom.md
 */
import React from "react";
import { getCaptureBandsAt, subscribeCapture } from "../../../../features/capture/captureRange";
import { readVisualPlayheadSec } from "../../../../features/capture/visualPlayheadBus";

/** Refs of the layer and the getters the kernel host reads on each frame. */
export function useKernelCaptureLayer(
    contentWidth: number,
    hostRef: React.RefObject<{ invalidatePlayhead(): void } | null>,
) {
    const rangeRef = React.useRef<HTMLDivElement | null>(null);
    /** 捕获带池子（内核逐帧写子元素）与呈现前沿线（内核逐帧写几何）。 */
    const bandsRef = React.useRef<HTMLDivElement | null>(null);
    const headRef = React.useRef<HTMLDivElement | null>(null);
    /**
     * 最新一次渲染的内容宽。
     *
     * 【为什么是 ref】内核宿主只创建一次（挂载 effect 的依赖为空）：直接把值关进
     * getter 会永远读到首帧的内容宽。渲染期写入镜像 ref，宿主在帧里现读。
     */
    const contentWidthRef = React.useRef(contentWidth);
    contentWidthRef.current = contentWidth;

    // 捕获状态推进时请内核补一帧叠加层；捕获带几何只在 syncDom 里写。
    React.useEffect(() => subscribeCapture(() => hostRef.current?.invalidatePlayhead()), [hostRef]);

    const getters = React.useMemo(
        () => ({
            captureRangeContent: () => rangeRef.current,
            captureRangeBands: () => bandsRef.current,
            captureRangeHead: () => headRef.current,
            captureBands: () => getCaptureBandsAt(readVisualPlayheadSec()),
            captureContentWidth: () => contentWidthRef.current,
        }),
        [],
    );
    return { rangeRef, bandsRef, headRef, getters };
}
