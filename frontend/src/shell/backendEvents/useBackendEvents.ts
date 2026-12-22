/**
 * Mounts every app-shell backend event listener (one hook per event family).
 * Each hook subscribes through `useHostEvent`, so all of them hold exactly one
 * live subscription per event, also under React StrictMode.
 */
import type { RefObject } from "react";
import type { ShowNotice } from "../useStatusNotice";
import { useChannelScanEvents } from "./useChannelScanEvents";
import { useClipFormantStatusEvents } from "./useClipFormantStatusEvents";
import { useClipPitchDataEvents } from "./useClipPitchDataEvents";
import { useClipSyllablesEvents } from "./useClipSyllablesEvents";
import { useHistoryStateEvents } from "./useHistoryStateEvents";
import { useImportReadyEvents } from "./useImportReadyEvents";
import { useMcpProjectEvents } from "./useMcpProjectEvents";
import { usePlaybackRenderingEvents } from "./usePlaybackRenderingEvents";
import { useRecordingMeterEvents } from "./useRecordingMeterEvents";
import { useRenderCacheSummaryEvents } from "./useRenderCacheSummaryEvents";
import { useStretchProgressEvents } from "./useStretchProgressEvents";
import { useTrackMeterEvents } from "./useTrackMeterEvents";
import { useWaveformAnalysisEvents } from "./useWaveformAnalysisEvents";

export interface BackendEventsOptions {
    /** Media the user chose to ignore: no waveform-analysis progress for them. */
    ignoredSourcePathsRef: RefObject<Set<string>>;
    /** Status-bar notice slot (render-cache and channel-scan summaries). */
    showNotice: ShowNotice;
}

export function useBackendEvents({
    ignoredSourcePathsRef,
    showNotice,
}: BackendEventsOptions): void {
    useClipSyllablesEvents();
    // 监听后端 clip_pitch_data 事件，将 per-clip MIDI 曲线存入 store
    useClipPitchDataEvents();
    useClipFormantStatusEvents();
    useRecordingMeterEvents();
    // 撤销/重做可用性（栈深度）镜像：菜单置灰与快捷键前置判断都读它
    useHistoryStateEvents();
    // MCP (agent) edits and view requests; standalone app only.
    useMcpProjectEvents();
    useStretchProgressEvents();
    useTrackMeterEvents();
    useImportReadyEvents();
    useWaveformAnalysisEvents(ignoredSourcePathsRef);
    usePlaybackRenderingEvents();
    useRenderCacheSummaryEvents(showNotice);
    useChannelScanEvents(showNotice);
}
