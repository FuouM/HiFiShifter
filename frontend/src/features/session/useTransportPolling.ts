/**
 * Always-on transport sampling (≈30 Hz while playing, 400 ms watchdog when
 * idle) and the recording auto-stop at the end of the clip selection. Both
 * stop once the backend session reached its terminal state (session gate).
 */
import { useEffect, useRef, useSyncExternalStore } from "react";
import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { store } from "../../app/store";
import { isPluginMode } from "../../services/hostCapabilities";
import { getSessionGateSnapshot, subscribeSessionGate } from "../../services/sessionGate";
import { stopRecordingFlow } from "../recording/recordingSlice";
import { syncPlaybackState } from "./thunks/transportThunks";
import {
    selectIsPlaying,
    selectPlaybackBlockingRenderActive,
    selectRuntime,
    selectTransportEpoch,
} from "./selectors/transport";
import { selectClipSelection } from "./selectors/selection";

/**
 * 一次采样最多挡住后续采样多久。
 *
 * 【为什么必须有】单飞标志的本意是"别把 IPC 堆起来"，但一次慢往返（UI 线程被加载/
 * 发布占用）会让它一直为真，于是**之后所有 tick 都早退** —— 采样通道停摆，而视觉
 * 光标只能领先最后一份采样 100 ms，于是"卡在那里一会儿"。超时放行 = 通道自愈。
 */
const PLAYBACK_SYNC_DEADLINE_MS = 1000;

export function useTransportPolling(): void {
    const dispatch = useAppDispatch();
    const runtimeIsPlaying = useAppSelector(selectIsPlaying);
    const hostAuthoritative = useAppSelector((state) => selectRuntime(state).hostAuthoritative);
    // 阻塞式前台预渲染的独立镜像（见 usePlaybackRenderingEvents）：轮询 tick 守卫
    // 在它为真时拒采陈旧传输态。
    const renderingBlocking = useAppSelector(selectPlaybackBlockingRenderActive);
    const recordingActive = useAppSelector((state) => state.recording.active);
    const recordingSettings = useAppSelector((state) => state.recording.settings);
    const recordingStartSec = useAppSelector((state) => state.recording.startSec);

    const playbackSyncInFlightRef = useRef(false);
    /** 在途采样的派发时刻（performance.now()）。见 `PLAYBACK_SYNC_DEADLINE_MS`。 */
    const playbackSyncSinceRef = useRef(0);
    /** 在途采样的票据：只有最后一张能复位在途标志（后到的采样**取代**先前那次）。 */
    const playbackSyncTicketRef = useRef(0);

    /*
     * 会话闸门快照：后端编辑会话是否已进入**终态**（文档已关闭 / 宿主从未绑定 ARA）。
     *
     * 【为什么放在这里而不是让每个轮询点各自判断】终态是会话级事实。此前只有
     * `pluginApplyStore` 一个轮询点采纳了后端的 `terminal` 分类，本组件的常驻播放
     * 轮询完全不看 —— 实测在 Cubase 上同一个终态错误被问了 750 次（每 400ms 一次，
     * 持续 5 分钟以上）。订阅闸门之后，终态一落所有轮询**同时**停止，不依赖谁记得
     * 检查。`invoke()` 也会在闸门置位后本地失败，因此即便某个 interval 漏网也不会
     * 产生 IPC（见 `services/invoke.ts`）。
     */
    const sessionEnded =
        useSyncExternalStore(
            subscribeSessionGate,
            getSessionGateSnapshot,
            getSessionGateSnapshot,
        ) !== null;

    useEffect(() => {
        // ★ 常驻轮询（自愈）：播放中 ~30Hz；未播放时低频（400ms）作看门狗。
        //
        // 旧实现在未播放时直接 return（不建 interval），而前端 `isPlaying` 只是
        // 引擎状态的**镜像**：任何一次误翻转（竞态采样的迟到响应、刷新、外部
        // 命令）都会让轮询彻底停摆 —— 前端**再也无法自愈**，于是出现"引擎确实
        // 在播放、音频在响，但播放光标永久冻结"，并且按空格被误判为"未播放"
        // 而重新播放（把传输层 seek 回播放头，音频从头开始）。低频看门狗使镜像
        // 在 ≤~400ms 内自我纠正：首个纠正采样即翻转 isPlaying、恢复 30Hz 与
        // 光标推进。
        //
        // 【为什么终态时直接不建 interval】会话已结束 ⇒ 这个采样永远失败。留着它只会
        // 每 400ms 造一次本地失败（闸门挡掉了 IPC，但定时器本身仍在空转），并让状态栏
        // 持续闪一条没有意义的错误。
        if (sessionEnded) return;
        // 【为什么"宿主受控"就够了】`runtimeIsPlaying` 是**前端镜像**，起播那一瞬它
        // 还是 false（第一次采样甚至还没回来）—— 于是轮询停在 400 ms，光标只能一格
        // 一格地挪，这就是"跳到位之后卡一会儿"里那个"一会儿"的直接来源。
        // `host_authoritative` 说的是"位置来自宿主"，它一旦为真，采样节奏就必须跟上
        // 宿主（33 ms）；播放与否交给后端去答。
        // 【为什么插件形态不再需要 33 ms 档】宿主侧的视图定时器已经在**推**传输读数
        // （见 usePluginModeBridges 的 `transport` 事件），轮询只剩看门狗职责。独立 App
        // 没有推送通道，保留原节奏。
        const intervalMs = !isPluginMode() && (runtimeIsPlaying || hostAuthoritative) ? 33 : 400;
        const id = window.setInterval(() => {
            // 阻塞式前台预渲染（target="original"）阶段后端还未真正进入 playing，
            // 若此时同步会把前端"准备播放"状态误判为停止，导致 stop 锚点丢失。
            // 后台预渲染（target="background"）是独立线程，播放应正常同步。
            // 读取按 target 隔离的 blocking 镜像：两类渲染并发发射事件，
            // 后台渲染的完成事件不得提前关闭本守卫。
            if (renderingBlocking) return;
            const nowMs = performance.now();
            if (
                playbackSyncInFlightRef.current &&
                nowMs - playbackSyncSinceRef.current < PLAYBACK_SYNC_DEADLINE_MS
            ) {
                return;
            }
            playbackSyncInFlightRef.current = true;
            playbackSyncSinceRef.current = nowMs;
            const ticket = (playbackSyncTicketRef.current += 1);
            // 派发时刻的传输纪元与时钟读数：响应迟到且期间发生过
            // 播放/停止/seek/isPlaying 翻转时，reducer 把该响应按乱序丢弃；
            // 时钟读数用于把采样位置外推到到达时刻（消除 IPC 时延滞后/抖动
            // 造成的视觉跳变）。墙钟（而非 performance.now()）：读数随动作
            // 广播给卫星窗口重放，两窗口的 performance.now() 原点不同、
            // 不可比较（见 transport.ts 的 receivedAtMs 注释）。
            const dispatchedAtMs = Date.now();
            const p = dispatch(
                syncPlaybackState({
                    epoch: selectTransportEpoch(store.getState()),
                    dispatchedAtMs,
                }),
            ) as unknown as Promise<unknown>;
            // 【为什么先 `catch` 再 `finally`】`finally` 会**原样抛出** rejection，
            // 而这里没有人接 —— IPC 失败会变成未处理拒绝，被全局处理器当成崩溃
            // 上报（"进程已崩溃"的假警报）。先吞掉拒绝，再由 `finally` 复位在途
            // 标志，与其它在途守卫的语义一致（见 `hooks/*Listener` 的 inFlightRef）。
            void p
                .catch(() => {
                    // 失败由 syncPlaybackState 自身记录；这里只负责复位在途标志。
                    // 【为什么不再写"让下一次轮询能重新发起"】终态由会话闸门统一停止
                    // （见上方 `sessionEnded` 与 `services/sessionGate.ts`）；这里只处理
                    // 正常运行时的临时失败。
                })
                .finally(() => {
                    // 【为什么要比票据】超时放行之后可能有两次在途；先到的那次不能
                    // 把后到的那次也"复位"掉 —— 那会让单飞形同虚设（每次都放行）。
                    if (playbackSyncTicketRef.current === ticket) {
                        playbackSyncInFlightRef.current = false;
                    }
                });
        }, intervalMs);
        return () => window.clearInterval(id);
    }, [dispatch, runtimeIsPlaying, hostAuthoritative, renderingBlocking, sessionEnded]);

    useEffect(() => {
        if (!recordingActive || !recordingSettings.autoStopAtSelectionEnd) return;
        // 会话终态：录音流本身已经不可用，这个自动停止看门狗只会空转。
        if (sessionEnded) return;
        if (recordingStartSec == null) return;

        const id = window.setInterval(() => {
            // 【为什么全部经 store.getState() 现读】playbackPositionSec 随播放轮询
            // ~33ms 变化，clips 随拖拽每帧变化 —— 放进闭包/依赖会让本 effect 不停
            // 销毁重建这个 100ms interval（回调永远等不到触发），订阅它们又会拖
            // 整个外壳每帧重渲。选择集在录制期间几乎不变，100ms 一次的
            // 过滤代价可忽略；顺带让录制中途改选区立即生效。
            const state = store.getState();
            const positionSec = Number(selectRuntime(state).playbackPositionSec ?? 0);
            const { clips, selectedClipId, multiSelectedClipIds } = selectClipSelection(state);
            const selectedIds = new Set<string>();
            if (selectedClipId) selectedIds.add(selectedClipId);
            for (const clipId of multiSelectedClipIds) selectedIds.add(clipId);
            let endSec = -Infinity;
            for (const clip of clips) {
                if (!selectedIds.has(clip.id)) continue;
                const end = Number(clip.startSec) + Number(clip.lengthSec);
                if (Number.isFinite(end) && end > endSec) endSec = end;
            }
            if (!Number.isFinite(endSec)) return;
            if (Number(recordingStartSec) > endSec + 0.05) return;
            if (positionSec >= endSec - 0.05) {
                void dispatch(stopRecordingFlow());
            }
        }, 100);
        return () => window.clearInterval(id);
    }, [
        dispatch,
        recordingActive,
        recordingSettings.autoStopAtSelectionEnd,
        recordingStartSec,
        sessionEnded,
    ]);
}
