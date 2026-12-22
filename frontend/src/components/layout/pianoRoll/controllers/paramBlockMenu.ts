/**
 * Param-block context menu: which commands are enabled for the current blocks and
 * selection, and where a chosen command goes (edit dialog, vibrato dialog, selection
 * action, edit op or the shared param-block op table).
 */
import type { ParamBlockCommandContext } from "../paramBlockCommandMenu";
import { logicalBlockId } from "../paramBlockTypes";
import { canGroupParamBlocks, type ParamBlock } from "../paramBlocks";
import { isDynParam } from "../paramRanges";
import { isParamBlockMenuOp, type ParamBlockMenuOp } from "../panel/paramBlockEditOps";
import type { ParamName } from "../types";

/** Menu enable state plus the parameter flags the menu renders by. */
export type ParamBlockMenuContext = ParamBlockCommandContext & {
    readonly isVolume: boolean;
    readonly isDyn: boolean;
};

/** Builds the enable state of the param-block context menu. */
export function buildParamBlockMenuContext(input: {
    readonly canSplit: ParamBlockCommandContext["canSplit"];
    readonly canRestoreGame: boolean;
    readonly blocks: readonly ParamBlock[];
    readonly selectedIds: readonly string[];
    readonly selectedIdSet: ReadonlySet<string>;
    readonly lastDeletedBlockCount: number;
    readonly editParam: ParamName;
    /** Whether a frame-range selection exists (`selectionUi` non-empty). */
    readonly hasRangeSelection: boolean;
}): ParamBlockMenuContext {
    const { blocks, selectedIds, selectedIdSet, editParam } = input;
    return {
        canSplit: input.canSplit,
        canGroup: canGroupParamBlocks(blocks, selectedIds),
        canUngroup: blocks.some(
            (block) => block.kind === "grouped" && selectedIdSet.has(logicalBlockId(block)),
        ),
        canDelete: selectedIds.length > 0,
        canRestoreGame: input.canRestoreGame,
        canRestoreDeleted: input.lastDeletedBlockCount > 0,
        canNormalizePitch: editParam === "pitch" && selectedIds.length === 1,
        hasSelection: input.hasRangeSelection,
        isPitch: editParam === "pitch",
        isVolume: editParam === "volume",
        isDyn: isDynParam(editParam),
    };
}

/** Edit-channel ops that open the one-shot edit dialog of the same name. */
const EDIT_DIALOG_OPS: Readonly<Record<string, true>> = {
    transposeCents: true,
    transposeDegrees: true,
    setPitch: true,
    average: true,
    smooth: true,
    quantize: true,
    meanQuantize: true,
};

/** Targets of {@link routeParamBlockMenuAction}. */
export type ParamBlockMenuActionDeps = {
    readonly openEditDialog: (dialog: string) => void;
    readonly openVibratoDialog: (mode: "apply") => void;
    readonly handleSaveAsPitchRef: () => unknown;
    readonly handleExportMidiFromEditor: () => unknown;
    readonly handleEditOp: (op: string) => unknown;
    readonly runParamBlockOp: (
        op: ParamBlockMenuOp,
        context: { readonly snapToggleHeld: boolean },
    ) => void;
    readonly closeMenu: () => void;
};

/** Runs one command picked from the param-block context menu. */
export function routeParamBlockMenuAction(
    deps: ParamBlockMenuActionDeps,
    channel: "paramBlock" | "edit",
    op: string,
): void {
    if (channel === "edit") {
        if (Object.hasOwn(EDIT_DIALOG_OPS, op)) {
            deps.openEditDialog(op);
            return;
        }
        switch (op) {
            case "addVibrato":
                deps.openVibratoDialog("apply");
                return;
            case "saveAsPitchRef":
                void deps.handleSaveAsPitchRef();
                return;
            case "exportMidi":
                void deps.handleExportMidiFromEditor();
                return;
            default:
                void deps.handleEditOp(op);
                return;
        }
    }
    /*
     * 与键盘通道共用同一张 op 表（paramBlockEditOps）。这里**不再**写第二份
     * switch —— 上一版两边各写一份，selectAll / deselect 只在键盘侧存在，
     * 而键盘侧因为通道判据写错整条失效，于是「菜单能用、快捷键不行」。
     */
    if (isParamBlockMenuOp(op)) deps.runParamBlockOp(op, { snapToggleHeld: false });
    deps.closeMenu();
}
