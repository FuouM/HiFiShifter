/**
 * DOM elements of the live capture bands. The kernel writes all geometry (`host/captureRangeLayer.ts`).
 * Design notes: docs/frontend/features/capture/captureBandDom.md
 */
import type { useKernelCaptureLayer } from "./useKernelCaptureLayer";

/**
 * Capture 实时录制带：与吸附高亮同一机制（内容坐标 + 整层平移）。
 * 容器**常驻**：宿主每帧调 getter 取元素，按需挂载会让它在需要平移时仍是 null。
 * 带子与前沿线的几何由内核在**帧提交**里写（与播放头线同帧、同源）——React 在这里
 * 不再写 left / width：此前 5 Hz 轮询的重渲染会把 inline 几何写回旧快照，与 rAF
 * 写者抢同一个 style，那正是"一顿一顿"的另一半。
 */
export function KernelCaptureRangeLayer({
    refs,
    width,
    height,
}: {
    refs: ReturnType<typeof useKernelCaptureLayer>;
    width: number;
    height: number;
}) {
    return (
        <div
            ref={refs.rangeRef}
            data-hs-capture-range="1"
            className="pointer-events-none absolute left-0 top-0 z-3 overflow-hidden"
            style={{ width, height }}
        >
            <div ref={refs.bandsRef} data-capture-range-bands="1" className="absolute inset-0" />
            <div
                ref={refs.headRef}
                data-capture-range-head="1"
                className="absolute"
                style={{ background: "var(--qt-danger-text)", display: "none" }}
            />
        </div>
    );
}
