// Cases for the cross-slice synchronous actions in `../../sessionActions`.
import { isPluginMode } from "../../../../services/hostCapabilities";
import { endGestureReducer, flushDeferredSnapshot } from "../gestureReducers";
import { endGestureSession } from "../../gestureSession";
import { markProjectDirty } from "../../sessionDirtyState";
import { markStage } from "../../../../services/mainThreadBeacon";
import { isUsableSourceWindow } from "../../clipSourceWindow";
import { emitEditTelemetry } from "../../editTelemetry";
import { resolveTrackIdForClipSelection } from "../../selectionFocus";
import { writePrimaryClip } from "../../slices/selectionSlice";
import type { DocumentState } from "../../slices/documentSlice";
import { applyTimelineState } from "../helpersTimeline";
import { clamp } from "../helpersCore";
import {
    captureClipTakeSyncBefore,
    getClipRateMultiplier,
    syncTakesForClipEdit,
} from "../helpersTakes";
import { applyClipSyllableAnalysisReducer } from "../syllableMetadata";
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import type { SessionDrafts } from "../../coordinator";
import {
    endInteraction,
    applyTimelinePayload,
    applyMidiEditPayload,
    applyMidiCreatePayload,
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

/** 一条参考曲线在状态里的形状（`clipPitchCurves` 的值）。 */
type ClipPitchCurve = DocumentState["clipPitchCurves"][string];

/**
 * 两份参考曲线是不是**同一份**。
 *
 * 【为什么需要这个判据】`setClipPitchData` 每落一份曲线就推进 `paramsEpoch`，而
 * `paramsEpoch` 会触发一次参数帧取数 ⇒ 会话状态再变 ⇒ 补取 effect 再跑 ⇒ 又落一份
 * 曲线。这条自激环在现场是 `ui.fetch.repeat count=6 windowMs=1000`。断环只能从
 * "这份回包到底有没有改变画出来的东西"这一侧下手。
 *
 * 【为什么不逐帧比较】一条曲线有上千帧，而这段代码每份回包都要跑一次；逐帧比较
 * 的代价与重画一遍同量级。这里取长度 + 首/中/尾三个采样：曲线是音频分析的产物，
 * 内容真的变了却在这四处逐位相同，等同于"没变"。
 */
function sameClipPitchCurve(current: ClipPitchCurve | undefined, next: ClipPitchCurve): boolean {
    if (current === undefined) return false;
    if (current.emitSeq !== next.emitSeq) return false;
    if (current.geometryKey !== next.geometryKey) return false;
    if (current.curveStartSec !== next.curveStartSec) return false;
    if (current.framePeriodMs !== next.framePeriodMs) return false;
    const a = current.sourceWindowSec;
    const b = next.sourceWindowSec;
    if (a === undefined || b === undefined) {
        if (a !== b) return false;
    } else if (Math.abs(a[0] - b[0]) > 1e-6 || Math.abs(a[1] - b[1]) > 1e-6) {
        return false;
    }
    const left = current.midiCurve;
    const right = next.midiCurve;
    if (left.length !== right.length) return false;
    if (left.length === 0) return true;
    const middle = left.length >> 1;
    for (const index of [0, middle, left.length - 1]) {
        if (left[index] !== right[index]) return false;
    }
    return true;
}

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
        /**
         * MIDI 写回 / 物化带回的**作用域**时间线载荷。
         *
         * 【为什么单独一个 action】它有两个与 `applyTimelinePayload` 相反的取舍：
         *
         * 1. `preserveSelection`：MIDI 编辑是**编辑器内部**的动作，用户此刻的注意力
         *    在卷帘里，时间线选中的片段不该跟着换。显式"新建 MIDI 片段"对话框不走
         *    这里（那是用户的直接意图，采纳后端选区）。
         * 2. `adoptPlayhead: false`：一次音符编辑不该把光标挪回命令发生时的位置。
         *
         * 回包只描述被写的那一条片段（`scope_clip_ids`），其余片段由
         * `applyTimelineState` 按 id 合并保持引用。
         */
        .addCase(applyMidiEditPayload, (state, action) => {
            applyTimelineState(state, action.payload, {
                force: true,
                adoptPlayhead: false,
                preserveSelection: true,
            });
        })
        /**
         * **显式**新建 MIDI 片段带回的作用域载荷。
         *
         * 与 `applyMidiEditPayload` 的唯一差别：它采纳后端选区。用户在对话框里按了
         * 「新建」，新片段就该被选中 —— 那是他的直接意图，不是编辑器的内部动作。
         * 播放头仍然不采纳（新建不移动光标）。
         */
        .addCase(applyMidiCreatePayload, (state, action) => {
            applyTimelineState(state, action.payload, { force: true, adoptPlayhead: false });
        })
        .addCase(checkpointHistory, (state) => {
            // 阶段归因：撤销检查点是一次纯主线程的同步工作，且总在"用户刚松手"时发生。
            markStage("history.checkpoint");
            // 撤销/重做由后端权威管理（history_step 返回完整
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
            const {
                clipId,
                curveStartSec,
                sourceWindowSec,
                midiCurve,
                framePeriodMs,
                geometryKey,
                emitSeq,
            } = action.payload;
            /*
             * 【晚到的旧载荷必须被丢掉】推送与补取是两条独立通道：一次拉伸会让两条
             * 通道各回一份曲线，而它们的到达顺序没有任何保证。旧实现无条件写入，
             * 于是"先到的新曲线被后到的旧曲线覆盖" —— 用户看到的是参考线永久停在
             * 旧窗口上（overlay 判它 stale，补取又认为"已有曲线"）。
             *
             * 判据只用载荷自带的序号与几何指纹，不猜时间：
             *   * 两份都带 `emitSeq` ⇒ 小的那份是旧的；
             *   * 序号相同或缺失 ⇒ 比 `geometryKey`（不同 = 不同几何，不可比，接受）；
             *   * 都没有 ⇒ 保持旧行为（旧后端）。
             */
            const current = state.document.clipPitchCurves[clipId];
            if (current && emitSeq !== undefined) {
                const previousSeq = current.emitSeq;
                if (previousSeq !== undefined && emitSeq < previousSeq) return;
                if (
                    previousSeq !== undefined &&
                    emitSeq === previousSeq &&
                    geometryKey !== undefined &&
                    current.geometryKey !== undefined &&
                    geometryKey !== current.geometryKey
                ) {
                    return;
                }
            }
            /*
             * 【补取不得覆盖推送】`emitSeq` 是**推送与补取共用的序号空间**：带序号的
             * 那份一定是其中较新的一条通道产物，不带序号的只可能来自旧后端或别的
             * 旁路。后者只能填补空缺，不能把一条带序号的曲线（连同它的序号）换成
             * 一份无法比较的东西 —— 那会让**下一次**比较也失效。
             */
            if (current && emitSeq === undefined && current.emitSeq !== undefined) return;
            const next = {
                curveStartSec,
                sourceWindowSec,
                midiCurve,
                framePeriodMs,
                geometryKey,
                emitSeq,
            };
            const changed = !sameClipPitchCurve(current, next);
            state.document.clipPitchCurves[clipId] = next;
            /*
             * 【只有"画出来的东西真的变了"才推进 `paramsEpoch`】它是**参数帧取数**的
             * 触发器：无脑推进会让"落一份曲线 → 取一次参数帧 → 会话状态再变 → 再补取"
             * 形成自激环（现场 `ui.fetch.repeat count=6 windowMs=1000`）。同一份曲线被
             * 重复投递（推送与补取各来一次、宿主重同步）是常态，不该有代价。
             */
            if (changed) {
                state.editPipeline.paramsEpoch = (Number(state.editPipeline.paramsEpoch) || 0) + 1;
            }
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
            /*
             * Clip 级倍率是**乘数**：它天然作用于每条 Take（有效速率 = 倍率 ×
             * Take 速率）。这里不能把各 Take 的自身速率改成同一个值 —— 那会
             * 抹掉多 Take 之间本来就不同的速率，且后端快照又会还原，拖拽期间
             * 表现为 inactive 波形反复抽搐。
             */
            state.transport.playbackRateVersion =
                (Number(state.transport.playbackRateVersion) || 0) + 1;
        })
        .addCase(setClipSourceRange, (state, action) => {
            const clip = state.document.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            const takeSyncBefore = captureClipTakeSyncBefore(clip);
            /*
             * 【两端同时给出时校验跨度】Slip 是唯一同时写两端的调用点，而它曾经
             * 把一条 115 秒 MIDI Take 的窗口写成 `(99.211, 99.211)` —— 零跨度是
             * 所有 Loop / 平铺数学的周期来源，归零之后代价放大 23 042 倍。
             *
             * 只校验**两端都给**的写入：trim 是单边写入，单边时跨度由另一端与
             * 长度共同决定，不该在这里被拒绝。
             *
             * 拒绝的方式是"这一帧不写"（保留旧窗口），而不是把跨度夹到某个最小值
             * —— 后者会把一个明显的错误变成一个看起来正常的状态。
             */
            if (
                action.payload.sourceStartSec !== undefined &&
                action.payload.sourceEndSec !== undefined &&
                !isUsableSourceWindow(action.payload.sourceStartSec, action.payload.sourceEndSec)
            ) {
                emitEditTelemetry("warn", "clip.window.rejected", {
                    clipId: clip.id,
                    where: "reducer",
                });
                return;
            }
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

            // active take 的乐观投影 + 其余 Take 的**相对**源窗口位移。
            // 绝对复制会让 Slip / trim 把 inactive lane 拽到 active 的窗口上
            // （用户报告的"波形先闪回再闪回"）。
            syncTakesForClipEdit(
                state.timelinePrefs,
                clip,
                {
                    sourceStartSec: action.payload.sourceStartSec,
                    sourceEndSec: action.payload.sourceEndSec,
                },
                takeSyncBefore,
            );
        })
        .addCase(setSelectedClip, (state, action) => {
            /*
             * 【语义：设主目标】对象已经在集合里 ⇒ 只挪焦点；不在（或传 null）⇒
             * 整份替换。这一条让"先 setMulti 再 setSelected"的老写法仍然成立，
             * 但它写的是**一个**快照，不是第二个真值。
             */
            const id = action.payload;
            writePrimaryClip(state.selection, id);
            if (id != null) {
                const nextTrackId = resolveTrackIdForClipSelection({
                    currentTrackId: state.selection.selectedTrackId,
                    clips: state.document.clips,
                    clipId: id,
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
