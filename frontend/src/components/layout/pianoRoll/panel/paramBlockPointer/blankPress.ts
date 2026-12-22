/**
 * Press on empty space of the block layer: create a block (modifier held, drag
 * to size) or start a range selection.
 */

import { seekPlayhead } from "../../../../../features/session/thunks/transportThunks";
import { setPlayheadSec } from "../../../../../features/session/slices/transportSlice";
import {
    firstBinding,
    isModifierActive,
    isNoneBinding,
} from "../../../../../features/keybindings/keybindingsSlice";
import { removeRangeAtFrame, selectionFromFrames } from "../../paramSelection";
import { expandParamBlockSelection } from "../../paramBlockSelection";
import { resolveBlockAnchor } from "../../paramBlockSelectionGesture";
import { selectionForRangeDrag } from "../../paramSelectionDrag";
import {
    captureParamBlockCreateCurve,
    enqueueParamBlockCreateCommit,
} from "../../paramBlockCreationTransaction";
import { frontendLog } from "../../../../../services/frontendLog";
import { createParamBlockWritePlan } from "../paramBlockCreateWritePlan";
import { reportParamBlockWriteFailure } from "../paramBlockFailureReporting";
import { toFrame } from "../../paramBlockProjection";
import { startPointerGesture } from "../../gestures/pointerGesture";
import {
    blocksFromViewForPanel,
    applyFullResSegmentsToParamView,
    projectParamBlockCreatePreviewFromBase,
    shiftParamBlockCurveValuesToTarget,
    resolveParamBlockCreateSpan,
    createParamBlock,
    clipAtParamBlockCreateSpan,
    resolveCreatedParamBlockValue,
    newParamBlockId,
} from "../../paramBlocks";
import { resolveParamBlockPanelValues } from "../../paramBlockFrame";
import { buildParamBlockRenderSpec, type ParamBlockRenderBlock } from "../../paramBlockRenderSpec";
import { adoptParamBlockVisualStructureAfterCreate } from "../../paramBlockVisualTransaction";
import { stampParamBlockCurveIntent } from "../../paramBlockPreviewRelease";
import { getDrawPreviewValue } from "../../paramValuePreviewLogic";
import {
    resolveParamBlockCreateShape,
    resolveParamBlockModifierSnapshot,
    type ParamBlockCreateShape,
} from "../../paramBlockModifierPolicy";
import {
    clearParamBlockSnapHighlight,
    publishParamBlockSnapHighlight,
    resolveParamBlockTimeSnapResult,
} from "../../paramBlockSnap";
import { viewportPxToSec } from "../../../renderKernel/timelineAxis.js";
import type { ParamBlockPressContext, ParamBlockCreateHandoff } from "./types";
import type { ParamBlockPointerDownResult } from "../../gestures/pointerDeps";

export function handleParamBlockBlankPress(
    ctx: ParamBlockPressContext,
    locals: { readonly createBlock: boolean; readonly createFlat: boolean },
): ParamBlockPointerDownResult {
    const {
        paramBlockToolActive,
        s,
        hostRef,
        pxPerSecRef,
        paramBlockClips,
        mergedKeybindings,
        paramBlockStateRef,
        paramBlockGestureSerialRef,
        paramBlockCreateCommitRef,
        paramBlockResizeRef,
        paramBlockInteractionCurveRef,
        paramBlockCreateReleaseRafRef,
        paramBlockDragActivityRef,
        paramBlockActiveGestureTokenRef,
        paramBlockDragSnapshotRef,
        paramBlockDragCommitRef,
        editParam,
        projectScaleAtSec,
        effectiveProjectScale,
        paramBlockViewRef,
        kernelDataRef,
        paramViewRef,
        rootTrackId,
        paramBlockValueCacheRef,
        paramAuthoritySnapshot,
        getAuthorityWatermark,
        yToValue,
        paramBlockEpochRef,
        publishParamValuePreview,
        paramBlocksWithValues,
        bounds,
        valueToY,
        paramBlockSpecColors,
        publishParamBlockVisualTransaction,
        resetLiveEditPreview,
        applyDenseToLiveEdit,
        requestWaveformRepaint,
        invalidate,
        liveEditActiveRef,
        paramBlockVisualTransactionRef,
        paramBlockSourceClipsRef,
        setParamBlockState,
        applyParamBlockEditRef,
        blockPersistence,
        bumpRefreshToken,
        bumpParamBlockStructure,
        onParamCommitSucceeded,
        setParamBlockSelection,
        selectionRef,
        dispatch,
        paramBlockAnchorRef,
        setParamBlockContextMenu,
    } = ctx.deps;
    const { hit, sLive, paramBlockSpec } = ctx;
    const { createBlock, createFlat } = locals;

    /*
     * Alt + 左键在空白处拖动 = 快速新建块。普通左键 / Ctrl+左键
     * 属于选区手势，不能与创建抢占。
     */
    if (paramBlockToolActive && (createBlock || createFlat) && !hit.contextMenu) {
        let createShape: ParamBlockCreateShape = createFlat ? "flat" : "normal";
        const createStartSec = hit.sec;
        const createStartClientX = hit.clientX;
        const createStartClientY = hit.clientY;
        const createStartValue = hit.pointerValue(createStartClientY);
        const snapCreateResult = (sec: number, toggle: boolean) =>
            resolveParamBlockTimeSnapResult({
                rawSec: sec,
                settings: sLive.timelineSnap,
                grid: s.project.gridSize,
                bpm: s.bpm,
                beatsPerBar: Math.max(1, Math.round(sLive.beats || 4)),
                tempoMap: sLive.tempoMap,
                pxPerSec: hostRef.current?.getAxis()?.pxPerSec ?? pxPerSecRef.current,
                clips: paramBlockClips,
                tracks: sLive.tracks,
                selectedClipIds: sLive.multiSelectedClipIds,
                playheadSec: sLive.playheadSec,
                originSec: createStartSec,
                toggleModifierActive: toggle,
            });
        const snapCreateAt = (sec: number, toggle: boolean): number => {
            const result = snapCreateResult(sec, toggle);
            publishParamBlockSnapHighlight(result);
            return result.sec;
        };
        const noSnapKb = firstBinding(mergedKeybindings["modifier.clipNoSnap"]);
        const createNoSnap = (event: {
            shiftKey: boolean;
            altKey: boolean;
            ctrlKey: boolean;
            metaKey: boolean;
        }) =>
            noSnapKb !== undefined && !isNoneBinding(noSnapKb) && isModifierActive(noSnapKb, event);
        const createSnapToggle = createNoSnap({
            shiftKey: hit.shiftKey === true,
            altKey: hit.altKey === true,
            ctrlKey: hit.ctrlKey === true,
            metaKey: hit.metaKey === true,
        });
        const createEffectiveSnap = sLive.timelineSnap.enabled !== createSnapToggle;
        let createSpan = resolveParamBlockCreateSpan({
            framePeriodMs: paramBlockStateRef.current.framePeriodMs,
            anchorSec: createStartSec,
            pointerSec: createStartSec,
            snapToGrid: (sec) => snapCreateAt(sec, false),
            snapEnabled: createEffectiveSnap,
            minBlockSec: paramBlockStateRef.current.framePeriodMs / 1000,
        });
        let createCommitted = false;
        let createActivated = false;
        let lastCreateEvent: globalThis.PointerEvent | null = null;
        let preserveCreatePreview = false;
        const createId = newParamBlockId();
        const createToken = ++paramBlockGestureSerialRef.current;
        const previousCreateHandoff = paramBlockCreateCommitRef.current;
        const previousCreatePreview = paramBlockResizeRef.current;
        const previousInteractionCurve = paramBlockInteractionCurveRef.current;
        if (paramBlockCreateReleaseRafRef.current !== null) {
            cancelAnimationFrame(paramBlockCreateReleaseRafRef.current);
            paramBlockCreateReleaseRafRef.current = null;
        }
        paramBlockCreateCommitRef.current = null;
        paramBlockDragActivityRef.current.pointerGestureToken = createToken;
        // The new gesture takes over the previous visible curve.
        paramBlockActiveGestureTokenRef.current = null;
        paramBlockDragSnapshotRef.current = null;
        paramBlockDragCommitRef.current = null;
        const ownsCreatePreview = () => paramBlockResizeRef.current?.createdBlockId === createId;
        let createValue = createStartValue;
        const resolveCreateBlockValue = (value: number): number =>
            s.paramBlockFollowPitch && editParam === "pitch"
                ? getDrawPreviewValue({
                      editParam: "pitch",
                      rawValue: value,
                      effectiveSnap: true,
                      pitchSnapUnit: s.pitchSnapUnit === "midi_note" ? "semitone" : s.pitchSnapUnit,
                      projectScale:
                          s.pitchSnapUnit === "scale"
                              ? (projectScaleAtSec(createSpan.startSec) ?? effectiveProjectScale)
                              : undefined,
                      pitchSnapToleranceCents: s.pitchSnapToleranceCents,
                  })
                : value;
        const createLayoutBasis = paramBlockViewRef.current;
        const createBaseSpec = paramBlockSpec ?? kernelDataRef.current.paramBlocks;
        const createCurveBase = captureParamBlockCreateCurve(
            paramViewRef.current,
            kernelDataRef.current.paramEditorFrame?.view?.key === paramViewRef.current?.key
                ? (kernelDataRef.current.paramEditorFrame?.view ??
                      paramBlockInteractionCurveRef.current)
                : paramBlockInteractionCurveRef.current,
        );
        const createBaseBlocks =
            createLayoutBasis && rootTrackId
                ? resolveParamBlockPanelValues({
                      blocks: blocksFromViewForPanel(rootTrackId, createLayoutBasis),
                      param: editParam,
                      paramView: createCurveBase,
                      fallbackValue: 0,
                      previousValues: paramBlockValueCacheRef.current,
                      allowFallback: false,
                  }).map((block) => ({ ...block, selected: false, grouped: false }))
                : (createBaseSpec?.blocks ?? []);
        const createStableValues = new Map(
            createBaseBlocks
                .filter(
                    (block) => block.averageValue != null && Number.isFinite(block.averageValue),
                )
                .map((block) => [
                    block.id,
                    {
                        startSec: block.startSec,
                        endSec: block.endSec,
                        value: block.averageValue!,
                    },
                ]),
        );
        for (const block of hostRef.current?.getParamBlockHitRects() ?? []) {
            createStableValues.set(block.id, {
                startSec: block.startSec,
                endSec: block.endSec,
                value: block.averageValue,
            });
        }
        const createAuthorityCurveRevision = paramAuthoritySnapshot.curveRevision;
        const createAuthorityRequestSeqAtCommit = getAuthorityWatermark().issuedRequestSeq;
        const updateCreatePreview = (event: {
            clientX: number;
            clientY: number;
            ctrlKey: boolean;
            shiftKey: boolean;
            altKey: boolean;
            metaKey: boolean;
        }) => {
            const modifierSnapshot = resolveParamBlockModifierSnapshot({
                event,
                keybindings: mergedKeybindings,
            });
            createShape = resolveParamBlockCreateShape({
                previous: createShape,
                snapshot: modifierSnapshot,
            });
            const flatten = createShape === "flat";
            const noSnap = createNoSnap(event);
            const axis = hostRef.current?.getAxis();
            if (axis === undefined) return;
            const canvasRect = hit.captureTarget.getBoundingClientRect();
            const pointerSec = viewportPxToSec(axis, event.clientX - canvasRect.left);
            createSpan = resolveParamBlockCreateSpan({
                framePeriodMs: paramBlockStateRef.current.framePeriodMs,
                anchorSec: createStartSec,
                pointerSec,
                snapToGrid: (sec) => snapCreateAt(sec, false),
                snapEnabled: sLive.timelineSnap.enabled !== noSnap,
                minBlockSec: paramBlockStateRef.current.framePeriodMs / 1000,
            });
            const axisValue = yToValue(
                editParam,
                event.clientY - canvasRect.top,
                canvasRect.height,
            );
            createValue = resolveCreatedParamBlockValue({
                pointerValue: editParam === "pitch" ? axisValue - 0.5 : axisValue,
                param: editParam,
                pitchSnapEnabled: s.pitchSnapEnabled,
                pitchSnapUnit: s.pitchSnapUnit === "midi_note" ? "semitone" : s.pitchSnapUnit,
                pitchSnapToleranceCents: s.pitchSnapToleranceCents,
                projectScale: projectScaleAtSec(createSpan.startSec) ?? effectiveProjectScale,
                toggleModifierActive: noSnap,
            });
            const createBlockValue = resolveCreateBlockValue(createValue);
            paramBlockResizeRef.current = {
                blockId: "__create__",
                edge: "right",
                pointerClientX: createStartClientX,
                startSec: createSpan.startSec,
                endSec: createSpan.endSec,
                neighborStartSec: null,
                neighborEndSec: null,
                resizeCandidates: [],
                baseBlockSpans: [],
                createBaseBlocks,
                createdBlockId: createId,
                epoch: paramBlockEpochRef.current,
                resizePlan: null,
                targetSec: createSpan.endSec,
                targetFrame: toFrame(createSpan.endSec, paramBlockStateRef.current.framePeriodMs),
                value: createBlockValue,
            };
            /*
             * 新建块也要报读数：这一笔把块定在什么值上，与画笔落笔同义。
             * 读数入口与拖块共用（同一个合帧 setState），不另写一份。
             */
            if (sLive.showParamValuePopup) {
                publishParamValuePreview({
                    clientX: event.clientX,
                    clientY: event.clientY,
                    value: createBlockValue,
                });
            }
            if (createBaseSpec !== null) {
                const preview = projectParamBlockCreatePreviewFromBase({
                    framePeriodMs: paramBlockStateRef.current.framePeriodMs,
                    baseBlocks: createBaseBlocks,
                    startSec: createSpan.startSec,
                    endSec: createSpan.endSec,
                    createId,
                    value: createBlockValue,
                });
                const blocks: ParamBlockRenderBlock[] = preview.map((raw) => {
                    const block = raw as ParamBlockRenderBlock & {
                        readonly grouped?: boolean;
                        readonly transitionSec?: number;
                    };
                    const existing =
                        paramBlocksWithValues.find((item) => item.id === block.id) ??
                        paramBlocksWithValues.find((item) => item.userBlockId === block.id);
                    const created = block.id === createId;
                    return {
                        id: block.id,
                        userBlockId: block.userBlockId ?? existing?.userBlockId,
                        startSec: block.startSec,
                        endSec: block.endSec,
                        averageValue:
                            block.averageValue ?? existing?.averageValue ?? createBlockValue,
                        logicalCenterValue: existing?.manualValue,
                        frameCenterValue: created ? createBlockValue : undefined,
                        displayCenterValue: created
                            ? createBlockValue
                            : (block.displayCenterValue ?? null),
                        displayCenterSnapToSemitone: created
                            ? false
                            : existing?.manualValue == null,
                        selected: created,
                        grouped: block.grouped === true,
                        transitionSec: block.transitionSec ?? existing?.transitionSec,
                        centerPolicy: created ? "locked" : "live",
                    };
                });
                const previewSpec = buildParamBlockRenderSpec({
                    blocks,
                    param: editParam,
                    valueMin: bounds.min,
                    valueMax: bounds.max,
                    valueToY: (value, heightPx) => valueToY(editParam, value, heightPx),
                    colors: paramBlockSpecColors,
                    curveOwned: paramBlockViewRef.current !== null,
                });
                kernelDataRef.current.paramBlocks = previewSpec;
                publishParamBlockVisualTransaction("create", previewSpec);
            }
            if (createCurveBase !== null) {
                const fp = Math.max(1e-6, createCurveBase.framePeriodMs);
                const stride = Math.max(1, createCurveBase.stride);
                const startFrame = Math.max(
                    0,
                    (createLayoutBasis ? Math.round : Math.floor)(
                        (createSpan.startSec * 1000) / fp,
                    ),
                );
                const endFrame = Math.max(
                    startFrame,
                    (createLayoutBasis ? Math.round : Math.ceil)((createSpan.endSec * 1000) / fp) -
                        1,
                );
                const source: number[] = [];
                for (let frame = startFrame; frame <= endFrame; frame += 1) {
                    const index = Math.round((frame - createCurveBase.startFrame) / stride);
                    const value = createCurveBase.edit[index];
                    source.push(value !== undefined && Number.isFinite(value) ? value : 0);
                }
                resetLiveEditPreview(createCurveBase);
                const shiftedValues = shiftParamBlockCurveValuesToTarget({
                    values: source,
                    target: resolveCreateBlockValue(createValue),
                    param: editParam,
                    flatten,
                    curveOwned: paramBlockViewRef.current !== null,
                });
                applyDenseToLiveEdit(
                    createCurveBase,
                    startFrame,
                    shiftedValues,
                    createCurveBase.startFrame,
                    endFrame,
                    "draw",
                );
                paramBlockInteractionCurveRef.current = {
                    ...createCurveBase,
                    preview: {
                        base: createCurveBase,
                        patches: [{ startFrame, values: shiftedValues }],
                        affectedRanges: [{ startFrame, frameCount: source.length }],
                        blockValues: createStableValues,
                    },
                    edit: applyFullResSegmentsToParamView({
                        paramView: createCurveBase,
                        segments: [{ startFrame, values: shiftedValues }],
                    }).edit,
                };
                requestWaveformRepaint();
            }
            hostRef.current?.paintNow();
            invalidate();
        };
        if (liveEditActiveRef) liveEditActiveRef.current = true;
        startPointerGesture({
            pointerId: hit.pointerId,
            captureTarget: hit.captureTarget,
            onMove: (event) => {
                if ((event.buttons & 1) !== 1) return;
                const dx = event.clientX - createStartClientX;
                const dy = event.clientY - createStartClientY;
                if (!createActivated) {
                    if (Math.abs(dx) < 4 && Math.abs(dy) < 4) return;
                    createActivated = true;
                }
                lastCreateEvent = event;
                hit.edgeScroll?.track(event.clientX, event.clientY, (clientX, clientY) => {
                    const source = lastCreateEvent;
                    if (source === null) return;
                    /*
                     * 直接复用同一份预览逻辑，只替换坐标；
                     * 修饰键从最后一次真实事件快照读取。
                     */
                    updateCreatePreview({
                        clientX,
                        clientY: clientY ?? source.clientY,
                        ctrlKey: source.ctrlKey,
                        shiftKey: source.shiftKey,
                        altKey: source.altKey,
                        metaKey: source.metaKey,
                    });
                });
                updateCreatePreview(event);
            },
            onEnd: (reason, event) => {
                hit.edgeScroll?.stop();
                if (sLive.showParamValuePopup) publishParamValuePreview(null);
                const activity = paramBlockDragActivityRef.current;
                if (activity.pointerGestureToken === createToken)
                    activity.pointerGestureToken = null;
                if (reason === "up" && event !== null) {
                    const dx = event.clientX - createStartClientX;
                    const dy = event.clientY - createStartClientY;
                    if (!createActivated && Math.hypot(dx, dy) >= 4) {
                        createActivated = true;
                    }
                    if (createActivated) updateCreatePreview(event);
                }
                if (reason === "up" && createActivated && !createCommitted) {
                    createCommitted = true;
                    const finalPreviewSpec = kernelDataRef.current.paramBlocks ?? null;
                    if (finalPreviewSpec !== null) {
                        publishParamBlockVisualTransaction("create", finalPreviewSpec);
                        // 盖上「权威水位 + 曲线意图」；否则释放判据只能退回几何相等。
                        const createTx = paramBlockVisualTransactionRef.current;
                        if (createTx !== null) {
                            createTx.curveRevisionAtStart = createAuthorityCurveRevision;
                            createTx.authorityRequestSeqAtCommit =
                                createAuthorityRequestSeqAtCommit;
                            stampParamBlockCurveIntent(
                                createTx,
                                (createCurveBase ?? paramViewRef.current) !== null,
                            );
                        }
                    }
                    const clip =
                        clipAtParamBlockCreateSpan({
                            clips: paramBlockSourceClipsRef.current,
                            startSec: createSpan.startSec,
                            endSec: createSpan.endSec,
                        }) ?? undefined;
                    if (clip !== undefined || paramBlockViewRef.current !== null) {
                        const created = createParamBlock({
                            state: paramBlockStateRef.current,
                            clip,
                            clips: paramBlockSourceClipsRef.current,
                            blockId: createId,
                            startSec: createSpan.startSec,
                            endSec: createSpan.endSec,
                            value: resolveCreateBlockValue(createValue),
                        });
                        if (created.ok) {
                            setParamBlockState(created.state);
                            paramBlockVisualTransactionRef.current =
                                adoptParamBlockVisualStructureAfterCreate(
                                    paramBlockVisualTransactionRef.current,
                                    created.state.editSet,
                                    createId,
                                    paramBlockResizeRef,
                                );
                        } else applyParamBlockEditRef.current?.(created);
                        preserveCreatePreview = created.ok;
                        /*
                         * 显式标注成 ref 的元素类型：字面量推断会漏掉
                         * `curveRevisionCommitted`（它只在提交成功后写入）。
                         */
                        const createHandoff: ParamBlockCreateHandoff | null = created.ok
                            ? {
                                  blockId: createId,
                                  startedAt: performance.now(),
                                  curveRevisionAtStart: createAuthorityCurveRevision,
                                  authorityRequestSeqAtCommit: createAuthorityRequestSeqAtCommit,
                                  requiresCurveAuthority: rootTrackId !== null,
                                  committed: rootTrackId === null,
                                  committedSegments: undefined as
                                      | readonly {
                                            startFrame: number;
                                            values: readonly number[];
                                        }[]
                                      | undefined,
                              }
                            : null;
                        if (createHandoff !== null) {
                            paramBlockCreateCommitRef.current = createHandoff;
                        }
                        if (created.ok && rootTrackId !== null) {
                            const curveBase = createCurveBase ?? paramViewRef.current;
                            /**
                             * 本槽算出的逐帧补丁（成功后抄进 handoff / 事务）。
                             * prepare 在冲突重基时会被再调一次，所以要 mutable。
                             */
                            let preparedCreateSegments:
                                | readonly {
                                      readonly startFrame: number;
                                      readonly values: readonly number[];
                                  }[]
                                | undefined;
                            const prepareCreate = createParamBlockWritePlan({
                                state: created.state,
                                rootTrackId,
                                editParam,
                                curveBase,
                                layoutBasis: createLayoutBasis,
                                span: createSpan,
                                value: resolveCreateBlockValue(createValue),
                                shape: createShape,
                                onSegments: (segments) => {
                                    preparedCreateSegments = segments;
                                },
                            });
                            void enqueueParamBlockCreateCommit({
                                activity: paramBlockDragActivityRef,
                                liveActive: liveEditActiveRef,
                                run: () =>
                                    blockPersistence.commitPlan({
                                        kind: "create",
                                        rootTrackId,
                                        prepare: prepareCreate,
                                    }),
                                onSettled: () => {
                                    blockPersistence.flushReadback();
                                    bumpRefreshToken();
                                    bumpParamBlockStructure();
                                    invalidate();
                                },
                            })
                                .then((result) => {
                                    if (createHandoff === null) return;
                                    const createTxNow = paramBlockVisualTransactionRef.current;
                                    if (preparedCreateSegments !== undefined) {
                                        createHandoff.committedSegments = preparedCreateSegments;
                                        if (createTxNow !== null) {
                                            createTxNow.committedSegments = preparedCreateSegments;
                                        }
                                    }
                                    /*
                                     * 回包里的新曲线代次是释放判据的唯一证据；
                                     * 没有它（纯布局提交 / 曲线上传路径）就退回
                                     * 「几何已到位」。
                                     */
                                    const committedCurveRevision = result?.curveRevision;
                                    createHandoff.curveRevisionCommitted = committedCurveRevision;
                                    if (createTxNow !== null) {
                                        createTxNow.curveRevisionCommitted = committedCurveRevision;
                                    }
                                    createHandoff.authorityRequestSeqAtCommit =
                                        getAuthorityWatermark().issuedRequestSeq;
                                    createHandoff.committed = true;
                                    /*
                                     * 只有**没有曲线片段**的提交才允许按几何释放。
                                     * 无条件置 false 会让新建块也按几何释放 ——
                                     * 那就是「先回弹」。
                                     */
                                    createHandoff.requiresCurveAuthority =
                                        preparedCreateSegments !== undefined &&
                                        createLayoutBasis !== null;
                                    onParamCommitSucceeded();
                                })
                                .catch((error) => {
                                    frontendLog(
                                        "error",
                                        "[pianoRoll] create block commit failed",
                                        error,
                                    );
                                    reportParamBlockWriteFailure(error);
                                    if (createHandoff !== null) {
                                        createHandoff.committed = true;
                                        createHandoff.requiresCurveAuthority = false;
                                    }
                                    if (ownsCreatePreview()) {
                                        paramBlockCreateCommitRef.current = null;
                                        paramBlockResizeRef.current = null;
                                        paramBlockVisualTransactionRef.current = null;
                                        paramBlockInteractionCurveRef.current = null;
                                        const pvNow = paramViewRef.current;
                                        if (pvNow !== null) resetLiveEditPreview(pvNow);
                                    }
                                });
                        }
                        {
                            const finalFramePeriod = paramBlockStateRef.current.framePeriodMs;
                            const finalStart = toFrame(createSpan.startSec, finalFramePeriod);
                            const finalEnd = Math.max(
                                finalStart + 1,
                                toFrame(createSpan.endSec, finalFramePeriod),
                            );
                            setParamBlockSelection(
                                selectionFromFrames(finalStart, finalEnd - finalStart),
                            );
                        }
                        if (!created.ok || rootTrackId === null) {
                            if (!created.ok) {
                                const pvNow = paramViewRef.current;
                                if (pvNow !== null) resetLiveEditPreview(pvNow);
                            }
                            liveEditActiveRef.current =
                                activity.pendingCommits > 0 ||
                                activity.pointerGestureToken !== null;
                        }
                    } else {
                        const pvNow = paramViewRef.current;
                        if (pvNow !== null) resetLiveEditPreview(pvNow);
                        if (liveEditActiveRef)
                            liveEditActiveRef.current =
                                activity.pendingCommits > 0 ||
                                activity.pointerGestureToken !== null;
                    }
                } else {
                    const pvNow = paramViewRef.current;
                    if (pvNow !== null) resetLiveEditPreview(pvNow);
                    if (liveEditActiveRef)
                        liveEditActiveRef.current =
                            activity.pendingCommits > 0 || activity.pointerGestureToken !== null;
                }
                if (!preserveCreatePreview) {
                    paramBlockVisualTransactionRef.current = null;
                    paramBlockCreateCommitRef.current = previousCreateHandoff;
                    paramBlockResizeRef.current = previousCreatePreview;
                    paramBlockInteractionCurveRef.current = previousInteractionCurve;
                    const pvNow = paramViewRef.current;
                    if (pvNow) resetLiveEditPreview(pvNow);
                    blockPersistence.flushReadback();
                }
                bumpParamBlockStructure();
                invalidate();
                clearParamBlockSnapHighlight();
            },
            registerEnd: hit.setActivePointerGestureEnd,
            clearEnd: hit.clearActivePointerGestureEnd,
        });
        return { handled: true, seekOnClick: false };
    }
    const framePeriodMs = paramBlockStateRef.current.framePeriodMs;
    const anchorFrame = toFrame(hit.sec, framePeriodMs);
    const startClientX = hit.clientX;
    const originalSelection = selectionRef.current;
    const baseSelection = hit.multiSelect ? originalSelection : null;
    const mode = hit.multiSelect ? "add" : "replace";
    let moved = false;
    let lastX = startClientX;
    const seekFollowingPointer = (clientX: number) => {
        if (!sLive.paramEditorSeekPlayheadEnabled) return;
        const sec = hit.secAtClientX(clientX);
        dispatch(setPlayheadSec(sec));
        void dispatch(seekPlayhead(sec));
    };
    const update = (clientX: number, seek: boolean) => {
        lastX = clientX;
        if (!moved && Math.abs(clientX - startClientX) < 3) return;
        moved = true;
        const pointerFrame = toFrame(hit.secAtClientX(clientX), framePeriodMs);
        const raw = selectionForRangeDrag({
            base: baseSelection,
            anchorFrame,
            pointerFrame,
            mode,
        });
        const expanded =
            raw === null
                ? null
                : expandParamBlockSelection(paramBlockViewRef.current?.blocks ?? [], raw);
        setParamBlockSelection(expanded !== null && expanded.length > 0 ? expanded : raw);
        if (seek) seekFollowingPointer(clientX);
    };
    startPointerGesture({
        pointerId: hit.pointerId,
        captureTarget: hit.captureTarget,
        onMove: (event) => {
            if ((event.buttons & 1) !== 1) return;
            hit.edgeScroll?.track(event.clientX, event.clientY, () => {
                update(lastX, true);
            });
            update(event.clientX, true);
        },
        onEnd: (reason, event) => {
            hit.edgeScroll?.stop();
            if (reason !== "up") {
                setParamBlockSelection(originalSelection);
                return;
            }
            if (event && moved) update(event.clientX, true);
            if (!moved) {
                if (hit.multiSelect) {
                    setParamBlockSelection(removeRangeAtFrame(originalSelection, anchorFrame));
                } else {
                    setParamBlockSelection(null);
                }
                paramBlockAnchorRef.current = null;
            } else {
                if (event) seekFollowingPointer(event.clientX);
                const startBlock = paramBlockViewRef.current?.blocks.find(
                    (block) =>
                        anchorFrame >= block.startFrame && anchorFrame < block.endFrameExclusive,
                );
                paramBlockAnchorRef.current =
                    startBlock !== undefined
                        ? {
                              blockId: startBlock.userBlockId ?? startBlock.id,
                              frame: anchorFrame,
                          }
                        : resolveBlockAnchor({
                              blocks: paramBlockViewRef.current?.blocks ?? [],
                              anchor: null,
                              selection: selectionRef.current,
                              playheadFrame: anchorFrame,
                          });
            }
            setParamBlockContextMenu(null);
        },
        registerEnd: hit.setActivePointerGestureEnd,
        clearEnd: hit.clearActivePointerGestureEnd,
    });
    return { handled: true, seekOnClick: true };
}
