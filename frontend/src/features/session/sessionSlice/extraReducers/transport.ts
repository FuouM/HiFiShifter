import { createAction } from "@reduxjs/toolkit";
import { playOriginal, stopAudioPlayback } from "../../thunks/transportThunks";
import { setPending } from "./shared";
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import type { SessionDrafts } from "../../coordinator";

/**
 * 一条宿主传输采样（轮询与推送共用）。
 *
 * 【为什么要两个来源】轮询是"请求-响应"：一次慢回执、一次在途去重、一次乱序丢弃，
 * 任何一环都会变成用户看得见的一次停顿。推送由宿主侧的视图定时器产生，到达即代表
 * 此刻，没有往返时延可丢。轮询保留为看门狗（400 ms），推送负责让光标跟手。
 */
export interface TransportSample {
    ok?: boolean;
    is_playing?: boolean;
    waiting_for_render?: boolean;
    target?: string | null;
    base_sec?: number;
    position_sec?: number;
    duration_sec?: number;
    host_authoritative?: boolean;
    /** 这个读数是谁给的：host / block / seek / capture / offline / stale（见后端 Provenance）。 */
    position_source?: string;
    /** 同 position_source；显式命名，供前端按“捕获时钟”分支处理。 */
    transport_source?: string;
    position_age_ms?: number;
    seek_pending?: boolean;
    /** 单调读数序号：推送与轮询共用的乱序判据（见后端 `TransportView::sample_seq`）。 */
    sample_seq?: number;
    /**
     * 采样到达本窗口的墙钟时刻（`Date.now()`，毫秒）。
     *
     * 【为什么由前端打点并随动作携带】时延外推（"派发→到达"）与"本地写入避让"
     * （"到达→本地写"）都要比较到达时刻。时钟读取放在 thunk / 派发点而不放在
     * reducer 里：卫星窗口会重放广播动作（detachBridge），"同一 action 必须得到
     * 同一新状态" —— reducer 读时钟会让卫星按自己的 performance.now() 原点把
     * 时延钳到 0，分离窗口的光标系统性落后主窗口一个往返时延。墙钟（而非
     * performance.now()）是因为两窗口的 performance.now() 原点不同、不可比较。
     */
    receivedAtMs?: number;
}

/** 轮询采样携带的派发时刻（推送没有）。墙钟 `Date.now()`，与 `receivedAtMs` 同基。 */
export interface TransportSampleMeta {
    epoch?: number;
    dispatchedAtMs?: number;
}

/**
 * 推送通道的 action。
 *
 * 【为什么 action 定义在这里】它在**本文件**的 extraReducers 里被消费，而
 * `sessionSlice.ts` 又 import 了本文件 —— 反过来 import 会形成环。定义在消费它的
 * 同一个模块里，环就不存在。
 *
 * 【为什么走 prepare 打点】到达时刻在派发点读取、随动作携带（见
 * `TransportSample.receivedAtMs`），reducer 保持纯 —— 卫星窗口重放这条动作时
 * 用的是同一个时刻，而不是各自时钟原点下的"现在"。
 */
export const transportPushed = createAction(
    "session/transportPushed",
    (sample: TransportSample) => ({ payload: sample, meta: { receivedAtMs: Date.now() } }),
);

export function registerTransport(builder: ActionReducerMapBuilder<SessionDrafts>) {
    builder
        .addCase(playOriginal.pending, (state) => {
            setPending(state.jobs, "Playing original...");
            // 播放操作开始即交接播放头所有权：在途播放轮询（采样于本次
            // 播放序列之前，可能携带停止间隙的 0 位置或旧播放位置）的
            // 迟到响应按乱序丢弃，防止光标被拽回旧位置/0。
            state.transport._transportEpoch = (Number(state.transport._transportEpoch) || 0) + 1;
        })
        .addCase(playOriginal.fulfilled, (state, action) => {
            state.jobs.busy = false;
            state.jobs.lastResult = action.payload;
            const payload = action.payload as {
                ok?: boolean;
                clipId?: string | null;
                anchorSec?: number;
                noop?: boolean;
                host_request?: boolean;
            };
            // 已在播放时的重复"播放"触发：thunk 已完全 no-op（未 seek、
            // 未调用后端）——不得重置任何传输状态（等待标志 / 位置报告 /
            // 纪元），否则会解除等待期的光标冻结并造成跳变。
            if (payload.noop) {
                return;
            }
            const ok = Boolean(payload.ok);
            // ARA的void请求只能确认已送达；实际播放态由宿主process时钟轮询确认。
            if (!payload.host_request) {
                state.transport.runtime.isPlaying = ok;
                state.transport.runtime.playbackTarget = ok ? "original" : null;
            }
            // 新播放会话：清除上一场遗留的"起点等待"标志（引擎侧由
            // set_playing 同步重置，此处保持两侧一致）。
            state.transport.runtime.playbackWaitingForRender = false;
            // 新一次播放会话开始：引擎位置报告（playbackPositionSec）
            // 已是上一场播放/自动暂停的陈旧残留，必须归零。它驱动
            // isTransportAdvancing 代理（isPlaying && positionSec > ε），
            // 若保留旧值， fulfilled 翻转 isPlaying 的瞬间 advancing 即为
            // 真 —— 视觉插值从陈旧锚点按 1x 外推整个暂停时长，直到首个
            // 轮询采样到达才弹回（后台预渲染自动暂停后再次播放时的
            // 典型光标跳变）。归零后 advancing 保持 false，光标原地等待
            // 首个轮询采样建立新锚点。
            state.transport.runtime.playbackPositionSec = 0;
            state.transport.playbackClipId = ok ? (payload.clipId ?? null) : null;
            // Store the playhead position at which playback started,
            // so Play/Stop can restore it.
            state.transport.playbackAnchorSec = ok ? (payload.anchorSec ?? 0) : 0;
            if (ok) {
                // 传输层接管（引擎随即开始播放/进入预渲染等待）后推进纪元：
                // 播放命令序列期间（set_transport 与引擎真正 set_playing 之间）
                // 派发的轮询采样到"尚未播放"的引擎态，其迟到响应不得在
                // isPlaying 已翻转之后应用（否则会把光标写成 0/旧位置并
                // 短暂掐灭播放状态）。
                state.transport._transportEpoch =
                    (Number(state.transport._transportEpoch) || 0) + 1;
            }
            state.jobs.status = payload.host_request
                ? "Playback requested"
                : ok
                  ? "Playing original"
                  : "Play original failed";
        })

        .addCase(stopAudioPlayback.pending, (state) => {
            setPending(state.jobs, "Stopping audio...");
            // 捕获"翻转前"的真实播放状态供 thunk 判定 wasPlaying：
            // pending 先于 thunk 体运行，thunk 里读到的 runtime.isPlaying
            // 已被本 reducer 置 false；停止是否真的打断了播放（决定
            // Stop 是否恢复锚点）只能在此处留下快照。旧实现用
            // playheadSec/anchor 差值推断，会在"暂停后按 Stop"、"只 seek
            // 过就按 Stop"时误判，把光标恢复到 0（跳变）。
            state.transport._stopInterruptedPlayback = state.transport.runtime.isPlaying;
            // Pause UI immediately on user stop/pause command; backend sync will
            // confirm the final transport state shortly after.
            state.transport.runtime.isPlaying = false;
            // 【为什么必须在这里清】用户按下暂停/停止的同一拍就要冻结视觉播放头。
            // 只清 isPlaying 不够：宿主分支的 isTransportAdvancing 还看 positionAdvancing，
            // 而它要等下一条轮询采样才会翻 false —— 中间那一个 IPC 周期就是
            // “光标还要往前跑一段才停”的来源。
            state.transport.runtime.positionAdvancing = false;
            state.transport.runtime.playbackTarget = null;
            // 停止/暂停操作开始即交接播放头所有权：在途播放轮询（采样于
            // 本次停止之前、携带旧播放位置）的迟到响应按乱序丢弃 —— 否则
            // 它会把 isPlaying 复活并把光标推回旧播放位置，随后的下一次
            // 轮询发现引擎已停（base/position 归零）再经跃迁分支把光标
            // 写成 0。这是后台预渲染负载下 IPC 延迟放大后最明显的跳变。
            state.transport._transportEpoch = (Number(state.transport._transportEpoch) || 0) + 1;
        })
        .addCase(stopAudioPlayback.fulfilled, (state, action) => {
            state.jobs.busy = false;
            state.jobs.lastResult = action.payload;
            const payload = action.payload as {
                ok?: boolean;
                restoreAnchor?: boolean;
                wasPlaying?: boolean;
                anchorSec?: number | null;
                stopped_at_sec?: number | null;
            };
            // If restoreAnchor is set (Play/Stop action), restore playhead to anchor position
            if (
                payload.restoreAnchor &&
                payload.wasPlaying &&
                typeof payload.anchorSec === "number" &&
                Number.isFinite(payload.anchorSec)
            ) {
                state.transport.playheadSec = Math.max(0, payload.anchorSec);
            } else if (
                typeof payload.stopped_at_sec === "number" &&
                Number.isFinite(payload.stopped_at_sec)
            ) {
                // 暂停：把视觉光标对齐到引擎的实际停止位置。轮询存在至多
                // 一个周期（~33ms）+ 往返的滞后，最后一次采样后音频仍在
                // 前进；后端记录的暂停点是这个精确位置。若不同步，视觉
                // 位置会落后于真实位置，后续任何编辑回灌快照都会让光标
                // 再次右跳。
                state.transport.playheadSec = Math.max(0, payload.stopped_at_sec);
            }
            state.transport.runtime.isPlaying = false;
            // 等待中的用户停止立即生效：清除"起点等待"标志（引擎侧
            // handle_stop 同步清除，此处保持两侧一致）。
            state.transport.runtime.playbackWaitingForRender = false;
            state.transport.runtime.playbackTarget = null;
            state.transport.runtime.playbackPositionSec = 0;
            state.transport.runtime.playbackDurationSec = 0;
            state.transport.playbackClipId = null;
            // ★ 保留锚点：暂停只结束"进行中的播放"，不清除"本次播放的起始
            // 位置"。旧行为在暂停时把锚点清零，让"最近一次播放起点"信息
            // 丢失（配合旧 wasPlaying 启发式会把 播放→暂停→停止 的光标
            // "恢复"到工程开头）。保留后 Stop 始终能回到最近一次播放的
            // 起点（与播放中按 Stop 的行为一致，也是 REAPER 语义）；是否
            // 恢复由 thunk 的 wasPlaying（_stopInterruptedPlayback 快照）
            // 把关，已停止后的重复 Stop 不会再次恢复，天然幂等。
            state.jobs.status = payload.ok ? "Audio stopped" : "Stop audio failed";
            // 权威停止已应用，推进传输纪元：丢弃停止命令序列期间派发的
            // 轮询响应（其采样可能来自停止前后的任意一侧）。
            state.transport._transportEpoch = (Number(state.transport._transportEpoch) || 0) + 1;
        });
}
