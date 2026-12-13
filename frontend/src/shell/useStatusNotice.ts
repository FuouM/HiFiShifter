/**
 * The status bar's single short-lived notice slot (text + tone + tooltip),
 * auto-hidden after a hold time. Shared by background-job summaries and
 * "why was this command refused" messages.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { AppStatusTone } from "../ui/StatusChip";

export type ShowNotice = (
    text: string,
    holdMs?: number,
    tone?: AppStatusTone,
    tooltip?: string,
) => void;

export interface StatusNotice {
    noticeText: string;
    noticeTone: AppStatusTone;
    noticeTooltip: string;
    showNotice: ShowNotice;
}

// ── 后端一次性提示位 ────────────────────────────────────────────────────
// 状态栏只有一个短暂提示位：渲染缓存命中统计与自动声道折叠的结论都写这里
//（两者都是"后台做完了一件事，顺带告诉用户一声"，同时出现时后到的覆盖前者
// 即可，不值得为它们各占一行）。
export function useStatusNotice(): StatusNotice {
    const [noticeText, setNoticeText] = useState("");
    /**
     * 提示位的语义色。
     *
     * 【为什么需要】这个位此前只有"后台做完了某件事"一种来源（成功）。加了"这条命令
     * 为什么被拒"之后，用绿色报告一件**没做成**的事会让用户以为它成了。
     */
    const [noticeTone, setNoticeTone] = useState<AppStatusTone>("success");
    /**
     * 提示片的悬停补充（可空）。
     *
     * 【为什么需要】状态栏只能放**状态**：一句话带指令的长句在那里会被父级的
     * `truncate` 从中间裁掉（状态片是 `shrink-0`，不参与收缩）。于是"是什么"留在
     * 片子里，"下一步怎么做"放进 `data-tooltip` —— 那是本项目唯一会如实换行、且
     * 跟随明暗主题的提示通道。
     */
    const [noticeTooltip, setNoticeTooltip] = useState("");
    const noticeHideTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const showNotice = useCallback<ShowNotice>(
        (text, holdMs = 15_000, tone = "success", tooltip = "") => {
            if (!text) return;
            setNoticeTone(tone);
            setNoticeText(text);
            setNoticeTooltip(tooltip);
            if (noticeHideTimerRef.current) clearTimeout(noticeHideTimerRef.current);
            noticeHideTimerRef.current = setTimeout(() => {
                setNoticeText("");
                setNoticeTooltip("");
            }, holdMs);
        },
        [],
    );
    // 卸载时清掉挂着的隐藏定时器（否则会在卸载后 setNoticeText）。
    useEffect(
        () => () => {
            if (noticeHideTimerRef.current) clearTimeout(noticeHideTimerRef.current);
        },
        [],
    );
    return { noticeText, noticeTone, noticeTooltip, showNotice };
}
