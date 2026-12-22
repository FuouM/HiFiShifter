/**
 * The two reducers of ripple editing (switch + direction).
 * Isomorphic to auto scroll; left-click only toggles.
 * Design notes: docs/frontend/features/session/sessionSlice/ripple.md
 */
import type { PayloadAction } from "@reduxjs/toolkit";
import type { TimelinePrefsState } from "../slices/timelinePrefsSlice";

import { isRippleScope, type RippleScope } from "../rippleMode";

/** 翻转波纹编辑开关（不触碰方向）。 */
export function toggleRippleEnabledReducer(state: TimelinePrefsState) {
    state.rippleEnabled = !state.rippleEnabled;
}

/**
 * 设置波纹编辑方向。
 *
 * 【为什么静默忽略非法值】与 `setAutoScrollMode` 同约定：reducer 是"写入前的最后
 * 一道白名单"。非法值只可能来自代码写错或旧测试夹具 —— 抛错会把整个 dispatch 链路
 * 炸掉，而丢弃只会让界面停在原方向。
 *
 * 【为什么不在这里顺手开启开关】"选方向即开启"是**交互策略**，住在调用方
 * （`ActionBar`）里；reducer 只负责状态本身。
 */
export function setRippleScopeReducer(
    state: TimelinePrefsState,
    action: PayloadAction<RippleScope>,
) {
    if (isRippleScope(action.payload)) {
        state.rippleScope = action.payload;
    }
}
