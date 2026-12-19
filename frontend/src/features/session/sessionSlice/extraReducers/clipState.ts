import { classifyClipEditFailure } from "../../clipEditFailure";
import type { TimelineState } from "../../../../types/api";
import { normalizeChannelMode } from "../../../../utils/channelMode";
import {
    convertClipsToPitchReferenceRemote,
    updatePitchReferenceRemote,
    setClipActiveTakeRemote,
    cycleClipTakesRemote,
    packClipsIntoTakesRemote,
    explodeClipTakesRemote,
    duplicateClipTakeRemote,
    removeClipTakeRemote,
    renameClipTakeRemote,
    setClipTakeReversedRemote,
    setClipTakeChannelModeRemote,
    addClipTakeFromMediaRemote,
    replaceClipSourceRemote,
    replaceMidiClipDataRemote,
    setClipStateRemote,
    setClipsStateBulkRemote,
} from "../../thunks/timelineThunks";
import { applyTimelineState } from "../helpersTimeline";
import { applyOptimisticClipState, applyOptimisticBulkClipState } from "../helpersCore";
import {
    captureTakeRollback,
    applyActiveTakeToFlat,
    takeRequestIsStale,
    clearTakeRollback,
    restoreTakeRollback,
    applyTimelineStatePreservingPlayhead,
    flipTakeSourceWindowForDirection,
} from "../helpersTakes";
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import { setRejected } from "./shared";
import type { SessionDrafts } from "../../coordinator";

export function registerClipState(builder: ActionReducerMapBuilder<SessionDrafts>) {
    builder
        .addCase(convertClipsToPitchReferenceRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
            } & TimelineState;
            if (!payload.ok) {
                return;
            }
            applyTimelineState(state, payload, { force: true });
        })

        .addCase(updatePitchReferenceRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
            } & TimelineState;
            if (!payload.ok) {
                return;
            }
            applyTimelineState(state, payload, { force: true });
        })

        .addCase(setClipStateRemote.fulfilled, (state, action) => {
            // 【这里**不**传 force】这是全仓唯一的**逐帧**编辑回包（拖动/裁切/淡变/
            // 滑动时每帧一次），也是「拖着拖着弹回去」的直接来源：手势期间它携带的
            // 是用户手指**还没做完**的那个状态，落地就会把乐观预览按回旧值。
            // 交给 `applyTimelineState` 的会话闸门推迟到手势结束即可 —— 那时后端
            // 已经回了一份提交后的权威快照，被推迟的这份通常直接被它取代。
            //
            // 乱序仲裁同样已下沉：带 `revision` 的载荷按版本号比较（旧的丢弃、
            // 新的落地），`requestId` 只在旧后端（无版本号）时作为兼容判据。
            const payload = action.payload as {
                ok?: boolean;
            } & TimelineState;
            if (!payload.ok) {
                return;
            }
            applyTimelineState(state, payload, { requestId: action.meta.requestId });
        })

        .addCase(setClipStateRemote.pending, (state, action) => {
            state.editPipeline._latestEditRequestId = action.meta.requestId;
            applyOptimisticClipState(state, action.meta.arg);
            const clip = state.document.clips.find((entry) => entry.id === action.meta.arg.clipId);
            const formantEnabled =
                action.meta.arg.formantMorph?.enabled ?? clip?.formantMorph?.enabled ?? false;
            const formantRelevantChange =
                action.meta.arg.formantMorph !== undefined ||
                action.meta.arg.sourceStartSec !== undefined ||
                action.meta.arg.sourceEndSec !== undefined ||
                action.meta.arg.reversed !== undefined;
            if (formantEnabled && formantRelevantChange) {
                state.document.clipFormantStatus[action.meta.arg.clipId] = "rebuilding";
            }
        })
        .addCase(setClipStateRemote.rejected, (state, action) => {
            // 后端拒绝：保留乐观值（用户意图可见）。
            // 此后任何权威快照会以真实状态纠正；不静默回滚。
            applyOptimisticClipState(state, action.meta.arg);
            // 【为什么不一律报错】"宿主还在追上几何/媒体"是**瞬时**失败，后端会自己
            // 重试并收敛，用户不需要做任何事。此前它和"真正被拒绝"共用一句
            // "音频块编辑被拒绝"，于是每次编辑都闪一次错 —— 即使编辑其实生效了。
            if (classifyClipEditFailure(action.payload) === "permanent") {
                state.jobs.status = "Clip edit rejected";
                // 后端原文（`detail`）落到 ToolTip：截图即含诊断信息。
                state.jobs.statusDetail =
                    (action.payload as { detail?: string } | undefined)?.detail ?? null;
            }
        })

        .addCase(setClipsStateBulkRemote.fulfilled, (state, action) => {
            // 逐帧回包走会话闸门（不传 force）；**手势提交**的回包必须当场落地，
            // 否则它会先被"手势进行中"推迟、再在锁释放时以另一种形状落地。
            const payload = action.payload as {
                ok?: boolean;
            } & TimelineState;
            if (!payload.ok) {
                return;
            }
            const settlesGesture = action.meta.arg?.settlesGesture === true;
            applyTimelineState(state, payload, {
                force: settlesGesture,
                requestId: action.meta.requestId,
            });
        })

        .addCase(setClipsStateBulkRemote.pending, (state, action) => {
            state.editPipeline._latestEditRequestId = action.meta.requestId;
            applyOptimisticBulkClipState(state, action.meta.arg.updates);
        })
        .addCase(setClipsStateBulkRemote.rejected, (state, action) => {
            // 后端拒绝：保留乐观值（用户意图可见）；分类理由见
            // `setClipStateRemote.rejected`。
            applyOptimisticBulkClipState(state, action.meta.arg.updates);
            if (classifyClipEditFailure(action.payload) === "permanent") {
                state.jobs.status = "Clip edit rejected";
                // 后端原文（`detail`）落到 ToolTip：截图即含诊断信息。
                state.jobs.statusDetail =
                    (action.payload as { detail?: string } | undefined)?.detail ?? null;
            }
        })

        .addCase(setClipActiveTakeRemote.pending, (state, action) => {
            state.editPipeline._latestEditRequestId = action.meta.requestId;
            const clip = state.document.clips.find((entry) => entry.id === action.meta.arg.clipId);
            if (!clip) return;
            const takes = clip.takes ?? [];
            const take = takes.find((entry) => entry.id === action.meta.arg.takeId);
            if (!take) return;
            captureTakeRollback(state.document, [action.meta.arg.clipId]);
            clip.activeTakeId = take.id;
            applyActiveTakeToFlat(clip, take);
        })
        .addCase(setClipActiveTakeRemote.fulfilled, (state, action) => {
            // 过期守卫：过期回包（含 !ok 的回滚）一律整份丢弃 —— 回滚的是
            // 更新一次的乐观切换，等于把新切换撤销掉。丢弃前释放本次登记
            // 的回滚快照，否则它会永远滞留（见 pendingTakeRollbacks）。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) {
                clearTakeRollback([action.meta.arg.clipId]);
                return;
            }
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                // 后端拒绝：回滚乐观切换并给出可见反馈。
                restoreTakeRollback(state.document, [action.meta.arg.clipId]);
                state.jobs.error = "Take switch rejected";
                state.jobs.status = "Failed";
                return;
            }
            clearTakeRollback([action.meta.arg.clipId]);
            applyTimelineStatePreservingPlayhead(state, payload);
        })
        .addCase(setClipActiveTakeRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) {
                clearTakeRollback([action.meta.arg.clipId]);
                return;
            }
            restoreTakeRollback(state.document, [action.meta.arg.clipId]);
            setRejected(state.jobs, action);
        })

        .addCase(cycleClipTakesRemote.pending, (state, action) => {
            state.editPipeline._latestEditRequestId = action.meta.requestId;
            for (const clipId of action.meta.arg.clipIds) {
                const clip = state.document.clips.find((entry) => entry.id === clipId);
                const takes = clip?.takes ?? [];
                if (!clip || takes.length <= 1) continue;
                const direction = action.meta.arg.direction ?? 1;
                const currentIndex = Math.max(
                    0,
                    takes.findIndex((take) => take.id === clip.activeTakeId),
                );
                const nextIndex =
                    direction >= 0
                        ? (currentIndex + 1) % takes.length
                        : (currentIndex + takes.length - 1) % takes.length;
                const next = takes[nextIndex];
                captureTakeRollback(state.document, [clipId]);
                clip.activeTakeId = next.id;
                applyActiveTakeToFlat(clip, next);
            }
        })
        .addCase(cycleClipTakesRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) {
                clearTakeRollback(action.meta.arg.clipIds);
                return;
            }
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                restoreTakeRollback(state.document, action.meta.arg.clipIds);
                state.jobs.error = "Take cycle rejected";
                state.jobs.status = "Failed";
                return;
            }
            clearTakeRollback(action.meta.arg.clipIds);
            applyTimelineStatePreservingPlayhead(state, payload);
        })
        .addCase(cycleClipTakesRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) {
                clearTakeRollback(action.meta.arg.clipIds);
                return;
            }
            restoreTakeRollback(state.document, action.meta.arg.clipIds);
            setRejected(state.jobs, action);
        })

        .addCase(setClipTakeReversedRemote.pending, (state, action) => {
            state.editPipeline._latestEditRequestId = action.meta.requestId;
            // 乐观翻转单个 Take：与后端 flip_take_playback_direction 同口径
            // 换算该 Take 的源窗口/锚点（保持消费内容不变）。active take
            // 需物化到 flat 投影；inactive take 只动自身条目。
            const clip = state.document.clips.find((entry) => entry.id === action.meta.arg.clipId);
            if (!clip) return;
            const takes = clip.takes ?? [];
            const take = takes.find((entry) => entry.id === action.meta.arg.takeId);
            if (!take) return;
            // 失败回滚快照：UI 与音频引擎不得长期分裂（与 cycleClipTakes 同一
            // 纪律，见 helpersTakes 的说明）。
            captureTakeRollback(state.document, [action.meta.arg.clipId], action.meta.arg.takeId);
            if (take.reversed !== action.meta.arg.reversed) {
                flipTakeSourceWindowForDirection(take, clip.lengthSec, clip.clipPlaybackRate ?? 1);
            }
            take.reversed = action.meta.arg.reversed;
            if (take.id === clip.activeTakeId) {
                applyActiveTakeToFlat(clip, take);
            }
        })
        .addCase(setClipTakeReversedRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) {
                clearTakeRollback([action.meta.arg.clipId]);
                return;
            }
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                restoreTakeRollback(state.document, [action.meta.arg.clipId]);
                state.jobs.error = "Take reverse rejected";
                state.jobs.status = "Failed";
                return;
            }
            clearTakeRollback([action.meta.arg.clipId]);
            applyTimelineStatePreservingPlayhead(state, payload);
        })
        .addCase(setClipTakeReversedRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) {
                clearTakeRollback([action.meta.arg.clipId]);
                return;
            }
            restoreTakeRollback(state.document, [action.meta.arg.clipId]);
            setRejected(state.jobs, action);
        })

        .addCase(setClipTakeChannelModeRemote.pending, (state, action) => {
            state.editPipeline._latestEditRequestId = action.meta.requestId;
            // 乐观切换单个 Take 的声道模式；active take 物化到 flat 投影，
            // inactive take 只动自身条目（与 reversed 同模式）。
            const clip = state.document.clips.find((entry) => entry.id === action.meta.arg.clipId);
            if (!clip) return;
            const takes = clip.takes ?? [];
            const take = takes.find((entry) => entry.id === action.meta.arg.takeId);
            if (!take) return;
            // 失败回滚快照：与 reversed 同一纪律。
            captureTakeRollback(state.document, [action.meta.arg.clipId], action.meta.arg.takeId);
            take.channelMode = normalizeChannelMode(action.meta.arg.channelMode);
            if (take.id === clip.activeTakeId) {
                applyActiveTakeToFlat(clip, take);
            }
        })
        .addCase(setClipTakeChannelModeRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) {
                clearTakeRollback([action.meta.arg.clipId]);
                return;
            }
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                restoreTakeRollback(state.document, [action.meta.arg.clipId]);
                state.jobs.error = "Take channel mode rejected";
                state.jobs.status = "Failed";
                return;
            }
            clearTakeRollback([action.meta.arg.clipId]);
            applyTimelineStatePreservingPlayhead(state, payload);
        })
        .addCase(setClipTakeChannelModeRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) {
                clearTakeRollback([action.meta.arg.clipId]);
                return;
            }
            restoreTakeRollback(state.document, [action.meta.arg.clipId]);
            setRejected(state.jobs, action);
        })

        .addCase(packClipsIntoTakesRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            setRejected(state.jobs, action);
        })

        .addCase(explodeClipTakesRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            setRejected(state.jobs, action);
        })

        .addCase(duplicateClipTakeRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            setRejected(state.jobs, action);
        })
        .addCase(removeClipTakeRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            setRejected(state.jobs, action);
        })
        .addCase(renameClipTakeRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            setRejected(state.jobs, action);
        })
        .addCase(addClipTakeFromMediaRemote.rejected, (state, action) => {
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            setRejected(state.jobs, action);
        })

        .addCase(packClipsIntoTakesRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                state.jobs.error = "Pack into takes failed";
                state.jobs.status = "Failed";
                return;
            }
            applyTimelineStatePreservingPlayhead(state, payload);
        })

        .addCase(explodeClipTakesRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                state.jobs.error = "Explode takes failed";
                state.jobs.status = "Failed";
                return;
            }
            applyTimelineStatePreservingPlayhead(state, payload);
        })

        .addCase(duplicateClipTakeRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                state.jobs.error = "Duplicate take failed";
                state.jobs.status = "Failed";
                return;
            }
            applyTimelineStatePreservingPlayhead(state, payload);
        })
        .addCase(removeClipTakeRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                state.jobs.error = "Remove take failed";
                state.jobs.status = "Failed";
                return;
            }
            applyTimelineStatePreservingPlayhead(state, payload);
        })
        .addCase(renameClipTakeRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                state.jobs.error = "Rename take failed";
                state.jobs.status = "Failed";
                return;
            }
            applyTimelineStatePreservingPlayhead(state, payload);
        })
        .addCase(addClipTakeFromMediaRemote.fulfilled, (state, action) => {
            // 过期守卫：见 setClipActiveTakeRemote.fulfilled。
            if (takeRequestIsStale(state.editPipeline, action.meta.requestId)) return;
            const payload = action.payload as { ok?: boolean } & TimelineState;
            if (!payload.ok) {
                state.jobs.error = "Add take from media failed";
                state.jobs.status = "Failed";
                return;
            }
            applyTimelineStatePreservingPlayhead(state, payload);
        })

        .addCase(replaceClipSourceRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
            } & TimelineState;
            if (!payload.ok) {
                return;
            }
            applyTimelineState(state, payload, { force: true });
        })

        .addCase(replaceMidiClipDataRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
            } & TimelineState;
            if (!payload.ok) {
                return;
            }
            applyTimelineState(state, payload, { force: true });
        });
}
