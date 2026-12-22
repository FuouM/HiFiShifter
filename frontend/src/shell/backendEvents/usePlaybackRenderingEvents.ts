/**
 * Backend `playback_rendering_state` → rendering mirror in Redux (active /
 * target / blocking), status-bar render progress, and the deferred playback
 * sync after a render finishes. In plugin mode the polled apply snapshot is a
 * second, self-healing source for the same mirror.
 */
import { useEffect, useRef } from "react";
import { useAppDispatch } from "../../app/hooks";
import { store } from "../../app/store";
import { getPluginApplySnapshot, subscribePluginApply } from "../../features/ara/pluginApplyStore";
import { syncPlaybackState } from "../../features/session/thunks/transportThunks";
import { setPlaybackRenderingState } from "../../features/session/slices/transportSlice";
import { isPluginMode } from "../../services/hostCapabilities";
import { appStatusProgressBus } from "../../utils/appStatusProgressBus";
import { useHostEvent } from "./useHostEvent";
import { selectTransportEpoch } from "../../features/session/selectors/transport";

interface PlaybackRenderingPayload {
    active?: boolean;
    progress?: number | null;
    target?: string | null;
    pass?: number | null;
}

export function usePlaybackRenderingEvents(): void {
    const dispatch = useAppDispatch();
    // 按 target 隔离的渲染活跃状态（见 playback_rendering_state 监听器）：
    // 前台（阻塞式）与后台渲染线程并发发射事件，必须分 ref 跟踪才能把
    // "阻塞式前台预渲染"窗口的开关与后台渲染的生命周期解耦。
    const originalRenderActiveRef = useRef(false);
    const backgroundRenderActiveRef = useRef(false);
    // 渲染进度的高水位与 pass 序号（见 playback_rendering_state 监听器）：
    // 后端已保证同轮单调（renderer/progress 的单调闸门），这里再守一道是因为
    // Tauri 事件是异步投递的 —— 旧代渲染线程的迟到事件有可能在 active=false
    // 之后才到达。pass 序号用来区分"新一轮重新起始"与"同一轮回退"：
    // 前者必须放行（打开大工程时每批各跑一轮，每轮都该从 0% 涨到 100%），
    // 后者必须拦下。
    const renderPassRef = useRef<number | null>(null);
    const renderProgressRef = useRef(0);
    // 渲染完成后的 200ms 延迟同步：卸载时要清掉（否则向已拆除的树派发）。
    const deferredSyncTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    useEffect(
        () => () => {
            if (deferredSyncTimerRef.current) clearTimeout(deferredSyncTimerRef.current);
            deferredSyncTimerRef.current = null;
        },
        [],
    );

    useHostEvent<PlaybackRenderingPayload>("playback_rendering_state", (event) => {
        const payload = event?.payload ?? {};
        // 【为什么不再看 `render_audible_stale`】它回答的是「我听到的
        // 是不是旧的」，只决定 UI 的**色调**与右侧状态片的文案；「后台
        // 有没有任务」由 `active` 单独回答。把两者绑在一起，会让
        // "后台在刷新、旧快照仍可服务"这个最常见的插件场景永远不亮灯。
        // 独立 App 没有这份快照（`state` 为 null）⇒ 行为不变。
        const active = Boolean(payload?.active);
        const pRaw = payload?.progress;
        // 【结束事件不携带进度】后端在 `active:false` 时如实报 `null`；
        // 这里再兜一层：即便某个旧后端仍然带 `1.0`，也一律当成"没有进度"。
        // 否则完成事件会把高水位写回 100%，状态片在作业结束后还亮着
        // "渲染中 100%"，直到下一次 250 ms 快照才熄。
        const p =
            active && typeof pRaw === "number" && Number.isFinite(pRaw)
                ? Math.max(0, Math.min(1, pRaw))
                : null;
        const target = typeof payload?.target === "string" ? payload.target : null;
        const passRaw = payload?.pass;
        const pass = typeof passRaw === "number" && Number.isFinite(passRaw) ? passRaw : null;

        // 按 target 分 ref 跟踪两类渲染的活跃状态：前台（阻塞式）
        // 与后台渲染线程会并发发射事件，单一布尔镜像会被互相覆盖
        // —— 后台渲染的完成事件（active=false）会把前台预渲染的
        // 拒采窗口提前关闭，让渲染期间派发的陈旧轮询响应溜进
        // reducer（光标跳变）。写入前先捕获该 target 的活跃值，
        // 供下方完成跃迁判定使用。
        //
        // ★ 无 target 的事件按"后台"归属处理：这类载荷来自启动
        // 收集阶段（进度回调尚未挂上）等旧前端无法归属 target 的
        // 路径。若按"未知"跳过 ref 更新，活跃镜像（ Redux）与
        // ref 会分叉 —— 后台完成事件来时 wasActiveForTarget 仍
        // 判定 false，徽标会卡在与 ref 不一致的状态上。
        const targetKey = target ?? "background";
        // if / else 两条分支都会赋值，初始值用不到。
        let wasActiveForTarget: boolean;
        if (targetKey === "original") {
            wasActiveForTarget = originalRenderActiveRef.current;
            originalRenderActiveRef.current = active;
        } else {
            wasActiveForTarget = backgroundRenderActiveRef.current;
            backgroundRenderActiveRef.current = active;
        }
        const anyActive = originalRenderActiveRef.current || backgroundRenderActiveRef.current;

        // 镜像进 Redux：playbackRenderingActive/Target 驱动状态栏
        // （任意渲染），playbackBlockingRenderActive 专供播放轮询
        // reducer 在阻塞式预渲染期间拒采陈旧传输态（播放轮询
        // tick 守卫同样读取该状态）。进度只驱动状态栏，留在
        // 本地状态。
        dispatch(
            setPlaybackRenderingState({
                active: anyActive,
                target: targetKey,
                blocking: originalRenderActiveRef.current,
            }),
        );
        // 进度写入状态栏。两条放行条件（见 renderProgressRef 的说明）：
        // - 没有任何渲染在活跃（`!anyActive`）：上一次渲染已结束，
        //   高水位作废，下一次从头开始；
        // - pass 序号变化：后端开了新一轮 pass（打开大工程时音高
        //   分析逐批解锁，每批一轮），这一轮必须能从 0% 重新起始。
        // 其余情况一律要求单调不减 —— 回退对用户是纯粹的故障信号。
        const passChanged = pass != null && renderPassRef.current !== pass;
        if (pass != null) renderPassRef.current = pass;
        if (!anyActive || passChanged) renderProgressRef.current = 0;
        if (p == null) {
            appStatusProgressBus.setRenderingProgress(null);
        } else if (p >= renderProgressRef.current) {
            renderProgressRef.current = p;
            appStatusProgressBus.setRenderingProgress(p);
        }

        // 渲染从 active→inactive（完成）时，延迟同步一次播放状态，
        // 使前端能感知后端已真正开始播放。跃迁按 target 判定：
        // 两类渲染并发时共享单一 was-active 标志会被互相覆盖
        //（后发的完成事件吞掉先发 target 的完成同步）。同样携带
        // 当前传输纪元与派发时刻，与 30Hz 轮询响应共享乱序丢弃
        // 与时延外推。
        if (!active && wasActiveForTarget) {
            // 200ms 内出现多次 active→inactive 跃迁时只保留最后一次
            // 调度：旧句柄不清会照常 fire，多派发一次同步（且卸载时
            // 只能清掉最后那个句柄）。
            if (deferredSyncTimerRef.current) clearTimeout(deferredSyncTimerRef.current);
            deferredSyncTimerRef.current = setTimeout(() => {
                deferredSyncTimerRef.current = null;
                dispatch(
                    syncPlaybackState({
                        epoch: selectTransportEpoch(store.getState()),
                        dispatchedAtMs: Date.now(),
                    }),
                );
            }, 200);
        }
    });

    // 【插件模式的自愈】"渲染中"由**轮询快照**兜底：`playback_rendering_state`
    // 事件用 `try_send`（队列满即丢），丢一个 `active:false` 就会让状态栏片
    // **永久亮着**。快照说"不在渲染"时强制熄灭；事件只负责进度与快速点亮。
    // 独立 App 不订阅：那边没有插件 actor，也没有这条丢包路径。
    // 【Capture 面板为什么不再自动浮出】录制的主入口现在是**传输栏上的控件**
    // （`ActionBar` 里的 `CaptureControl`），而面板退成了"设置与诊断"。自动弹一个
    // 诊断面板是噪音：用户要的是那个键，不是一屏读数。入口留在「视图」菜单里。
    //
    // （此前自动浮出的理由是"用户不知道要先播放再录制"，而那件事现在由控件自己的
    // tooltip 与状态说明承担 —— 它就在用户要点的地方。）
    useEffect(() => {
        if (!isPluginMode()) return;
        const syncPluginRenderState = () => {
            const state = getPluginApplySnapshot().state;
            if (!state) return;
            const active = state.rendering_active === true;
            // 【进度也以快照为准】事件只是快速更新；轮询每 250 ms 会把当前进度
            // 带回来。`rendering_active` 从 false → true 时清掉上一轮的高水位，
            // 否则新一轮的 0% 会被旧的 100% 挡住。
            // 【新的一轮作业 ⇒ 高水位清零】`render_pass` 就是后端那张作业票据。
            // 没有它，一次被取消的作业留下的 60% 会挡住下一个作业的 0~59% ——
            // 用户看到的就是"卡在某个百分比不动"或"一直 100%"。
            const pass = typeof state.render_pass === "number" ? state.render_pass : null;
            const passChanged = pass != null && renderPassRef.current !== pass;
            if (pass != null) renderPassRef.current = pass;
            if (!active) {
                renderProgressRef.current = 0;
                appStatusProgressBus.setRenderingProgress(null);
            } else {
                if (!backgroundRenderActiveRef.current || passChanged) {
                    renderProgressRef.current = 0;
                }
                const raw = state.render_progress;
                const progress =
                    typeof raw === "number" && Number.isFinite(raw)
                        ? Math.max(0, Math.min(1, raw))
                        : null;
                if (progress != null && progress >= renderProgressRef.current) {
                    renderProgressRef.current = progress;
                    appStatusProgressBus.setRenderingProgress(progress);
                }
            }
            // 【双向同步：快照既负责点亮，也负责熄灭】
            // 事件用 `try_send`（队列满即丢）：丢一个 active:true 就再也不会亮，
            // 丢一个 active:false 就会永久亮着。快照每 250 ms 重读一次，两个
            // 方向都必须由它兜底。
            if (active) {
                if (backgroundRenderActiveRef.current) return;
                backgroundRenderActiveRef.current = true;
                originalRenderActiveRef.current = false;
                dispatch(
                    setPlaybackRenderingState({
                        active: true,
                        target: "background",
                        blocking: false,
                    }),
                );
                return;
            }
            // 【stale 不再让位】旧约定是"stale 时右侧 PluginApplyStatus 显示正在合成，
            // 左侧让位"—— 而 7ce4c0216 之后状态片只读快照的 `rendering_active`
            // （见 useRenderStatus / AppStatusProgressChips 的说明），stale 只作为
            // 独立读数保留。这里若仍按 stale 拒绝熄灭，被取消的渲染会让
            // originalRenderActiveRef 永远为 true —— blocking 镜像不落，下方播放轮询
            // 的 blocking 守卫就再也不采样传输态，直到下一次渲染成功为止。快照说
            // "不在渲染"就必须熄灭。
            if (!originalRenderActiveRef.current && !backgroundRenderActiveRef.current) {
                return;
            }
            originalRenderActiveRef.current = false;
            backgroundRenderActiveRef.current = false;
            dispatch(
                setPlaybackRenderingState({
                    active: false,
                    target: "background",
                    blocking: false,
                }),
            );
        };
        const off = subscribePluginApply(syncPluginRenderState);
        // 【订阅时先同步一次】快照可能在本组件挂载前就已经是 active:true，
        // 而 `publish` 只在内容变化时通知；不主动读一次，事件丢包后
        // 状态栏会一直等到下一次内容变化才亮。
        syncPluginRenderState();
        return off;
    }, [dispatch]);
}
