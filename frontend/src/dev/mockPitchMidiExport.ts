/** Mock handlers of the pitch-curve MIDI export: no GAME model, one note per track. */
import type * as mockIpc from "../services/ipc/transport.mock";

export const pitchMidiExportUiSettings = {
    pitchMidiExportSegmentationMode: "auto",
    pitchMidiExportSlidesAsPitchBend: false,
    pitchMidiExportMoveRegionToStart: false,
    pitchMidiExportOutputPath: null,
};

export const pitchMidiExportHandlers: mockIpc.MockHandlers = {
    pick_midi_output_path: () => ({
        ok: true,
        canceled: false,
        path: "/mock/out/midi.mid",
    }),
    preview_pitch_midi_export: (requestArg: unknown) => {
        const request = (requestArg ?? {}) as { tracks?: Array<Record<string, unknown>> };
        const tracks = Array.isArray(request.tracks) ? request.tracks : [];
        const totalSec = tracks.reduce((sum, track) => {
            const start = Number(track.startSec ?? 0);
            const end = Number(track.endSec ?? start);
            return sum + Math.max(0, end - start);
        }, 0);
        return {
            ok: true,
            gameAvailable: false,
            gameUnavailableReason: "mock backend",
            totalSec,
            audioCoveredSec: 0,
            audioUncoveredSec: totalSec,
            gameWindowCount: 0,
            gameUnitCount: 0,
            legacyUnitCount: tracks.length,
            tracks: tracks.map((track, index) => {
                const start = Number(track.startSec ?? 0);
                const end = Number(track.endSec ?? start);
                return {
                    name: String(track.name ?? `Track ${index + 1}`),
                    startSec: start,
                    endSec: end,
                    audioCoveredSec: 0,
                    audioUncoveredSec: Math.max(0, end - start),
                    gameWindowCount: 0,
                };
            }),
        };
    },
    export_pitch_to_midi: (requestArg: unknown) => {
        const request = (requestArg ?? {}) as {
            outputPath?: string;
            tracks?: Array<Record<string, unknown>>;
            segmentationMode?: string;
            exportSlidesAsPitchBend?: boolean;
            moveExportRegionToStart?: boolean;
        };
        const tracks = Array.isArray(request.tracks) ? request.tracks : [];
        const holder = window as unknown as {
            __mockPitchMidiExports?: Array<Record<string, unknown>>;
        };
        holder.__mockPitchMidiExports = [
            ...(holder.__mockPitchMidiExports ?? []),
            {
                outputPath: String(request.outputPath ?? ""),
                segmentationMode: request.segmentationMode === "legacy" ? "legacy" : "auto",
                exportSlidesAsPitchBend: request.exportSlidesAsPitchBend === true,
                moveExportRegionToStart: request.moveExportRegionToStart === true,
                trackCount: tracks.length,
            },
        ];
        const noteCount = tracks.length;
        return {
            ok: true,
            outputPath: String(request.outputPath ?? ""),
            noteCount,
            gameNoteCount: 0,
            legacyNoteCount: noteCount,
            gameWindowCount: 0,
            fallbackRangeCount: tracks.length,
            warnings: [],
            elapsedMs: 1,
        };
    },
    get_pitch_midi_export_progress: () => ({
        active: false,
        stage: "",
        completedWindows: 0,
        totalWindows: 0,
        message: null,
    }),
    cancel_pitch_midi_export: () => ({ ok: true }),
};
