/**
 * The two reducers of auto scroll (switch + mode).
 * Independent functions to keep `sessionSlice.ts` within its line budget.
 * Design notes: docs/frontend/features/session/sessionSlice/autoScroll.md
 */
import type { PayloadAction } from "@reduxjs/toolkit";
import type { TimelinePrefsState } from "../slices/timelinePrefsSlice";

import { isAutoScrollMode, type AutoScrollMode } from "../../../utils/autoFollowScroll";

/** 翻转自动滚屏开关（不触碰模式）。 */
export function toggleAutoScrollReducer(state: TimelinePrefsState) {
    state.autoScrollEnabled = !state.autoScrollEnabled;
}

/**
 * 设置自动滚屏模式。
 *
 * 【为什么静默忽略非法值】与 `setRippleMode` 同约定：reducer 是"写入前的最后一道
 * 白名单"。非法值只可能来自代码写错或旧测试夹具 —— 抛错会把整个 dispatch 链路炸掉，
 * 而丢弃只会让界面停在原模式。
 *
 * 【为什么不在这里顺手开启自动滚屏】"选模式即开启"是**交互策略**，住在调用方
 * （`ActionBar`）里；reducer 只负责状态本身。把策略塞进 reducer 会让"设置模式"
 * 这个动作产生第二个副作用，而它无法从 action 名字上看出来。
 */
export function setAutoScrollModeReducer(
    state: TimelinePrefsState,
    action: PayloadAction<AutoScrollMode>,
) {
    if (isAutoScrollMode(action.payload)) {
        state.autoScrollMode = action.payload;
    }
}
