/**
 * Param-block context menu: enable state from blocks + selection, and routing of the
 * chosen command to its target.
 */
import { expect, test, vi } from "vitest";

import type { ParamBlock } from "../paramBlocks";
import {
    buildParamBlockMenuContext,
    routeParamBlockMenuAction,
    type ParamBlockMenuActionDeps,
} from "./paramBlockMenu";

function block(id: string, kind: ParamBlock["kind"]): ParamBlock {
    return { id, rootTrackId: "root", kind, members: [], startSec: 0, endSec: 1, averageValue: 60 };
}

function context(overrides: Partial<Parameters<typeof buildParamBlockMenuContext>[0]> = {}) {
    return buildParamBlockMenuContext({
        canSplit: () => true,
        canRestoreGame: false,
        blocks: [block("a", "user"), block("g", "grouped")],
        selectedIds: [],
        selectedIdSet: new Set(),
        lastDeletedBlockCount: 0,
        editParam: "pitch",
        hasRangeSelection: false,
        ...overrides,
    });
}

test("selection-dependent commands follow the selected blocks", () => {
    const none = context();
    expect(none.canDelete).toBe(false);
    expect(none.canUngroup).toBe(false);
    expect(none.canNormalizePitch).toBe(false);

    const grouped = context({ selectedIds: ["g"], selectedIdSet: new Set(["g"]) });
    expect(grouped.canDelete).toBe(true);
    expect(grouped.canUngroup).toBe(true);
    expect(grouped.canNormalizePitch).toBe(true);

    const plain = context({ selectedIds: ["a"], selectedIdSet: new Set(["a"]) });
    expect(plain.canUngroup).toBe(false);
});

test("pitch normalization needs exactly one selected pitch block", () => {
    const two = { selectedIds: ["a", "g"], selectedIdSet: new Set(["a", "g"]) };
    expect(context(two).canNormalizePitch).toBe(false);
    expect(
        context({ selectedIds: ["a"], selectedIdSet: new Set(["a"]), editParam: "volume" })
            .canNormalizePitch,
    ).toBe(false);
});

test("parameter flags, restore state and split pass through", () => {
    const canSplit = () => false;
    const ctx = context({
        canSplit,
        canRestoreGame: true,
        lastDeletedBlockCount: 2,
        editParam: "dyn",
        hasRangeSelection: true,
    });
    expect(ctx.canSplit).toBe(canSplit);
    expect(ctx.canRestoreGame).toBe(true);
    expect(ctx.canRestoreDeleted).toBe(true);
    expect(ctx.hasSelection).toBe(true);
    expect({ isPitch: ctx.isPitch, isVolume: ctx.isVolume, isDyn: ctx.isDyn }).toEqual({
        isPitch: false,
        isVolume: false,
        isDyn: true,
    });
    expect(context({ editParam: "volume" }).isVolume).toBe(true);
});

function makeDeps() {
    return {
        openEditDialog: vi.fn(),
        openVibratoDialog: vi.fn(),
        handleSaveAsPitchRef: vi.fn(),
        handleExportMidiFromEditor: vi.fn(),
        handleEditOp: vi.fn(),
        runParamBlockOp: vi.fn(),
        closeMenu: vi.fn(),
    } satisfies ParamBlockMenuActionDeps;
}

test.each([
    "transposeCents",
    "transposeDegrees",
    "setPitch",
    "average",
    "smooth",
    "quantize",
    "meanQuantize",
])("edit op %s opens its edit dialog", (op) => {
    const deps = makeDeps();
    routeParamBlockMenuAction(deps, "edit", op);
    expect(deps.openEditDialog).toHaveBeenCalledWith(op);
    expect(deps.handleEditOp).not.toHaveBeenCalled();
    expect(deps.closeMenu).not.toHaveBeenCalled();
});

test("edit ops with their own target go there; the rest go to handleEditOp", () => {
    const deps = makeDeps();
    routeParamBlockMenuAction(deps, "edit", "addVibrato");
    routeParamBlockMenuAction(deps, "edit", "saveAsPitchRef");
    routeParamBlockMenuAction(deps, "edit", "exportMidi");
    routeParamBlockMenuAction(deps, "edit", "copy");
    // A name on Object.prototype is still a plain edit op.
    routeParamBlockMenuAction(deps, "edit", "toString");
    expect(deps.openVibratoDialog).toHaveBeenCalledWith("apply");
    expect(deps.handleSaveAsPitchRef).toHaveBeenCalledOnce();
    expect(deps.handleExportMidiFromEditor).toHaveBeenCalledOnce();
    expect(deps.handleEditOp.mock.calls).toEqual([["copy"], ["toString"]]);
    expect(deps.openEditDialog).not.toHaveBeenCalled();
});

test("block ops run through the shared op table and close the menu", () => {
    const deps = makeDeps();
    routeParamBlockMenuAction(deps, "paramBlock", "split");
    expect(deps.runParamBlockOp).toHaveBeenCalledWith("split", { snapToggleHeld: false });
    expect(deps.closeMenu).toHaveBeenCalledOnce();

    routeParamBlockMenuAction(deps, "paramBlock", "notAnOp");
    expect(deps.runParamBlockOp).toHaveBeenCalledOnce();
    expect(deps.closeMenu).toHaveBeenCalledTimes(2);
});
