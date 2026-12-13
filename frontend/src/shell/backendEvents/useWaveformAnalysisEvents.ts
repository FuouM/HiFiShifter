/**
 * Backend `waveform_analysis_progress` → "analysing waveform" status chip and
 * mipmap retries (state machine in `waveformAnalysisProgress.ts`).
 */
import { useEffect, useRef, type RefObject } from "react";
import { trackNameForMedia } from "../../features/session/mediaTrackName";
import { appStatusProgressBus } from "../../utils/appStatusProgressBus";
import { waveformMipmapStore } from "../../utils/waveformMipmapStore";
import { useHostEvent } from "./useHostEvent";
import {
    createWaveformAnalysisTracker,
    type WaveformAnalysisPayload,
    type WaveformAnalysisTracker,
} from "./waveformAnalysisProgress";

/** @param ignoredSourcePathsRef Media the user chose to ignore (no progress shown). */
export function useWaveformAnalysisEvents(ignoredSourcePathsRef: RefObject<Set<string>>): void {
    const trackerRef = useRef<WaveformAnalysisTracker | null>(null);
    useEffect(() => {
        const tracker = createWaveformAnalysisTracker({
            publish: (view) => appStatusProgressBus.setWaveformAnalysis(view),
            refresh: (sourcePath) => waveformMipmapStore.refresh(sourcePath),
            displayName: trackNameForMedia,
            isIgnored: (sourcePath) => ignoredSourcePathsRef.current.has(sourcePath),
        });
        trackerRef.current = tracker;
        return () => {
            tracker.dispose();
            trackerRef.current = null;
        };
    }, [ignoredSourcePathsRef]);
    useHostEvent<WaveformAnalysisPayload>("waveform_analysis_progress", (event) => {
        trackerRef.current?.handle(event?.payload ?? {});
    });
}
