/**
 * Builds the `overlays` group of the piano-roll model: everything PanelOverlays
 * reads, including the param-block context-menu state and action router.
 */
import { useCallback, useMemo } from "react";
import type { ParamBlockCommandContext } from "../../paramBlockCommandMenu";
import { logicalBlockId } from "../../paramBlockTypes";
import { canGroupParamBlocks } from "../../paramBlocks";
import { isDynParam } from "../../paramRanges";
import { supportsParamFlip } from "../../paramFlip";
import { isParamBlockMenuOp } from "../paramBlockEditOps";
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";
import type { PianoRollViewportStateResult } from "./usePianoRollViewportState";
import type { PianoRollCurveStateResult } from "./usePianoRollCurveState";
import type { ParamBlockStateModelResult } from "./useParamBlockStateModel";
import type { ParamBlockEditingModelResult } from "./useParamBlockEditingModel";
import type { ParamBlockGestureModelResult } from "./useParamBlockGestureModel";

export function usePianoRollOverlaysModel(
    core: PianoRollCoreStateResult,
    viewport: PianoRollViewportStateResult,
    curves: PianoRollCurveStateResult,
    blockState: ParamBlockStateModelResult,
    blockEditing: ParamBlockEditingModelResult,
    blockGestures: ParamBlockGestureModelResult,
) {
    const {
        ctxMenu,
        editParam,
        openVibratoDialog,
        paramBlockToolActive,
        s,
        setCtxMenu,
        setVibratoDialogOpen,
        tf,
        vibratoDialogMode,
        vibratoDialogOpen,
        vibratoDialogSession,
        vibratoInitialPresetId,
    } = core;
    const { currentParamDefaultValue, currentParamRange, rootTrack } = viewport;
    const {
        clipboardGuid,
        closeLeadingGap,
        fillGaps,
        handleCloseLeadingGapChange,
        handleFillGapsChange,
        handleImportAsClip,
        handleImportBpmAsProjectChange,
        handleImportPositionChange,
        handleImportTargetChange,
        handleImportTempoMapEnabledChange,
        handleImportTempoMapKeySignatureChange,
        handleImportTempoMapTempoChange,
        handleImportTempoMapTimeSignatureChange,
        handleMidiImported,
        handleMultiTrackMergeChange,
        handleNoteBpmModeChange,
        handleRequestEnableCompose,
        handleSpecifiedBpmChange,
        importBpmAsProject,
        importPosition,
        importTargetParamEditor,
        importTargetReaperClipboard,
        importTempoMapEnabled,
        importTempoMapKeySignature,
        importTempoMapTempo,
        importTempoMapTimeSignature,
        midiDialogOpen,
        midiDialogSourceRef,
        midiPath,
        midiSelRanges,
        midiSelectionAvailable,
        multiTrackMerge,
        noteBpmMode,
        paramEditorMidiDragOver,
        selectionUi,
        setMidiDialogOpen,
        specifiedBpm,
    } = curves;
    const {
        handleEditOp,
        handleExportMidiFromEditor,
        handleSaveAsPitchRef,
        openEditDialog,
        paramBlockContextMenu,
        paramBlockState,
        setParamBlockContextMenu,
        vibratoApplyTarget,
    } = blockState;
    const { paramBlocksWithValues, selectedParamBlockIdSet, selectedParamBlockIds } = blockEditing;
    const { canRestoreGameParamBlocks, canSplitParamBlockAtPlayhead, runParamBlockOp } =
        blockGestures;

    const paramBlockMenuContext = useMemo<
        ParamBlockCommandContext & { readonly isVolume: boolean; readonly isDyn: boolean }
    >(
        () => ({
            canSplit: canSplitParamBlockAtPlayhead,
            canGroup: canGroupParamBlocks(paramBlocksWithValues, selectedParamBlockIds),
            canUngroup: paramBlocksWithValues.some(
                (block) =>
                    block.kind === "grouped" && selectedParamBlockIdSet.has(logicalBlockId(block)),
            ),
            canDelete: selectedParamBlockIds.length > 0,
            canRestoreGame: canRestoreGameParamBlocks,
            canRestoreDeleted: (paramBlockState.lastDeletedBlocks ?? []).length > 0,
            canNormalizePitch: editParam === "pitch" && selectedParamBlockIds.length === 1,
            hasSelection: selectionUi !== null && selectionUi.length > 0,
            isPitch: editParam === "pitch",
            isVolume: editParam === "volume",
            isDyn: isDynParam(editParam),
        }),
        [
            canRestoreGameParamBlocks,
            canSplitParamBlockAtPlayhead,
            editParam,
            paramBlockState.lastDeletedBlocks,
            paramBlocksWithValues,
            selectedParamBlockIdSet,
            selectedParamBlockIds,
            selectionUi,
        ],
    );
    const handleParamBlockMenuAction = useCallback(
        (channel: "paramBlock" | "edit", op: string) => {
            if (channel === "edit") {
                switch (op) {
                    case "transposeCents":
                        openEditDialog("transposeCents");
                        return;
                    case "transposeDegrees":
                        openEditDialog("transposeDegrees");
                        return;
                    case "setPitch":
                        openEditDialog("setPitch");
                        return;
                    case "average":
                        openEditDialog("average");
                        return;
                    case "smooth":
                        openEditDialog("smooth");
                        return;
                    case "quantize":
                        openEditDialog("quantize");
                        return;
                    case "meanQuantize":
                        openEditDialog("meanQuantize");
                        return;
                    case "addVibrato":
                        openVibratoDialog("apply");
                        return;
                    case "saveAsPitchRef":
                        void handleSaveAsPitchRef();
                        return;
                    case "exportMidi":
                        void handleExportMidiFromEditor();
                        return;
                    default:
                        void handleEditOp(op);
                        return;
                }
            }
            /*
             * 与键盘通道共用同一张 op 表（paramBlockEditOps）。这里**不再**写第二份
             * switch —— 上一版两边各写一份，selectAll / deselect 只在键盘侧存在，
             * 而键盘侧因为通道判据写错整条失效，于是「菜单能用、快捷键不行」。
             */
            if (isParamBlockMenuOp(op)) runParamBlockOp(op, { snapToggleHeld: false });
            setParamBlockContextMenu(null);
        },
        [
            handleEditOp,
            handleExportMidiFromEditor,
            handleSaveAsPitchRef,
            openEditDialog,
            openVibratoDialog,
            runParamBlockOp,
            setParamBlockContextMenu,
        ],
    );

    // Memoized so the view that takes this group re-renders only when one of its fields changes.
    return useMemo(
        () => ({
            canFlipParam: supportsParamFlip(currentParamRange, currentParamDefaultValue),
            clipboardGuid,
            closeLeadingGap,
            ctxMenu,
            currentParamRange,
            editParam,
            fillGaps,
            handleCloseLeadingGapChange,
            handleEditOp,
            handleExportMidiFromEditor,
            handleFillGapsChange,
            handleImportAsClip,
            handleImportBpmAsProjectChange,
            handleImportPositionChange,
            handleImportTargetChange,
            handleImportTempoMapEnabledChange,
            handleImportTempoMapKeySignatureChange,
            handleImportTempoMapTempoChange,
            handleImportTempoMapTimeSignatureChange,
            handleMidiImported,
            handleMultiTrackMergeChange,
            handleNoteBpmModeChange,
            handleRequestEnableCompose,
            handleSaveAsPitchRef,
            handleSpecifiedBpmChange,
            importBpmAsProject,
            importPosition,
            importTargetParamEditor,
            importTargetReaperClipboard,
            importTempoMapEnabled,
            importTempoMapKeySignature,
            importTempoMapTempo,
            importTempoMapTimeSignature,
            midiDialogOpen,
            midiDialogSourceRef,
            midiPath,
            midiSelRanges,
            midiSelectionAvailable,
            multiTrackMerge,
            noteBpmMode,
            openEditDialog,
            openVibratoDialog,
            paramEditorMidiDragOver,
            rootTrack,
            s,
            setCtxMenu,
            paramBlockContextMenu,
            paramBlockMenuContext,
            paramBlockToolActive,
            handleParamBlockMenuAction,
            setParamBlockContextMenu,
            setMidiDialogOpen,
            setVibratoDialogOpen,
            specifiedBpm,
            tf,
            vibratoApplyTarget,
            vibratoDialogMode,
            vibratoDialogOpen,
            vibratoDialogSession,
            vibratoInitialPresetId,
        }),
        [
            clipboardGuid,
            closeLeadingGap,
            ctxMenu,
            currentParamDefaultValue,
            currentParamRange,
            editParam,
            fillGaps,
            handleCloseLeadingGapChange,
            handleEditOp,
            handleExportMidiFromEditor,
            handleFillGapsChange,
            handleImportAsClip,
            handleImportBpmAsProjectChange,
            handleImportPositionChange,
            handleImportTargetChange,
            handleImportTempoMapEnabledChange,
            handleImportTempoMapKeySignatureChange,
            handleImportTempoMapTempoChange,
            handleImportTempoMapTimeSignatureChange,
            handleMidiImported,
            handleMultiTrackMergeChange,
            handleNoteBpmModeChange,
            handleParamBlockMenuAction,
            handleRequestEnableCompose,
            handleSaveAsPitchRef,
            handleSpecifiedBpmChange,
            importBpmAsProject,
            importPosition,
            importTargetParamEditor,
            importTargetReaperClipboard,
            importTempoMapEnabled,
            importTempoMapKeySignature,
            importTempoMapTempo,
            importTempoMapTimeSignature,
            midiDialogOpen,
            midiDialogSourceRef,
            midiPath,
            midiSelRanges,
            midiSelectionAvailable,
            multiTrackMerge,
            noteBpmMode,
            openEditDialog,
            openVibratoDialog,
            paramBlockContextMenu,
            paramBlockMenuContext,
            paramBlockToolActive,
            paramEditorMidiDragOver,
            rootTrack,
            s,
            setCtxMenu,
            setMidiDialogOpen,
            setParamBlockContextMenu,
            setVibratoDialogOpen,
            specifiedBpm,
            tf,
            vibratoApplyTarget,
            vibratoDialogMode,
            vibratoDialogOpen,
            vibratoDialogSession,
            vibratoInitialPresetId,
        ],
    );
}
