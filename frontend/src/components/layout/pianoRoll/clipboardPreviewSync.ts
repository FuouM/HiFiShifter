/*
 * Factory for the clipboard-preview cache's slot-alignment strategy.
 * Only the result of the latest read counts; cancel on unmount.
 * Design notes: docs/frontend/components/layout/pianoRoll/clipboardPreviewSync.md
 */

import type { ParamClipboardData } from "./paramClipboardMapping";

/** 读取槽位里的参数线载荷；无数据/不可读时返回 null。 */
export type ParamClipboardReader = () => Promise<ParamClipboardData | null>;

export interface ClipboardPreviewSync {
    /**
     * 对齐一次：读取槽位，并把结果交给 `apply`（读到参数线数据则给出数据，
     * 否则给出 null —— 调用方据此清空预览，不残留上一次的曲线）。
     */
    sync(apply: (data: ParamClipboardData | null) => void): Promise<void>;
    /** 取消：之后到达的读取结果不再交给 `apply`（组件卸载时调用）。 */
    cancel(): void;
}

export function createClipboardPreviewSync(read: ParamClipboardReader): ClipboardPreviewSync {
    let token = 0;
    return {
        async sync(apply) {
            const mine = (token += 1);
            // 两条分支（try 成功 / catch 置空）都会赋值，初始值用不到。
            let data: ParamClipboardData | null;
            try {
                data = await read();
            } catch {
                // 槽位不可读（外来数据 / 平台不支持该格式）等价于"没有参数线数据"：
                // 预览应当清空，而不是留着上一次的曲线骗人。
                data = null;
            }
            // 期间又对齐过（或已取消）：本次结果已过期，丢弃。
            if (mine !== token) return;
            apply(data);
        },
        cancel() {
            token += 1;
        },
    };
}
