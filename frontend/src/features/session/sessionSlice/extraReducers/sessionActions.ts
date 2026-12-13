// Cases for the cross-slice synchronous actions in `../../sessionActions`.
import { isPluginMode } from "../../../../services/hostCapabilities";
import { endGestureReducer, flushDeferredSnapshot } from "../gestureReducers";
import { endGestureSession } from "../../gestureSession";
import { markProjectDirty } from "../../sessionDirtyState";
import { resolveTrackIdForClipSelection } from "../../selectionFocus";
import { applyTimelineState } from "../helpersTimeline";
import { clamp } from "../helpersCore";
import { getClipRateMultiplier, updateActiveTakeFromFlat } from "../helpersTakes";
import { applyClipSyllableAnalysisReducer } from "../syllableMetadata";
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import type { SessionDrafts } from "../../coordinator";
import {
    endInteraction,
    applyTimelinePayload,
    checkpointHistory,
    importPendingAdded,
    importReady,
    setClipPitchData,
    setClipPlaybackRate,
    setClipSourceRange,
    setSelectedClip,
    toggleVisibleReferenceRootTrackId,
    endGesture,
    applyClipSyllableAnalysis,
} from "../../sessionActions";

export function registerSessionActions(builder: ActionReducerMapBuilder<SessionDrafts>) {
    builder
        /**
         * 标记连续交互结束。计数器归零后恢复正常的后端状态同步。
         */
        .addCase(endInteraction, (state) => {
            state.editPipeline._interactionLockCount = Math.max(
                0,
                state.editPipeline._interactionLockCount - 1,
            );
            if (isPluginMode()) state.editPipeline._pluginTimelineEpoch += 1;
            const deferred = endGestureSession(state.editPipeline);
            if (deferred) {
                // 交互锁已归零，此时落地不再被手势会话挡住。
                flushDeferredSnapshot(state, deferred);
            }
        })
        /** 供录音等后端直接导入时间轴的命令同步完整快照。 */
        .addCase(applyTimelinePayload, (state, action) => {
            if (isPluginMode()) state.editPipeline._pluginTimelineEpoch += 1;
            // 后端直接导入的权威快照（如录音导入）：采纳其后端播放头。
            applyTimelineState(state, action.payload, { force: true, adoptPlayhead: true });
        })
        .addCase(checkpointHistory, (state) => {
            // 撤销/重做由后端权威管理（undo_timeline / redo_timeline 返回完整
            // 时间线快照）。前端不再维护平行的快照栈——旧实现的本检查点与
            // 后端检查点在深度与内容上都可能错位，撤销时会先乐观渲染出任意
            // 旧状态、再被后端快照纠正，造成轨道视图闪屏。此 action 现在
            // 仅负责：1) 标记工程已修改；2) 递增 paramsEpoch 让参数编辑器
            // 重新取数（如 shiftParam 系列直接写曲线后的刷新）。
            markProjectDirty(state.document.project);
            state.editPipeline.paramsEpoch = (Number(state.editPipeline.paramsEpoch) || 0) + 1;
        })
        /**
         * 记下一条「item 已建成、等宿主交付音频」的导入。
         *
         * 【为什么按 item 去重】回执可能被重投（视图重连、媒体文档重开）；同一个 item
         * 记两次会让「导入后规格化」执行两遍，用户看到的是增益被叠了两次。
         */
        .addCase(importPendingAdded, (state, action) => {
            const index = state.document.pendingImports.findIndex(
                (entry) => entry.item === action.payload.item,
            );
            if (index >= 0) state.document.pendingImports[index] = action.payload;
            else state.document.pendingImports.push(action.payload);
            state.jobs.status = "Import waiting for the host";
        })
        /** 宿主终于认领了它：清掉待定记录（此刻 clip 已经能解析出真 clip id）。 */
        .addCase(importReady, (state, action) => {
            if (!action.payload.item) {
                state.document.pendingImports = [];
                return;
            }
            state.document.pendingImports = state.document.pendingImports.filter(
                (entry) => entry.item !== action.payload.item,
            );
            state.jobs.status = "Import done";
        })
        /** 更新某个 clip 的音高曲线（来自后端 clip_pitch_data 事件）*/
        .addCase(setClipPitchData, (state, action) => {
            const { clipId, curveStartSec, midiCurve, framePeriodMs } = action.payload;
            state.document.clipPitchCurves[clipId] = {
                curveStartSec,
                midiCurve,
                framePeriodMs,
            };
            // 同步触发轨道总体音高线刷新
            state.editPipeline.paramsEpoch = (Number(state.editPipeline.paramsEpoch) || 0) + 1;
        })
        .addCase(setClipPlaybackRate, (state, action) => {
            const clip = state.document.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            const takes = clip.takes ?? [];
            const activeTake = takes.find((entry) => entry.id === clip.activeTakeId) ?? takes[0];
            const takeRate = activeTake
                ? activeTake.playbackRate
                : clamp(clip.playbackRate / getClipRateMultiplier(clip), 0.1, 10);
            clip.clipPlaybackRate = clamp(action.payload.clipPlaybackRate, 0.1, 10);
            clip.playbackRate = clamp(clip.clipPlaybackRate * takeRate, 0.1, 10);
            // "同步编辑所有 Take"开启时，后端会把全部 take 的速率统一为
            // 有效速率 ÷ 倍率；乐观阶段同步镜像，否则拖拽期间 inactive lane
            // 按旧速率渲染、persist+fulfilled 才收敛（视觉瞬态失真）。
            if (state.timelinePrefs.syncEditsAcrossTakes && takes.length > 1) {
                const mirrored = clamp(clip.playbackRate / getClipRateMultiplier(clip), 0.1, 10);
                for (const take of takes) {
                    take.playbackRate = mirrored;
                }
            }
            state.transport.playbackRateVersion =
                (Number(state.transport.playbackRateVersion) || 0) + 1;
        })
        .addCase(setClipSourceRange, (state, action) => {
            const clip = state.document.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            if (action.payload.sourceStartSec !== undefined) {
                // 与 sourceEndSec 同一口径：**不得钳制到 ≥0**（Slip 向左滑出媒体
                // 起点 ⇒ 负起点 = 前导静音，是既定合法状态；见下方注释）。这里用
                // `Number.isFinite` 而不是 `Number(x) || 0`：后者虽然也保留负数
                // （-3 是真值），但会把 NaN 静默变成 0，与对侧行为不一致。
                const value = Number(action.payload.sourceStartSec);
                clip.sourceStartSec = Number.isFinite(value) ? value : clip.sourceStartSec;
            }
            if (action.payload.sourceEndSec !== undefined) {
                // 注意：**不得钳制到 ≥0**。倒放 Clip 的消费窗口锚定 se，
                // 合法状态包含 se<0（整窗在媒体下方的纯静音段）与 se>D
                // （前导静音）；此处一旦拍扁，渲染/音频/后续编辑全部基于
                // 被摧毁的窗口工作。
                const value = Number(action.payload.sourceEndSec);
                clip.sourceEndSec = Number.isFinite(value) ? value : clip.sourceEndSec;
            }

            // Slip 的实时预览写在 active-take 投影上；展开全部 Take 时，
            // 必须同步对应 lane，否则拖拽期间波形不会移动。
            updateActiveTakeFromFlat(clip);
            if (state.timelinePrefs.syncEditsAcrossTakes) {
                for (const take of clip.takes ?? []) {
                    if (action.payload.sourceStartSec !== undefined) {
                        take.sourceStartSec = clip.sourceStartSec;
                    }
                    if (action.payload.sourceEndSec !== undefined) {
                        take.sourceEndSec = clip.sourceEndSec;
                    }
                }
            }
        })
        .addCase(setSelectedClip, (state, action) => {
            state.selection.selectedClipId = action.payload;
            state.selection.selectionContext = "clips";
            if (action.payload) {
                const nextTrackId = resolveTrackIdForClipSelection({
                    currentTrackId: state.selection.selectedTrackId,
                    clips: state.document.clips,
                    clipId: action.payload,
                });
                if (nextTrackId !== state.selection.selectedTrackId) {
                    state.selection.selectedTrackId = nextTrackId;
                }
            }
        })
        .addCase(toggleVisibleReferenceRootTrackId, (state, action) => {
            const trackId = action.payload;
            if (state.paramEditorPrefs.visibleReferenceRootTrackIds.includes(trackId)) {
                state.paramEditorPrefs.visibleReferenceRootTrackIds =
                    state.paramEditorPrefs.visibleReferenceRootTrackIds.filter(
                        (id) => id !== trackId,
                    );
                return;
            }
            const track = state.document.tracks.find((t) => t.id === trackId);
            if (!track || track.parentId) return;
            let currentRootId: string | null = state.selection.selectedTrackId;
            if (currentRootId) {
                let cursor: { id: string; parentId?: string | null } | undefined =
                    state.document.tracks.find((t) => t.id === currentRootId);
                while (cursor?.parentId) {
                    cursor = state.document.tracks.find((t) => t.id === cursor!.parentId);
                }
                currentRootId = cursor?.id ?? null;
            }
            if (trackId === currentRootId) return;
            state.paramEditorPrefs.visibleReferenceRootTrackIds = [
                ...state.paramEditorPrefs.visibleReferenceRootTrackIds,
                trackId,
            ];
        })
        .addCase(endGesture, endGestureReducer)
        .addCase(applyClipSyllableAnalysis, applyClipSyllableAnalysisReducer);
}
