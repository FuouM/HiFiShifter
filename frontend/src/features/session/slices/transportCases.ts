// Thunk lifecycle cases that write only the transport slice (registered as its extraReducers).
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import { isPluginMode } from "../../../services/hostCapabilities";
import {
    transportPushed,
    type TransportSample,
    type TransportSampleMeta,
} from "../sessionSlice/extraReducers/transport";
import { seekPlayhead, syncPlaybackState } from "../thunks/transportThunks";
import type { TransportState } from "./transportSlice";

export function registerTransportCases(builder: ActionReducerMapBuilder<TransportState>) {
    builder
        .addCase(seekPlayhead.pending, (state) => {
            // seek 交接播放头所有权：seek 之前派发的在途播放轮询采样的是
            // seek 前的引擎位置，其迟到响应会把光标拽回旧位置（先跳回再
            // 被 seek 后的轮询拉回 —— 播放中点击标尺/拖拽时的可见跳变）。
            //
            // 【为什么不再有 `_pluginSeekRequestId`】"这次定位落地了没有"现在是
            // **后端**的事实（`SeekIntent` 窗口，见 `render/transport.rs`）。前端
            // 替权威猜"再压多久"只会在命令回执早于宿主落地时把旧读数放进来 ——
            // 那正是"跳过去又跳回来"。多一个在途 id 只会多一处会漂移的状态。
            state._transportEpoch = (Number(state._transportEpoch) || 0) + 1;
        })
        .addCase(seekPlayhead.rejected, (state) => {
            state._transportEpoch += 1;
        })
        .addCase(syncPlaybackState.fulfilled, (state, action) => {
            applyTransportSample(
                state,
                action.payload as TransportSample,
                action.meta.arg as TransportSampleMeta | undefined,
                (action.payload as TransportSample).receivedAtMs,
            );
        })
        .addCase(transportPushed, (state, action) => {
            // 推送没有"派发时刻"：它由宿主侧的视图定时器产生，到达即代表此刻。
            applyTransportSample(
                state,
                action.payload,
                undefined,
                (action.meta as TransportPushMeta | undefined)?.receivedAtMs,
            );
        });
}

/** `transportPushed` 的 meta：派发点读取的到达时刻。 */
interface TransportPushMeta {
    receivedAtMs: number;
}

/**
 * 把**一条**采样应用到会话状态上。
 *
 * 【为什么抽成纯函数】轮询与推送是两条通道、一份语义。两份实现迟早会漂移，而漂移
 * 的形态是"同一个宿主状态，两条通道画出两条不同的光标"。
 *
 * 【为什么没有时钟读取】决策时间戳（时延外推、本地写入避让）全部来自动作携带的
 * 墙钟读数（见 `TransportSample.receivedAtMs`）—— 本函数必须对"同一动作"给出
 * 同一结果，卫星窗口会原样重放它们。唯一的例外是采样锚点
 * （`playheadSampledAtMs`）：它锚定视觉插值，必须与消费方（RAF）同时钟源，
 * 由 reducer 现场读 `performance.now()`，见写入处的注释。
 */
function applyTransportSample(
    state: TransportState,
    payload: TransportSample,
    arg: TransportSampleMeta | undefined,
    receivedAtMs: number | undefined,
): void {
    if (!payload.ok) {
        return;
    }
    // 阻塞式前台预渲染（target="original"）active 期间，引擎尚未
    // 真正进入 playing，此刻的传输态是上一场播放/seek 的陈旧值，
    // 一概拒采。渲染完成事件（active=false）先于渲染期间派发的
    // 轮询响应被处理（同一 IPC 通道按序送达），所以该镜像可靠：
    // 没有它，短渲染（全缓存命中）完成后实时轮询已推进光标，
    // 迟到的"未播放"采样（纪元未变、乱序防护拦不住）会经跃迁
    // 分支把光标拽回播放起点、掐灭 isPlaying 并让轮询停摆 ——
    // 光标卡死而音频继续播。
    // 注意读取的是 playbackBlockingRenderActive（按 target 隔离
    // 的前台渲染镜像）：后台渲染的完成事件不得提前关闭本窗口。
    // 【为什么只对独立 App 生效】那里的"阻塞式前台预渲染"会让引擎位置暂时冻结，
    // 采样确实是陈旧的；插件形态的渲染**不改变宿主位置**，把采样一起吞掉只会
    // 让光标停住（"跳到位之后卡一会儿"）。
    if (!isPluginMode() && state.playbackBlockingRenderActive) {
        return;
    }
    // 乱序防护：轮询在派发时携带当时的传输纪元，响应到达时若纪元
    // 已推进（期间发生过 播放/停止/seek 或 isPlaying 翻转），说明
    // 该快照采样于旧的传输状态 —— 按新语义应用会把 isPlaying 复活/
    // 掐灭，并把光标改写成旧播放位置或 0（反复播放/暂停/停止时
    // 播放光标跳变的主要根源）。直接丢弃，等下一次轮询读取新态。
    // arg 缺省（推送通道、测试夹具）时不做乱序拦截：它没有"派发时刻"，也就没有迟到。
    if (arg && typeof arg.epoch === "number" && arg.epoch !== state._transportEpoch) {
        return;
    }
    // 【乱序防护的第二种形态：读数序号】纪元判的是"传输态有没有变"，它拦不住
    // "同一场播放里两条通道的先后"。推送与轮询现在都带 `sample_seq`（后端在产生
    // 读数的那一刻分配），序号**更小**的一律丢弃 —— 于是晚到的旧读数不会再拽回光标。
    //
    // 【为什么判据是"严格更小"而不是"小于等于"】`sample_seq` 标识的是**后端发布了
    // 哪一次读数**，而一条读数里还带着会随时间变化的派生事实：`position_age_ms` 与
    // 由它决定的 `is_playing`。同一个序号可以被读多次，每次读到的派生事实不同 ——
    // 典型场景正是 REAPER 的 Item（take FX）：宿主停播后**不再送音频块**，序号就冻住
    // 了，而"播放位已过期"恰恰是在后续这些同序号读数里才表达出来的。用 `<=` 把它们
    // 当重复丢掉，界面就永远停在"宿主还在播"，光标按 1x 无限前漂（"播放时光标能动、
    // 但不会停止"）。同序号的两条读数不可能乱序（它们是同一份发布的重复读取），
    // 后到的那条只会更新，不会把光标拽回旧位置。
    const sampleSeq = typeof payload.sample_seq === "number" ? payload.sample_seq : null;
    if (sampleSeq !== null && sampleSeq < state.runtime.lastTransportSeq) {
        return;
    }
    if (sampleSeq !== null) {
        state.runtime.lastTransportSeq = sampleSeq;
    }
    // 【为什么不再看 `_pluginSeekRequestId`】"这次定位落地了没有"现在是**后端**的
    // 事实（`SeekIntent` 窗口，见 render/transport.rs）。前端替权威猜"再压多久"
    // 只会在命令回执早于宿主落地时把旧读数放进来 —— 那正是"跳过去又跳回来"。

    const nextIsPlaying = Boolean(payload.is_playing);
    const nextTarget = payload.target ?? null;
    const nextPositionSec = payload.position_sec ?? 0;
    const nextDurationSec = payload.duration_sec ?? 0;
    // "传输层原地等待渲染"（Case A + Case B 统一）：后台渲染进行中
    // 遇到未渲染窗口（起播位置落在其中，或播放途中推进到其开头）
    // 时引擎保持 is_playing=true 但位置冻结，等待渲染完成后自动
    // 开始/继续播放。旧后端不带此字段 → 视为 false。
    const nextWaitingForRender = nextIsPlaying && Boolean(payload.waiting_for_render);
    // 【不再有"起播窗口"】此前这里用一条 500ms / 0.05s 的规则丢弃"看起来
    // 不像起播点"的采样，用来遮住"引擎从别处起播"的症状。起播点已收敛到
    // 引擎的绝对位置，这类采样不再存在；保留那条规则只会把真实状态挡在外面
    // （表现是"光标钉住、音频已经走了"）。停止态的陈旧读数仍由下方
    // `frozenSec > EPS_SEC` 与 `stale` / `localWriteRecent` 三道闸门挡住。
    // 轮询节奏的唯一依据（见 `runtime.hostAuthoritative`）：它回答"这份位置
    // 是不是宿主给的"，与"谁认为在播"无关。
    state.runtime.hostAuthoritative = Boolean(payload.host_authoritative);
    // 【读数年龄必须落到状态里】后端一直在算 `position_age_ms`，而全仓**零引用**。
    // 它回答的是"这份读数有多旧"，正是"宿主停止后光标还在走"要用的那道闸门
    // （见 `selectIsTransportAdvancing`）。
    state.runtime.positionAgeMs =
        typeof payload.position_age_ms === "number" ? payload.position_age_ms : null;
    state.runtime.transportSource = payload.transport_source ?? payload.position_source ?? "host";

    // 原地等待采样：保持播放态、光标冻结 —— 不做时延外推（位置
    // 并未前进，外推会让光标按 IPC 时延缓慢漂移）、不改写
    // playheadSec，并**归零 playbackPositionSec**：它是
    // isTransportAdvancing 代理（isPlaying && positionSec > ε）的
    // 输入，Case A 进入等待时它停留在冻结前最后一个前进采样值
    // （>0）—— 不归零会让视觉插值 RAF 以 1x 从冻结前锚点外推
    // 整个等待时长（无界前漂），恢复采样到达时光标大幅回跳
    // （往复跳动的根源）。归零后 advancing 翻 false、RAF 停止，
    // 光标冻结在当前视觉位置；渲染完成后的首个前进采样经正常
    // 分支以新鲜锚点恢复推进。
    if (nextWaitingForRender) {
        if (!state.runtime.playbackWaitingForRender) {
            state.runtime.playbackWaitingForRender = true;
        }
        if (state.runtime.playbackPositionSec !== 0) {
            state.runtime.playbackPositionSec = 0;
        }
        return;
    }

    // 采样外推：payload 的 base+position 是"后端执行命令那一刻"
    // 的引擎位置；从派发到采样到达（≈IPC 往返）的时延内引擎继续
    // 前进。把它外推到到达时刻才是此刻的真实可听位置 —— 否则视觉
    // 插值会系统性滞后一个往返时延（后台预渲染负载下可达数十~数百
    // 毫秒），且时延抖动会让光标在每次采样到达时反复回跳、暂停时
    // 前跳、播放时后跳。外推后"采样值=到达时刻位置"与锚定时刻严格
    // 配对，插值逐样本精确（见 useVisualPlayhead 的锚定注释）。
    // 【两个时刻都随动作携带、都是墙钟】reducer 不读时钟，卫星窗口
    // 重放同一条动作才能得到与主窗口相同的外推（性能时钟原点不同，
    // 比较无意义；墙钟跨窗口可比）。
    // 引擎已冻结（停止/自动暂停）时不外推：冻结位置是真实停止点。
    const dispatchedAtMs = arg?.dispatchedAtMs;
    const latencySec =
        // 宿主值在回复时读取；排队等待合成不是采样年龄，不能把整段RTT加到DAW位置。
        nextIsPlaying &&
        !payload.host_authoritative &&
        typeof dispatchedAtMs === "number" &&
        typeof receivedAtMs === "number"
            ? Math.max(0, (receivedAtMs - dispatchedAtMs) / 1000)
            : 0;

    // 0.5ms 阈值：避免轮询带来的浮点抖动导致无意义的 Redux 更新
    const EPS_SEC = 0.0005;

    let nextplayheadSec = state.playheadSec;
    if (payload.host_authoritative && !nextIsPlaying) {
        // DAW停播时的seek也有真实位置；独立app仍保留本地编辑游标。
        nextplayheadSec = Math.max(0, (payload.base_sec ?? 0) + nextPositionSec);
    } else if (nextIsPlaying) {
        const absSec = (payload.base_sec ?? 0) + nextPositionSec + latencySec;
        nextplayheadSec = Math.max(0, absSec);
    } else if (state.runtime.isPlaying) {
        // 播放→停止跃迁（音频自然结束 / 引擎等待重渲染时自动暂停）：
        // 引擎的 position 冻结在真实停止点，而本地光标还停留在最后
        // 一次轮询采样（略落后）。对齐一次，保证视觉位置 = 真实
        // 位置；此后的轮询（is_playing=false 分支）不再改写光标。
        //
        // 防呆：引擎被用户停止（handle_stop）后 base/position 一并
        // 归零。竞态下（阻塞预渲染窗口溜进的轮询、乱序响应）这个
        // 0/0 不代表真实停止点 —— 写 0 会把光标拽到工程开头。真实
        // 冻结点（自动暂停 / 自然结束）总是 > 0；从 0.0 起播且首个
        // 块即自动暂停时冻结点本就是 0，光标已在该处，不写亦无偏差。
        const frozenSec = Math.max(0, (payload.base_sec ?? 0) + nextPositionSec);
        if (frozenSec > EPS_SEC) {
            nextplayheadSec = frozenSec;
        }
    }

    // 【为什么在"要不要更新"之前算】它是一条**派生读数**，不是更新决策的一部分：
    // 宿主反复报同一个位置时（冻结），它必须翻成 false —— 否则视觉插值会一直按
    // 1x 外推，光标在冻结的画面上继续前漂，比不动更糟。
    const positionAdvancing =
        nextIsPlaying && nextPositionSec > state.runtime.playbackPositionSec + EPS_SEC;
    const advancingChanged = positionAdvancing !== state.runtime.positionAdvancing;

    const shouldUpdatePlaybackFields =
        nextIsPlaying !== state.runtime.isPlaying ||
        nextTarget !== state.runtime.playbackTarget ||
        state.runtime.playbackWaitingForRender ||
        advancingChanged ||
        Math.abs(nextPositionSec - state.runtime.playbackPositionSec) > EPS_SEC ||
        Math.abs(nextDurationSec - state.runtime.playbackDurationSec) > EPS_SEC ||
        Math.abs(nextplayheadSec - state.playheadSec) > EPS_SEC;

    if (!shouldUpdatePlaybackFields) {
        // No state change needed.
        return;
    }

    if (nextIsPlaying !== state.runtime.isPlaying) {
        // 应用 isPlaying 跃迁的同时推进传输纪元：同一窗口内其他
        // 在途轮询（采样于跃迁另一侧，如 200ms 渲染完成延迟同步与
        // 30Hz 轮询并发）的迟到响应按乱序丢弃，避免把刚应用的
        // 跃迁再次翻转/回退。
        state._transportEpoch = (Number(state._transportEpoch) || 0) + 1;
    }

    state.runtime.isPlaying = nextIsPlaying;
    state.runtime.playbackTarget = nextTarget;
    // 走到正常应用分支说明已不在"起点等待渲染"状态（等待采样在
    // 上游被拦截）：清除标志。首个前进采样同时携带新位置与时延
    // 外推，视觉插值以新鲜锚点从起播位置自然恢复推进。
    state.runtime.playbackWaitingForRender = false;
    state.runtime.playbackDurationSec = nextDurationSec;
    state.runtime.positionAdvancing = positionAdvancing;

    // ★ 光标写入规则：播放中采样照常驱动；停止态采样**仅当引擎给出
    // > 0 的冻结点**（自然结束 / 冻结在真实位置）时才对齐光标 ——
    // handle_stop 会把引擎位置归零，若把该 0 应用进来会把用户光标
    // 拽到工程开头（停止时的光标定位由 stop 路径的 stopped_at /
    // 锚点回写负责）。
    // 该规则同时使"常驻低频看门狗轮询"（见 App.tsx）安全：未播放时
    // 采样通常读到 0，只用于纠正 isPlaying 镜像，不触碰光标。
    // 【为什么停止态要避让本地写入】见 `playheadLocalAtMs` 的注释：
    // 拖拽/seek 之后宿主光标还没跟上，这一拍读到的旧值会把光标拽回去。
    // 300 ms 覆盖"拖拽过程中"与"seek 刚发出"两个窗口；播放态不受影响。
    // 两个时刻都是动作携带的墙钟读数（见 receivedAtMs / setPlayheadSec 的
    // prepare），重放确定；缺省（手造动作）视为"从未本地写入"，不避让。
    // 残值没有资格改光标：`stale` 说的是"这个位置是上一次观测"，不是"现在在哪"。
    const stale = payload.position_source === "stale";
    const localWriteRecent =
        !nextIsPlaying &&
        typeof receivedAtMs === "number" &&
        receivedAtMs - state.playheadLocalAtMs < 300;
    if (!stale && !localWriteRecent && (nextIsPlaying || nextplayheadSec > 0)) {
        state.runtime.playbackPositionSec = nextPositionSec;
        if (nextplayheadSec !== state.playheadSec) {
            state.playheadSec = nextplayheadSec;
            // 记录采样锚点时刻：视觉插值据此把外推直线锚定在该时刻
            // （而非 React 提交时刻），使采样值与锚定时刻严格配对。
            // 【为什么这里读本地性能时钟而不是用 receivedAtMs】锚点必须与
            // 消费方（rAF / useVisualPlayhead 的 performance.now()）同时钟源
            // —— 每个窗口存自己的原点，插值才有意义。卫星窗口禁用插值
            // （enabled=false，见 useVisualPlayhead 的参数注释），不消费该
            // 字段；两窗口该字段数值不同是设计使然，不构成重放分歧。
            state.playheadSampledAtMs = performance.now();
        }
    }
    if (!nextIsPlaying) {
        state.playbackClipId = null;
    }
}
