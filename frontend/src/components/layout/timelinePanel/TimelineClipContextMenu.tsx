/**
 * Clip context menu of the timeline panel: target resolution (selection, overlapping
 * fades, playhead split) and the action handlers behind each menu item.
 */

import React from "react";
import { isClipSplittableAtSec } from "../timeline/splitTargets";
import { defaultFadeDirFor } from "../timeline/reaperFade";
import {
    setClipsStateBulkRemote,
    scanAndConvertFakeStereoRemote,
    glueClipsRemote,
    convertClipsToPitchReferenceRemote,
    updatePitchReferenceRemote,
    removeClipsRemote,
} from "../../../features/session/thunks/timelineThunks";
import { setClipMuted, setClipFades } from "../../../features/session/slices/documentSlice";
import { batch } from "react-redux";
import { collectFadeContextClips } from "../timeline/clipFadeContext";
import { webApi } from "../../../services/webviewApi";
import { ClipContextMenu } from "../timeline";
import { expandClipIdsWithGroups } from "../timeline/hooks/useGroupExpansion";
import { resolveQuickExportClipIds } from "../timeline/quickExportSelection";
import { frontendLog } from "../../../services/frontendLog";
import { toggleClipLoop } from "../../../features/session/clipLoop";
import { openMidiEditor } from "../../../features/midiEditor/openMidiEditor";
import { store } from "../../../app/store";
import type { TimelineStateResult } from "../timeline/hooks/useTimelineState";
import type { UseTimelineClipActionsResult } from "../timeline/hooks/useTimelineClipActions";
import type { useTimelineMidiActions } from "../timeline/hooks/useTimelineMidiActions";
import type { useTimelinePitchReference } from "../timeline/hooks/useTimelinePitchReference";
import type { TimelineViewportAccess } from "../timeline/hooks/timelineViewportAccess";

type ClipActions = UseTimelineClipActionsResult;
type MidiActions = ReturnType<typeof useTimelineMidiActions>;

export interface TimelineClipContextMenuProps {
    contextMenu: NonNullable<ClipActions["contextMenu"]>;
    s: TimelineStateResult["s"];
    sessionRef: TimelineStateResult["sessionRef"];
    dispatch: TimelineStateResult["dispatch"];
    beatFromClientX: TimelineStateResult["beatFromClientX"];
    viewportAccess: TimelineViewportAccess;
    multiSelectedClipIds: string[];
    setContextMenu: ClipActions["setContextMenu"];
    setMultiSelectedClipIds: ClipActions["setMultiSelectedClipIds"];
    copyClips: ClipActions["copyClips"];
    cutClips: ClipActions["cutClips"];
    replaceClipSources: ClipActions["replaceClipSources"];
    splitClipIdsAtPlayhead: ClipActions["splitClipIdsAtPlayhead"];
    groupClips: ClipActions["groupClips"];
    ungroupClips: ClipActions["ungroupClips"];
    normalizeClips: ClipActions["normalizeClips"];
    openReplaceMidiForClip: MidiActions["openReplaceMidiForClip"];
    openSplitMidiForClip: MidiActions["openSplitMidiForClip"];
    handleExportMidi: MidiActions["handleExportMidi"];
    pitchReference: ReturnType<typeof useTimelinePitchReference>;
    setQuickExportDialog: React.Dispatch<
        React.SetStateAction<{ open: boolean; clipIds: string[] }>
    >;
    setSilenceDialogIds: React.Dispatch<React.SetStateAction<string[] | null>>;
    openRateBadgeMenu: (clipId: string, screenX: number, screenY: number) => void;
}

/** Right-click menu of a timeline clip: resolves the target set and wires every clip action. */
export function TimelineClipContextMenu({
    contextMenu,
    s,
    sessionRef,
    dispatch,
    beatFromClientX,
    viewportAccess,
    multiSelectedClipIds,
    setContextMenu,
    setMultiSelectedClipIds,
    copyClips,
    cutClips,
    replaceClipSources,
    splitClipIdsAtPlayhead,
    groupClips,
    ungroupClips,
    normalizeClips,
    openReplaceMidiForClip,
    openSplitMidiForClip,
    handleExportMidi,
    pitchReference,
    setQuickExportDialog,
    setSilenceDialogIds,
    openRateBadgeMenu,
}: TimelineClipContextMenuProps) {
    const ctxClip = s.clips.find((c) => c.id === contextMenu.clipId);
    if (!ctxClip) return null;

    const selectedIds = resolveQuickExportClipIds({
        contextClipId: contextMenu.clipId,
        multiSelectedClipIds,
    });
    const selectedClips = s.clips.filter((c) => selectedIds.includes(c.id));

    // 右键位置的工程时间：**必须**用与渲染模式无关的视口
    // 访问器。旧实现读原生 scroller 的 bounds + scrollLeft；
    // 内核模式下 `scrollRef.current` 为 null，原写法会静默退化
    // 成 `ctxClip.startSec`，于是"指针下有哪些重叠的淡变 clip"
    // 这份候选集会与旧实现不同（菜单里少/多出条目）。
    const _ctxBounds = viewportAccess.getRect();
    const contextTimeSec =
        _ctxBounds !== null
            ? beatFromClientX(contextMenu.x, _ctxBounds, viewportAccess.getScrollLeft())
            : ctxClip.startSec;

    const overlappingFadeClips = collectFadeContextClips({
        allClips: s.clips,
        contextClip: ctxClip,
        contextTimeSec,
        explicitOverlappingClipIds: contextMenu.overlappingClipIds,
    });

    const currentPlayheadSec = Math.max(0, Number(s.playheadSec ?? 0) || 0);
    // 用与执行端同一个开区间谓词：闭区间会让"播放头恰好
    // 落在 Clip 边缘"时菜单亮着、点下去却什么都不发生。
    const playheadInClip = isClipSplittableAtSec(ctxClip, currentPlayheadSec);

    // 菜单自己 portal 到 `document.body`（见 ClipContextMenu），
    // 这里不再套一层 —— 表面归组件所有。
    return (
        <ClipContextMenu
            x={contextMenu.x}
            y={contextMenu.y}
            clip={ctxClip}
            selectedClips={selectedClips}
            overlappingClips={overlappingFadeClips}
            playheadInClip={playheadInClip}
            timeSec={contextTimeSec}
            canSplitSelected={selectedClips.some((c) =>
                isClipSplittableAtSec(c, currentPlayheadSec),
            )}
            onClose={() => setContextMenu(null)}
            onDelete={(ids) => {
                setContextMenu(null);
                setMultiSelectedClipIds([]);
                void dispatch(removeClipsRemote(ids));
            }}
            onMute={(ids, muted) => {
                // 批量走 bulk 通道：单次 IPC + 单个撤销步
                //（逐个 setClipStateRemote 会产生 N 次
                // IPC/N 步撤销）。乐观更新先行。
                for (const id of ids) {
                    dispatch(
                        setClipMuted({
                            clipId: id,
                            muted,
                        }),
                    );
                }
                void dispatch(
                    setClipsStateBulkRemote({
                        updates: ids.map((id) => ({
                            clipId: id,
                            muted,
                        })),
                        checkpoint: true,
                    }),
                );
            }}
            onCopy={(ids) => {
                const s = sessionRef.current;
                const expandedIds = expandClipIdsWithGroups(
                    ids,
                    s.clips,
                    s.ignoreGrouping,
                    s.disabledGroupIds,
                );
                void copyClips(expandedIds);
            }}
            onCut={(ids) => {
                const s = sessionRef.current;
                const expandedIds = expandClipIdsWithGroups(
                    ids,
                    s.clips,
                    s.ignoreGrouping,
                    s.disabledGroupIds,
                );
                setContextMenu(null);
                cutClips(expandedIds);
            }}
            onReplace={(ids) => {
                void replaceClipSources(ids);
            }}
            onReplaceMidi={(ids) => {
                if (ids.length > 0) {
                    void openReplaceMidiForClip(ids[0]);
                }
            }}
            onSplitMidiTracks={(clipId) => {
                setContextMenu(null);
                openSplitMidiForClip(clipId);
            }}
            onEditMidi={(clipId, takeId) => {
                setContextMenu(null);
                openMidiEditor(dispatch, store.getState, clipId, takeId);
            }}
            onCopyMidi={(clipId, takeId) => {
                setContextMenu(null);
                void webApi.copyMidiTake(clipId, takeId);
            }}
            onToggleMidiPitchReference={(clipId, takeId, enabled) => {
                void pitchReference.toggle(clipId, takeId, enabled);
            }}
            onOpenMidiPitchReferenceSettings={(clipId) => {
                pitchReference.openOptions(clipId);
            }}
            onAttachMidiPitchReference={(clipId, sourceClipId, sourceTakeId) => {
                pitchReference.openAttach(clipId, sourceClipId, sourceTakeId);
            }}
            onOpenHostMidiEditor={(clipId) => {
                setContextMenu(null);
                void webApi.openHostMidiEditor(clipId);
            }}
            onQuickExport={(ids) => {
                setQuickExportDialog({
                    open: true,
                    clipIds: ids,
                });
            }}
            onSplit={(clipIds) => {
                setContextMenu(null);
                splitClipIdsAtPlayhead(clipIds);
            }}
            onSplitHere={(clipIds, splitSec) => {
                // 落点 = 右键 / 长按位置：这是触摸形态下唯一
                // 能表达「切这里」的通道（没有光标就没有播放头）。
                // `splitClipIdsAtPlayhead` 的第二参早已支持
                // 显式落点，只是此前没有任何调用点传它。
                setContextMenu(null);
                splitClipIdsAtPlayhead(clipIds, splitSec);
            }}
            onGroup={(ids) => {
                setContextMenu(null);
                groupClips(ids);
            }}
            onUngroup={(ids) => {
                setContextMenu(null);
                ungroupClips(ids);
            }}
            onGlue={(ids) => {
                setContextMenu(null);
                if (ids.length >= 2) {
                    void dispatch(glueClipsRemote(ids));
                    setMultiSelectedClipIds([]);
                }
            }}
            onConvertToPitchRef={(ids) => {
                setContextMenu(null);
                void dispatch(convertClipsToPitchReferenceRemote(ids));
                setMultiSelectedClipIds([]);
            }}
            onUpdatePitchRef={(ids) => {
                setContextMenu(null);
                void dispatch(updatePitchReferenceRemote(ids));
                setMultiSelectedClipIds([]);
            }}
            onImportHostPitch={(ids) => {
                // 一次性转换（复制）：REAPER take 音高 →
                // 参数线。宿主侧不改：take 音高只在插件
                // 旁路时才作用于那段音频，两边不叠加。
                // 回执里的 framesSkipped 是"没有音高分析
                // 因而没写"的帧数，如实回报而不是假装全成。
                void (async () => {
                    const result = await webApi.importHostTakePitch(ids);
                    if (result?.ok === false) {
                        frontendLog(
                            "warn",
                            "import_host_take_pitch failed",
                            result.error ?? "unknown",
                        );
                        return;
                    }
                    frontendLog(
                        "info",
                        "import_host_take_pitch",
                        `frames=${result?.framesWritten ?? 0} skipped=${result?.framesSkipped ?? 0}`,
                    );
                })();
            }}
            onExportHostPitch={(ids) => {
                // 一次性转换（复制）：参数线 → REAPER take
                // 音高包络。HFS 的音高线**保留**（take 包络不会
                // 作用到 ARA 渲染结果上）；只把宿主侧 Item 音高
                // 偏移归零，让包络成为 REAPER 侧唯一来源。
                void (async () => {
                    const result = await webApi.exportHostTakePitch(ids);
                    if (result?.ok === false) {
                        frontendLog(
                            "warn",
                            "export_host_take_pitch failed",
                            result.error ?? "unknown",
                        );
                        return;
                    }
                    frontendLog(
                        "info",
                        "export_host_take_pitch",
                        `points=${result?.pointsWritten ?? 0}`,
                    );
                })();
            }}
            onExportMidi={(ids) => {
                setContextMenu(null);
                void handleExportMidi(ids);
            }}
            onAddToParamSelection={(ids) => {
                // 批量入口：把所选音频块的时间范围并入
                // 参数编辑器选区（隐藏菜单由 PianoRollPanel
                // 消费，按当前根轨道组过滤，见 handleEditOp）。
                setContextMenu(null);
                window.dispatchEvent(
                    new CustomEvent("hifi:editOp", {
                        detail: {
                            op: "addClipsToParamSelection",
                            clipIds: ids,
                        },
                    }),
                );
            }}
            onFadeShapeChange={(clipIds, target, shape) => {
                // 切换形状必须重置曲率（REAPER 语义：各形状的
                // 默认曲率由形状自身定义，见 reaperFade 的
                // DEFAULT_FADE_DIR_BY_SHAPE / defaultFadeDirFor）。
                const dir = defaultFadeDirFor(shape, target === "out");
                const patch =
                    target === "in"
                        ? { fadeInShape: shape, fadeInDir: dir }
                        : { fadeOutShape: shape, fadeOutDir: dir };
                // 乐观更新（本地 reducer）逐条应用；
                // 持久化走 bulk 通道：单次 IPC + 单个撤销步。
                batch(() => {
                    for (const clipId of clipIds) {
                        dispatch(setClipFades({ clipId, ...patch }));
                    }
                });
                void dispatch(
                    setClipsStateBulkRemote({
                        updates: clipIds.map((clipId) => ({
                            clipId,
                            ...patch,
                        })),
                        checkpoint: true,
                    }),
                );
            }}
            onSilenceDetection={(ids) => setSilenceDialogIds(ids)}
            onNormalize={normalizeClips}
            onEditRate={openRateBadgeMenu}
            onToggleReverse={(ids, reversed) => {
                // 批量走 bulk 通道：单次 IPC + 单个撤销步
                //（逐个 setClipStateRemote 会产生 N 次 IPC/N 步撤销）。
                void dispatch(
                    setClipsStateBulkRemote({
                        updates: ids.map((id) => ({
                            clipId: id,
                            reversed,
                        })),
                        checkpoint: true,
                    }),
                );
            }}
            onToggleLoop={(ids, loopEnabled) =>
                /*
                 * 循环开关的**唯一写路径**（I307）：关掉时的窗口归一
                 * 与 MIDI 工具条的循环开关共用同一份（见
                 * `features/session/clipLoop`）。
                 */
                toggleClipLoop({
                    clips: sessionRef.current.clips,
                    ids,
                    loopEnabled,
                    dispatch,
                })
            }
            onSetChannelMode={(ids, mode) => {
                // 批量走 bulk 通道：单次 IPC + 单个撤销步。
                // 作用范围（active take / 全部 take）跟随全局的
                // "同步编辑所有 Take"设置。
                void dispatch(
                    setClipsStateBulkRemote({
                        updates: ids.map((id) => ({
                            clipId: id,
                            channelMode: mode,
                        })),
                        checkpoint: true,
                    }),
                );
            }}
            onScanFakeStereo={(ids) => {
                // 后端整批只打一个撤销步，因此前端不做
                // 逐条乐观更新；结果摘要写进状态行。
                void dispatch(
                    scanAndConvertFakeStereoRemote({
                        clipIds: ids,
                    }),
                );
            }}
        />
    );
}
