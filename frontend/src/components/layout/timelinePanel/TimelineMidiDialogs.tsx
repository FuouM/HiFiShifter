/**
 * MIDI dialogs of the timeline panel: import a MIDI file as clips (menu or drag-drop
 * source) and replace the MIDI content of an existing clip.
 */

import React from "react";
import { MidiTrackSelectDialog } from "../MidiTrackSelectDialog";
import type { TimelinePanelProps } from "../timeline/TimelinePanelProps";
import type { useTimelineMidiActions } from "../timeline/hooks/useTimelineMidiActions";

type MidiActions = ReturnType<typeof useTimelineMidiActions>;

/** State of the "replace MIDI of a clip" dialog. */
export interface ReplaceMidiDialogState {
    open: boolean;
    clipId: string | null;
    midiPath: string | null;
}

export interface TimelineMidiDialogsProps {
    /** Panel props: MIDI import options and their change callbacks. */
    panel: TimelinePanelProps;
    importTarget: TimelinePanelProps["importTargetMenu"];
    onImportTargetChange: TimelinePanelProps["onImportTargetMenuChange"];
    midiClipRootTrackComposeEnabled: MidiActions["midiClipRootTrackComposeEnabled"];
    handleRequestEnableCompose: MidiActions["handleRequestEnableCompose"];
    handleMidiClipImport: MidiActions["handleMidiClipImport"];
    handleReplaceMidiImport: MidiActions["handleReplaceMidiImport"];
    replaceMidiDialog: ReplaceMidiDialogState;
    setReplaceMidiDialog: React.Dispatch<React.SetStateAction<ReplaceMidiDialogState>>;
    projectBpm: number;
}

/** MIDI import dialog (new clip from a MIDI file) and the replace-MIDI dialog. */
export function TimelineMidiDialogs({
    panel,
    importTarget,
    onImportTargetChange,
    midiClipRootTrackComposeEnabled,
    handleRequestEnableCompose,
    handleMidiClipImport,
    handleReplaceMidiImport,
    replaceMidiDialog,
    setReplaceMidiDialog,
    projectBpm,
}: TimelineMidiDialogsProps) {
    const {
        midiClipDialogOpen,
        midiClipPath,
        fillGaps,
        multiTrackMerge,
        importBpmAsProject,
        noteBpmMode,
        specifiedBpm,
        onMidiClipDialogOpenChange,
        onFillGapsChange,
        onMultiTrackMergeChange,
        onImportBpmAsProjectChange,
        onNoteBpmModeChange,
        onSpecifiedBpmChange,
        midiClipClipboardGuid,
        importPosition,
        onImportPositionChange,
        closeLeadingGap,
        onCloseLeadingGapChange,
        importTempoMapEnabled,
        onImportTempoMapEnabledChange,
        importTempoMapTempo,
        onImportTempoMapTempoChange,
        importTempoMapTimeSignature,
        onImportTempoMapTimeSignatureChange,
        importTempoMapKeySignature,
        onImportTempoMapKeySignatureChange,
    } = panel;
    return (
        <>
            <MidiTrackSelectDialog
                open={midiClipDialogOpen}
                onOpenChange={onMidiClipDialogOpenChange}
                midiPath={midiClipPath}
                importTarget={importTarget}
                onImportTargetChange={onImportTargetChange}
                clipboardGuid={midiClipClipboardGuid ?? null}
                rootTrackComposeEnabled={midiClipRootTrackComposeEnabled}
                onRequestEnableCompose={handleRequestEnableCompose}
                onImportAsClip={handleMidiClipImport}
                importPosition={importPosition}
                onImportPositionChange={onImportPositionChange}
                fillGaps={fillGaps}
                onFillGapsChange={onFillGapsChange}
                multiTrackMerge={multiTrackMerge}
                onMultiTrackMergeChange={onMultiTrackMergeChange}
                projectBpm={projectBpm}
                importBpmAsProject={importBpmAsProject}
                onImportBpmAsProjectChange={onImportBpmAsProjectChange}
                noteBpmMode={noteBpmMode}
                onNoteBpmModeChange={onNoteBpmModeChange}
                specifiedBpm={specifiedBpm}
                onSpecifiedBpmChange={onSpecifiedBpmChange}
                closeLeadingGap={closeLeadingGap}
                onCloseLeadingGapChange={onCloseLeadingGapChange}
                importTempoMapEnabled={importTempoMapEnabled}
                onImportTempoMapEnabledChange={onImportTempoMapEnabledChange}
                importTempoMapTempo={importTempoMapTempo}
                onImportTempoMapTempoChange={onImportTempoMapTempoChange}
                importTempoMapTimeSignature={importTempoMapTimeSignature}
                onImportTempoMapTimeSignatureChange={onImportTempoMapTimeSignatureChange}
                importTempoMapKeySignature={importTempoMapKeySignature}
                onImportTempoMapKeySignatureChange={onImportTempoMapKeySignatureChange}
            />

            <MidiTrackSelectDialog
                open={replaceMidiDialog.open}
                onOpenChange={(open) => {
                    if (!open)
                        setReplaceMidiDialog({
                            open: false,
                            clipId: null,
                            midiPath: null,
                        });
                }}
                midiPath={replaceMidiDialog.midiPath}
                mode="replaceMidi"
                onImportAsClip={handleReplaceMidiImport}
                fillGaps={fillGaps}
                onFillGapsChange={onFillGapsChange}
                projectBpm={projectBpm}
                importBpmAsProject={importBpmAsProject}
                onImportBpmAsProjectChange={onImportBpmAsProjectChange}
                noteBpmMode={noteBpmMode}
                onNoteBpmModeChange={onNoteBpmModeChange}
                specifiedBpm={specifiedBpm}
                onSpecifiedBpmChange={onSpecifiedBpmChange}
                closeLeadingGap={closeLeadingGap}
                onCloseLeadingGapChange={onCloseLeadingGapChange}
            />
        </>
    );
}
