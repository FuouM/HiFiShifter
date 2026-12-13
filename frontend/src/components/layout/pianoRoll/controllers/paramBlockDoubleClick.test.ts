/**
 * Double-click on the param-block layer: a visible transition handle resets the
 * transition (curve restore for pitch, transition width 0 otherwise); a block body only
 * consumes the pending click candidate.
 */
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { MouseEvent as ReactMouseEvent } from "react";

import {
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX,
    type ParamBlock,
    type ParamBlockState,
} from "../paramBlocks";
import type { ParamBlockView } from "../paramBlockTypes";
import {
    handleParamBlockDoubleClick,
    type ParamBlockClickCandidate,
    type ParamBlockDoubleClickDeps,
} from "./paramBlockDoubleClick";

const NOW = 10_000;
const PX_PER_SEC = 100;

function block(id: string, startSec: number, endSec: number): ParamBlock {
    return {
        id,
        rootTrackId: "root",
        kind: "user",
        members: [],
        startSec,
        endSec,
        averageValue: 60,
    };
}

const left = block("a", 0, 1);
const right = block("b", 1, 2);

/** Hit rects as the kernel host reports them: `a` is selected, so its handle is live. */
const hitRects = [
    {
        id: "a",
        startSec: 0,
        endSec: 1,
        topPx: 50,
        heightPx: 20,
        averageValue: 60,
        centerYPx: 60,
        selected: true,
        transitionHandle: { sec: 1, leftId: "a", rightId: "b", widthSec: 0.1 },
    },
    {
        id: "b",
        startSec: 1,
        endSec: 2,
        topPx: 60,
        heightPx: 20,
        averageValue: 61,
        centerYPx: 70,
    },
];

/** Where the handle of `a` is drawn (right edge of `a`, above the higher block top). */
const HANDLE_X = 1 * PX_PER_SEC + PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX;
const HANDLE_Y = 50 - PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX;

function makeDeps(overrides: Partial<ParamBlockDoubleClickDeps> = {}) {
    const persistBlockTransition = vi.fn(async () => {});
    const persistPitchTransitionCurve = vi.fn(async () => {});
    const invalidateParamBlockSpec = vi.fn();
    const applyParamBlockEdit = vi.fn();
    const candidateRef: { current: ParamBlockClickCandidate | null } = { current: null };
    const deps: ParamBlockDoubleClickDeps = {
        paramBlockToolActive: true,
        suppressBlockDoubleClickUntilRef: { current: 0 },
        hostRef: {
            current: {
                getAxis: () => ({
                    pxPerSec: PX_PER_SEC,
                    scrollLeftPx: 0,
                    scrollTopPx: 0,
                    viewportWidthPx: 800,
                    dpr: 1,
                }),
                getParamBlockHitRects: () => hitRects,
            } as unknown as NonNullable<ParamBlockDoubleClickDeps["hostRef"]["current"]>,
        },
        paramBlocksWithValues: [left, right],
        paramBlockClickCandidateRef: candidateRef,
        paramBlockViewRef: { current: {} as ParamBlockView },
        applyParamBlockEditRef: { current: applyParamBlockEdit },
        paramBlockStateRef: { current: { framePeriodMs: 5 } as unknown as ParamBlockState },
        paramBlockSourceClipsRef: { current: [] },
        editParam: "pitch",
        persistBlockTransition,
        persistPitchTransitionCurve,
        invalidateParamBlockSpec,
        paramBlockHitSlopPx: 4,
        ...overrides,
    };
    return {
        deps,
        candidateRef,
        persistBlockTransition,
        persistPitchTransitionCurve,
        invalidateParamBlockSpec,
        applyParamBlockEdit,
    };
}

function dblClick(clientX: number, clientY: number) {
    const preventDefault = vi.fn();
    const event = {
        clientX,
        clientY,
        currentTarget: { getBoundingClientRect: () => ({ left: 0, top: 0 }) },
        preventDefault,
    } as unknown as ReactMouseEvent<HTMLCanvasElement>;
    return { event, preventDefault };
}

beforeEach(() => {
    vi.spyOn(performance, "now").mockReturnValue(NOW);
});
afterEach(() => {
    vi.restoreAllMocks();
});

test("does nothing while the block tool is inactive", () => {
    const t = makeDeps({ paramBlockToolActive: false });
    const { event, preventDefault } = dblClick(HANDLE_X, HANDLE_Y);
    handleParamBlockDoubleClick(t.deps, event);
    expect(preventDefault).not.toHaveBeenCalled();
    expect(t.persistPitchTransitionCurve).not.toHaveBeenCalled();
});

test("swallows a double-click inside the suppression window", () => {
    const t = makeDeps({ suppressBlockDoubleClickUntilRef: { current: NOW + 1 } });
    const { event, preventDefault } = dblClick(HANDLE_X, HANDLE_Y);
    handleParamBlockDoubleClick(t.deps, event);
    expect(preventDefault).toHaveBeenCalledOnce();
    expect(t.persistPitchTransitionCurve).not.toHaveBeenCalled();
    expect(t.invalidateParamBlockSpec).not.toHaveBeenCalled();
});

test("a pitch transition handle restores the committed curve", () => {
    const t = makeDeps();
    t.candidateRef.current = { blockId: "a", at: NOW };
    const { event, preventDefault } = dblClick(HANDLE_X, HANDLE_Y);
    handleParamBlockDoubleClick(t.deps, event);
    expect(preventDefault).toHaveBeenCalledOnce();
    expect(t.persistPitchTransitionCurve).toHaveBeenCalledWith(left, right, 0, {
        restoreOriginal: true,
    });
    expect(t.persistBlockTransition).not.toHaveBeenCalled();
    // A persisted block view owns the edit set: no local-only edit.
    expect(t.applyParamBlockEdit).not.toHaveBeenCalled();
    expect(t.invalidateParamBlockSpec).toHaveBeenCalledOnce();
    expect(t.candidateRef.current).toBeNull();
});

test("a non-pitch handle without a block view resets the width locally and persists it", () => {
    const t = makeDeps({ editParam: "volume", paramBlockViewRef: { current: null } });
    const { event } = dblClick(HANDLE_X, HANDLE_Y);
    handleParamBlockDoubleClick(t.deps, event);
    expect(t.applyParamBlockEdit).toHaveBeenCalledOnce();
    expect(t.persistBlockTransition).toHaveBeenCalledWith(left, right, 0);
    expect(t.persistPitchTransitionCurve).not.toHaveBeenCalled();
});

test("a block body only consumes a fresh click candidate", () => {
    const t = makeDeps();
    t.candidateRef.current = { blockId: "b", at: NOW - 100 };
    // Below every rect, but inside the candidate block's time span (1.5 s).
    const { event, preventDefault } = dblClick(150, 300);
    handleParamBlockDoubleClick(t.deps, event);
    expect(t.candidateRef.current).toBeNull();
    expect(preventDefault).not.toHaveBeenCalled();
    expect(t.persistBlockTransition).not.toHaveBeenCalled();
    expect(t.persistPitchTransitionCurve).not.toHaveBeenCalled();
});

test("a stale candidate off every block is left alone", () => {
    const t = makeDeps();
    const stale = { blockId: "b", at: NOW - 701 };
    t.candidateRef.current = stale;
    handleParamBlockDoubleClick(t.deps, dblClick(150, 300).event);
    expect(t.candidateRef.current).toBe(stale);
});
