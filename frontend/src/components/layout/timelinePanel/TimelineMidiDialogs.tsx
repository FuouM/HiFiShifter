/**
 * MIDI dialogs of the timeline panel: replace the MIDI content of an existing clip,
 * split a MIDI clip into per-track clips, and export pitch lines to a MIDI file.
 */

import React from "react";
import { MidiTrackSelectDialog } from "../MidiTrackSelectDialog";
import { PitchMidiExportDialog } from "../pitchMidiExport/PitchMidiExportDialog";
import type { useTimelineMidiActions } from "../timeline/hooks/useTimelineMidiActions";

type MidiActions = ReturnType<typeof useTimelineMidiActions>;

/** State of a per-clip MIDI dialog (replace MIDI / split MIDI tracks). */
export interface ClipMidiDialogState {
    open: boolean;
    clipId: string | null;
    midiPath: string | null;
}

const CLOSED_DIALOG: ClipMidiDialogState = { open: false, clipId: null, midiPath: null };

export interface TimelineMidiDialogsProps {
    handleReplaceMidiImport: MidiActions["handleReplaceMidiImport"];
    handleSplitMidiTracks: MidiActions["handleSplitMidiTracks"];
    replaceMidiDialog: ClipMidiDialogState;
    setReplaceMidiDialog: React.Dispatch<React.SetStateAction<ClipMidiDialogState>>;
    splitMidiDialog: ClipMidiDialogState;
    setSplitMidiDialog: React.Dispatch<React.SetStateAction<ClipMidiDialogState>>;
    pitchMidiExportDraft: MidiActions["pitchMidiExportDraft"];
    setPitchMidiExportDraft: MidiActions["setPitchMidiExportDraft"];
}

/** Replace-MIDI, split-MIDI-tracks and pitch-line MIDI export dialogs. */
export function TimelineMidiDialogs({
    handleReplaceMidiImport,
    handleSplitMidiTracks,
    replaceMidiDialog,
    setReplaceMidiDialog,
    splitMidiDialog,
    setSplitMidiDialog,
    pitchMidiExportDraft,
    setPitchMidiExportDraft,
}: TimelineMidiDialogsProps) {
    return (
        <>
            <MidiTrackSelectDialog
                open={replaceMidiDialog.open}
                onOpenChange={(open) => {
                    if (!open) setReplaceMidiDialog(CLOSED_DIALOG);
                }}
                mode="replace"
                midiPath={replaceMidiDialog.midiPath}
                sourceClipId={replaceMidiDialog.clipId}
                onConfirm={handleReplaceMidiImport}
            />
            <MidiTrackSelectDialog
                open={splitMidiDialog.open}
                onOpenChange={(open) => {
                    if (!open) setSplitMidiDialog(CLOSED_DIALOG);
                }}
                mode="split"
                midiPath={splitMidiDialog.midiPath}
                sourceClipId={splitMidiDialog.clipId}
                onConfirm={handleSplitMidiTracks}
            />
            <PitchMidiExportDialog
                open={pitchMidiExportDraft !== null}
                draft={pitchMidiExportDraft}
                onOpenChange={(open) => {
                    if (!open) setPitchMidiExportDraft(null);
                }}
            />
        </>
    );
}
