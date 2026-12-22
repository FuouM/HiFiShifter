/**
 * The single criterion for "is host time moving right now".
 * Reading age is a second guard on top of `isPlaying`; a missing age counts as fresh.
 * Design notes: docs/frontend/features/session/selectors/transport.md
 */

import type { SessionRoot } from "./sessionRoot";

/**
 * 播放位允许的最大读数年龄（毫秒）。
 *
 * 【为什么是 250】宿主音频块在 44.1/48 kHz 下通常是 21~46 ms 一块；250 ms 是 5~10 块，
 * 足以吸收调度抖动与编辑器线程被抢，又短到用户察觉不到"停止后还在走"。它与后端的
 * `block_playing_ttl_ms` 下限（200 ms）同量级，两层判据因此不会互相打架。
 */
export const TRANSPORT_ADVANCE_MAX_AGE_MS = 250;

/** 判据的输入（`state.transport.runtime` 的一个子集，便于单测）。 */
export interface TransportAdvanceInput {
    isPlaying: boolean;
    positionAdvancing: boolean;
    positionAgeMs?: number | null;
    /** 最近一条采样的来源（capture / offline 时由捕获本地时钟驱动）。 */
    transportSource?: string;
    /**
     * 引擎正在**原地等待渲染**（播放中位置被有意冻结）。
     *
     * 【为什么这条否决留在共享函数里】它是独立 App 唯一合法的"在播但位置不动"，
     * 而三处调用点此前各自抄了一遍。留在函数里，三处就不会再分歧；插件形态永远不会
     * 置位它（渲染不改变宿主位置）。
     */
    playbackWaitingForRender?: boolean;
}

export const isTransportAdvancing = (runtime: TransportAdvanceInput): boolean => {
    if (runtime.playbackWaitingForRender) {
        return false;
    }
    const age = runtime.positionAgeMs;
    const fresh =
        age === undefined || age === null || !Number.isFinite(age)
            ? true
            : age <= TRANSPORT_ADVANCE_MAX_AGE_MS;
    // 捕获 / 离线 pass 的时钟由后端 CaptureBlock 发布，与宿主 kPlaying 无关。
    // 它们仍在“推进”时可以让视觉播放头以 60 Hz 前进；位置冻结时 positionAdvancing
    // 为 false，光标仍会停住（停止后不漂移的同一道闸门）。
    if (
        runtime.transportSource === "capture" ||
        runtime.transportSource === "offline" ||
        runtime.transportSource === "preview"
    ) {
        return runtime.isPlaying && fresh;
    }
    // 【kPlaying 不是前进判据】FL Studio 停播时仍置 kPlaying=1，位置钉住；
    // 所以仍然要求 positionAdvancing。但 isPlaying 是**必要门**：
    // stopAudioPlayback.pending 会在用户按下暂停/停止的同一拍把 isPlaying 置 false，
    // 若这里不要求它，旧的 positionAdvancing 会让视觉播放头继续外推一个 IPC 周期。
    return runtime.isPlaying && runtime.positionAdvancing && fresh;
};

// Field selectors for the transport fields of the session slice.
export const selectPlayheadSec = (state: SessionRoot) => state.transport.playheadSec;
export const selectPlayheadLocalAtMs = (state: SessionRoot) => state.transport.playheadLocalAtMs;
export const selectPlayheadSampledAtMs = (state: SessionRoot) =>
    state.transport.playheadSampledAtMs;
export const selectPendingPlayheadRevealSec = (state: SessionRoot) =>
    state.transport.pendingPlayheadRevealSec;
export const selectRuntime = (state: SessionRoot) => state.transport.runtime;
export const selectPlaybackClipId = (state: SessionRoot) => state.transport.playbackClipId;
export const selectPlaybackAnchorSec = (state: SessionRoot) => state.transport.playbackAnchorSec;
export const selectTransportEpoch = (state: SessionRoot) => state.transport._transportEpoch;
export const selectStopInterruptedPlayback = (state: SessionRoot) =>
    state.transport._stopInterruptedPlayback;
export const selectPlaybackRenderingActive = (state: SessionRoot) =>
    state.transport.playbackRenderingActive;
export const selectPlaybackRenderingTarget = (state: SessionRoot) =>
    state.transport.playbackRenderingTarget;
export const selectPlaybackBlockingRenderActive = (state: SessionRoot) =>
    state.transport.playbackBlockingRenderActive;
export const selectPlaybackRateVersion = (state: SessionRoot) =>
    state.transport.playbackRateVersion;

export const selectIsPlaying = (state: SessionRoot) => state.transport.runtime.isPlaying;
