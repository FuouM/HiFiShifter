/**
 * Phase semantics of the blank-area seek gesture (pure function, shared by kernel and panel).
 * Rule: while playing, press and drag do not move the playhead; release seeks and continues playing.
 * Design notes: docs/frontend/components/layout/timeline/kernel/interaction/seekGesture.md
 */

/** seek 手势的阶段：按下 / 拖拽中间帧 / 松手收尾。 */
export type SeekGesturePhase = "press" | "move" | "release";

/** 播放头的写入方式。 */
export type SeekPlayheadWrite = "none" | "preview" | "commit";

export interface SeekGesturePlan {
    /**
     * 是否执行「空白点击」的选中语义（清空 clip 选中 + 按设置切换当前轨道）。
     *
     * 只在**按下**时执行一次：松手不再重复（旧实现按下与松手都走提交分支，
     * 同一语义被执行两次）。
     */
    readonly blankClickSemantics: boolean;
    /**
     * 播放头写入方式：
     * - `"none"`：完全不写（播放中按下 / 拖拽）；
     * - `"preview"`：只写前端乐观值，按 rAF 节流，不打后端；
     * - `"commit"`：写乐观值并提交后端 seek。
     */
    readonly playhead: SeekPlayheadWrite;
}

/**
 * 解析本次 seek 事件的执行计划。
 *
 * @param phase seek 手势阶段。
 * @param isPlaying 当前是否播放中。调用方应传 store 的**实时**值
 *   （`store.getState().session.runtime.isPlaying`），而不是 effect 提交后
 *   才刷新的镜像。
 * @returns 执行计划；详见 `SeekGesturePlan`。
 */
export function planSeekGesture(phase: SeekGesturePhase, isPlaying: boolean): SeekGesturePlan {
    if (phase === "press") {
        return {
            blankClickSemantics: true,
            // 播放中按下不跳转：否则立即写下的乐观值会被随后的播放轮询拽回引擎
            // 位置（闪回的根因），且松手前音频已因后端 seek 跳走。
            playhead: isPlaying ? "none" : "commit",
        };
    }
    if (phase === "move") {
        return {
            blankClickSemantics: false,
            playhead: isPlaying ? "none" : "preview",
        };
    }
    // release：无论是否播放都提交落点。播放中提交后引擎 seek 到该处、传输层
    // 保持播放（后端 `set_transport` 不改 is_playing），即"延续播放状态"。
    return { blankClickSemantics: false, playhead: "commit" };
}
