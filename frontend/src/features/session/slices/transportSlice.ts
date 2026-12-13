// Transport: playhead, host transport runtime mirror and playback bookkeeping.
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import { registerTransportCases } from "./transportCases";
import { intentPlayheadSec } from "../sessionSlice/playheadIntent";

export interface TransportState {
    /**
     * 后端"播放/预渲染"状态镜像（`playback_rendering_state` 事件）——只镜像
     * 播放轮询 reducer 需要的 active/target 两个原始值字段（变化低频，且
     * 订阅全量 session 的组件以 shallowEqual 比较，原始值不会因高频 progress
     * 事件破坏相等性）；进度百分比由 App 本地状态展示。
     *
     * target="original"（阻塞式前台预渲染）active 期间，引擎尚未真正进入
     * playing，`get_playback_state` 返回的是上一场播放/seek 的陈旧传输态 ——
     * 播放轮询 reducer 据此拒采（见 syncPlaybackState.fulfilled），否则渲染
     * 完成后迟到的"未播放"采样会把光标拽回播放起点并掐灭轮询。
     */
    playbackRenderingActive: boolean;
    playbackRenderingTarget: string | null;
    /**
     * 阻塞式前台预渲染（target="original"）的独立活跃镜像。
     *
     * 与 playbackRenderingActive（任意渲染，驱动状态栏）分离的原因：前台与
     * 后台渲染线程会并发发射 playback_rendering_state 事件，单一镜像会被
     * 互相覆盖 —— 后台渲染的 active=false 完成事件会提前关闭前台预渲染的
     * 拒采窗口，让渲染期间派发的陈旧轮询响应溜进 reducer（光标跳变）。
     * 由 App.tsx 的事件监听按 target 分 ref 跟踪后一并派发。
     */
    playbackBlockingRenderActive: boolean;
    /** 单调递增，任何 clip 的 playbackRate 变更时 +1，强制 UI 刷新 */
    playbackRateVersion: number;

    playheadSec: number;
    /**
     * playheadSec 最近一次由**本地写入**（拖拽 / seek / 粘贴）设置时的
     * 墙钟读数（`Date.now()`，毫秒）；`-Infinity` 表示从未。
     *
     * 【为什么需要它】拖拽播放头时前端连续写 playheadSec，而 4~5 Hz 的
     * `get_playback_state` 轮询同时在读**宿主**的编辑光标 —— 那个光标要等
     * `set_transport` 回写之后才会跟上。于是拖拽期间每一个轮询都会把光标
     * 拽回旧位置，下一帧拖拽又把它拉回鼠标处：用户看到的就是"跳回去再跳回来"。
     * 本地写入之后的一小段窗口内，停止态的轮询不再覆盖光标。
     *
     * 【为什么是墙钟并随动作携带】比较对象是轮询采样的"到达时刻"（墙钟，随
     * 动作携带，见 TransportSample.receivedAtMs），两者必须同一时间基；reducer
     * 读时钟会让卫星窗口为同一条广播动作算出不同的避让窗口（重放确定性）。
     */
    playheadLocalAtMs: number;
    /**
     * playheadSec 最近一次由**播放轮询**写入时的 performance.now()（毫秒，
     * 与 RAF/视觉插值同一时钟源；0 表示从未由轮询写入）。
     *
     * 轮询载荷的 base+position 是"后端执行命令那一刻"的引擎位置；reducer
     * 会把它按"派发→处理"的往返时延外推到处理时刻（真实可听位置）再写入，
     * 并同时记录该时刻。useVisualPlayhead 据此把视觉插值锚定在采样时刻：
     * 采样值与锚定时刻严格配对，IPC 往返时延及其抖动不再造成视觉光标的
     * 系统性滞后与回跳（后台预渲染负载下时延可达数十～数百毫秒）。
     * seek/stop/粘贴等非轮询写入不更新该时间戳 —— 陈旧的时间戳让
     * useVisualPlayhead 走硬复位分支，不会被外推放大。
     */
    playheadSampledAtMs: number;
    /**
     * 待执行的“聚焦播放光标”请求（粘贴后跳转光标时设置）。
     *
     * 粘贴可能显著扩充工程全长（水平可滚动范围随之扩大）。若在 fulfilled
     * reducer 提交之前就尝试滚动，dynamicProjectSec / DOM 内容宽度都还是
     * 旧值，滚动会被旧上限钳制，导致光标无法进入画面。因此这里只记录
     * 目标位置，由 TimelinePanel 的 useLayoutEffect 在新状态与 DOM 均提交
     * 后再执行滚动并回写 null。
     */
    pendingPlayheadRevealSec: number | null;
    playbackClipId: string | null;
    playbackAnchorSec: number;

    runtime: {
        device: string;
        modelLoaded: boolean;
        audioLoaded: boolean;
        hasSynthesized: boolean;
        isPlaying: boolean;
        /** "传输层原地等待渲染"：isPlaying=true 但引擎位置冻结（后台渲染
         * 进行中遇到未渲染窗口——起播位置落在其中，或播放途中推进到其
         * 开头——保持播放态静音等待，就绪后自动开始/继续播放）。轮询据此
         * 跳过外推、冻结播放光标；视觉层的 isTransportAdvancing 代理经由
         * 播放启动时的 positionSec 归零自然为 false，无需额外接线。 */
        playbackWaitingForRender: boolean;
        playbackTarget: string | null;
        playbackPositionSec: number;
        /**
         * 宿主说在播、且位置真的在前进（由两次连续采样算出）。
         *
         * 【为什么与 `isPlaying` 并存】`isPlaying` 是"宿主说在播"的镜像，起播第一条
         * 采样到达之前它是假的；而视觉推进不能等它 —— 那正是"跳到位之后卡一会儿"。
         */
        positionAdvancing: boolean;
        playbackDurationSec: number;
        /**
         * 最近一次播放采样是不是**宿主在回答**（后端 `host_authoritative`）。
         *
         * 【为什么它必须进状态】轮询节奏此前只看 `isPlaying` —— 而那是前端镜像，
         * 起播那一瞬还是 false。于是采样停在 400 ms，光标只能一格一格地挪
         * （"跳到位之后卡一会儿"）。`host_authoritative` 一旦为真，采样节奏就必须
         * 跟上宿主，与"谁认为在播"无关。
         */
        hostAuthoritative: boolean;
        /**
         * 最近一条采样的年龄（毫秒，后端 `position_age_ms`）；`null` = 后端没给。
         *
         * 【为什么它必须进状态】后端的 `isPlaying` 曾经是一个**永不过期的闩锁**：
         * VEGAS 停播时直接停止调用 `process()`、不发 `kPlaying=0` 的块，于是它永远
         * 为真，前端按 1x 外推 —— 用户看到的是"停止后光标还要往前多走一小段"。
         * 后端现在给了播放位寿命（`block_playing_ttl_ms`），前端仍要用年龄兜一层：
         * **两个独立的地方都错**才会出错。
         */
        positionAgeMs: number | null;
        /** 最近一条采样的来源：host / block / seek / capture / offline / stale。 */
        transportSource: string;
        /**
         * 最近一条被采纳采样的单调序号（后端 `sample_seq`）。
         *
         * 【为什么需要它】推送与轮询是同一份语义的两个来源；只按纪元去重拦不住
         * "同一场播放里两条通道的先后"，晚到的旧读数会把光标拽回去。
         */
        lastTransportSeq: number;
        gpuBackend: string;
    };

    /**
     * 传输层纪元（单调递增）。播放头所有权在 播放/暂停/停止/seek 之间
     * 交接的瞬间递增；30Hz 播放轮询在派发时携带当时的纪元，fulfilled 时
     * 与当前纪元比对，不一致的响应（跨传输操作的迟到/乱序快照）直接丢弃。
     *
     * 背景：后端预渲染（ONNX 推理）会令 IPC 往返延迟至数十～数百毫秒，
     * 停止→播放的间隙采样（引擎已归零 base/position）或停止前的播放采样
     * 迟到后按旧语义应用，会把 isPlaying 复活/掐灭并把光标改写成 0 或旧
     * 播放位置 —— 即反复播放/暂停/停止时播放光标跳变的主要根源。与
     * `_latestHistoryOpRequestId` / seekPlayhead 的乱序防护同理。
     */
    _transportEpoch: number;

    /**
     * 最近一次 stop/pause 命令**开始瞬间**的真实播放状态（由
     * `stopAudioPlayback.pending` 在乐观置 false 之前捕获）。
     * `stopAudioPlayback` thunk 据此判定 wasPlaying（Stop 是否恢复锚点），
     * 避免任何基于 playhead/anchor 差值的误判恢复（跳变）。
     */
    _stopInterruptedPlayback: boolean;
}

const initialTransportState: TransportState = {
    playbackRenderingActive: false,
    playbackRenderingTarget: null,
    playbackBlockingRenderActive: false,
    playbackRateVersion: 0,

    playheadSec: 0,
    // 【为什么不是 0】这个字段是"本地最后一次写光标的时刻"（performance.now() 的毫秒数），
    // 停止态采样用它判断"用户刚拖过/刚 seek 过"，300 ms 内不改写光标。初值 0 会让
    // **进程启动后的前 300 ms** 一律被当成"刚写过"：宿主在启动时给的定位被静默丢掉，
    // 而这段窗口恰好是测试与首帧最容易落进去的地方（CI 上这条用例因此稳定失败）。
    // 负无穷表示"从来没有写过"，差值恒为正无穷，判据只在真的写过之后才成立。
    playheadLocalAtMs: Number.NEGATIVE_INFINITY,
    playheadSampledAtMs: 0,
    pendingPlayheadRevealSec: null,
    playbackClipId: null,
    playbackAnchorSec: 0,

    runtime: {
        device: "unknown",
        modelLoaded: false,
        audioLoaded: false,
        hasSynthesized: false,
        isPlaying: false,
        playbackWaitingForRender: false,
        playbackTarget: null,
        playbackPositionSec: 0,
        positionAdvancing: false,
        playbackDurationSec: 0,
        hostAuthoritative: false,
        positionAgeMs: null,
        transportSource: "stale",
        lastTransportSeq: 0,
        gpuBackend: "",
    },
    _transportEpoch: 0,
    _stopInterruptedPlayback: false,
};

const transportSlice = createSlice({
    name: "transport",
    initialState: initialTransportState,
    reducers: {
        /** 镜像后端 `playback_rendering_state` 事件的 active/target（进度走 App 本地状态）。
         *  `blocking` 为阻塞式前台预渲染（target="original"）的独立镜像；缺省时按
         *  active+target 推导（测试夹具与旧调用方的兼容路径）。 */
        setPlaybackRenderingState(
            state,
            action: PayloadAction<{
                active: boolean;
                target: string | null;
                blocking?: boolean;
            }>,
        ) {
            state.playbackRenderingActive = action.payload.active;
            state.playbackRenderingTarget = action.payload.target;
            state.playbackBlockingRenderActive =
                action.payload.blocking ??
                (action.payload.active && action.payload.target === "original");
        },
        setPlayheadSec: {
            reducer(state, action: PayloadAction<{ sec: number; atMs: number }>) {
                // 【为什么这里是全仓的单一闸门】乐观写播放光标只有这一个入口，而"跳转"
                // 在非 ARA 宿主里必然失败（`set_transport` 需要 ARA 播放请求）。闸在
                // 入口上，十几处"先写乐观值再打后端"的调用点就一起被覆盖 —— 否则每一处
                // 都要自己判一次，而漏掉任何一处都会重现"先跳过去再跳回来"。
                if (!intentPlayheadSec(state, action.payload.sec)) return;
                state.playheadLocalAtMs = action.payload.atMs;
            },
            // 【为什么时间戳走 `prepare`】reducer 必须纯：卫星窗口会重放广播动作
            // （detachBridge），"同一 action 对象必须得到同一新状态"。此前在 reducer
            // 里读时钟，两个窗口为同一条跳转算出不同的避让窗口。墙钟（而非
            // performance.now()）是因为它跨窗口可比 —— 比较对象是轮询采样携带的
            // 到达时刻（见 transport.ts 的 localWriteRecent），两者必须同一时间基
            // （与 saveDockPreset 的 createdAtMs 同一模式）。
            prepare(sec: number) {
                return { payload: { sec, atMs: Date.now() } };
            },
        },
        /** 设置/清除待执行的“聚焦播放光标”请求（见 pendingPlayheadRevealSec 注释）。 */
        setPendingPlayheadReveal(state, action: PayloadAction<number | null>) {
            state.pendingPlayheadRevealSec = action.payload;
        },
    },
    extraReducers: (builder) => registerTransportCases(builder),
});

export const { setPlaybackRenderingState, setPlayheadSec, setPendingPlayheadReveal } =
    transportSlice.actions;

export default transportSlice.reducer;
