/**
 * Backend `channel_scan_progress` → re-fetch the timeline after background
 * channel folding, and one summary notice per finished scan round.
 */
import { useCallback, useEffect, useRef } from "react";
import { useAppDispatch } from "../../app/hooks";
import { fetchTimeline } from "../../features/session/thunks/transportThunks";
import { useI18n } from "../../i18n/I18nProvider";
import type { ShowNotice } from "../useStatusNotice";
import { useHostEvent } from "./useHostEvent";

// ── 后台声道折叠反馈 ────────────────────────────────────────────────────
// 打开工程 / 导入 / 换源后，没有权威判定档案的 Take 会被后台扫描按策略折叠为
// 单声道（渲染耗时减半）。折叠改的是 Take 的 `channel_mode`，也就是时间线的
// 真实状态，而前端不会轮询时间线 —— 必须让它看到，否则界面一直显示旧的
// 声道带数，用户会以为软件抽风。
//
// 【为什么要合并 + 延迟，而不是每批都处理】扫描按 64 个 Take 一批推进，一批
// 一次事件；逐批重拉时间线是拿一整份时间线换几十毫秒的收敛。但也不能只在
// 整轮结束才处理 —— 大工程上那会让界面长时间停在陈旧状态。
//
// 折中：**延迟一个很短的门槛再动手**。绝大多数扫描在门槛内就跑完了，于是
// 行为和以前完全一致（界面变化与解释同时出现，不会先变后解释）；只有真正
// 慢的扫描才会先渐进收敛。提示语仍只在整轮结束时给出一次，用累计计数，
// 保证数字是准的而不是流水账。
const CHANNEL_SCAN_FEEDBACK_DELAY_MS = 400;

interface ChannelScanPayload {
    done?: number;
    total?: number;
    folded?: number;
    pending?: number;
    finished?: boolean;
}

export function useChannelScanEvents(showNotice: ShowNotice): void {
    const dispatch = useAppDispatch();
    const { plural } = useI18n();
    const channelScanFeedbackRef = useRef<{
        timer: ReturnType<typeof setTimeout> | null;
        folded: number;
        pending: number;
        finished: boolean;
    }>({ timer: null, folded: 0, pending: 0, finished: false });

    const flushChannelScanFeedback = useCallback(() => {
        const state = channelScanFeedbackRef.current;
        if (state.timer != null) {
            clearTimeout(state.timer);
            state.timer = null;
        }
        const folded = state.folded;
        const pending = state.pending;
        // 折叠改的是时间线的真实状态，必须主动重拉一次才能收敛到界面。
        if (folded > 0) void dispatch(fetchTimeline());
        if (!state.finished) return;
        if (folded <= 0 && pending <= 0) return;
        // 各段完整成句、无前导标点，这里统一连接。
        const parts: string[] = [];
        if (folded > 0) {
            parts.push(plural("status_channel_scan_folded", folded));
        }
        if (pending > 0) {
            parts.push(plural("status_channel_scan_pending", pending));
        }
        showNotice(parts.join(" · "), 20_000);
    }, [dispatch, showNotice, plural]);

    // The flush timer must not fire into an unmounted tree.
    useEffect(() => {
        const feedback = channelScanFeedbackRef.current;
        return () => {
            if (feedback.timer != null) {
                clearTimeout(feedback.timer);
                feedback.timer = null;
            }
        };
    }, []);

    useHostEvent<ChannelScanPayload>("channel_scan_progress", (event) => {
        const feedback = channelScanFeedbackRef.current;
        const payload = event?.payload ?? {};
        const folded = Number(payload.folded ?? 0);
        const pending = Number(payload.pending ?? 0);
        // 计数是**整轮累计值**，取 max 只作防御（乱序事件不应让数字倒退）。
        feedback.folded = Math.max(feedback.folded, folded);
        feedback.pending = Math.max(feedback.pending, pending);
        if (payload.finished) {
            feedback.finished = true;
            flushChannelScanFeedback();
            // 整轮已结束，为下一轮复位（后台扫描会连跑多轮）。
            feedback.finished = false;
            feedback.folded = 0;
            feedback.pending = 0;
            return;
        }
        // 还没有折叠：没有任何需要让界面收敛的状态，不值得排一次重拉。
        if (feedback.folded <= 0 || feedback.timer != null) return;
        feedback.timer = setTimeout(() => {
            feedback.timer = null;
            flushChannelScanFeedback();
        }, CHANNEL_SCAN_FEEDBACK_DELAY_MS);
    });
}
