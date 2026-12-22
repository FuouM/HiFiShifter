/**
 * Read-only broadcast of the visual playhead (60 Hz interpolated value).
 * Module-level single value plus explicit publish; not React state.
 * Design notes: docs/frontend/features/capture/visualPlayheadBus.md
 */

let currentSec = 0;

/** 由 `TimelineTransportBridge` 的 `onFrame` 每帧调用（与绘制同源）。 */
export function publishVisualPlayheadSec(sec: number): void {
    if (Number.isFinite(sec)) currentSec = sec;
}

/** 读最近一帧的视觉播放头（秒）。 */
export function readVisualPlayheadSec(): number {
    return currentSec;
}
