/**
 * Kernel availability of the timeline panel: records why the WebGL2 kernel failed so the
 * panel can show the self-service failure notice instead of the track area.
 */

import React from "react";
import { frontendLog } from "../../../services/frontendLog";

export function useKernelAvailability() {
    /**
     * 内核运行期失败的原因（`null` = 未失败）。
     *
     * 【为什么需要】WebGL2 不可用（老驱动 / 远程桌面 / GPU 黑名单 / 上下文数超限）
     * 是预期内的环境差异。内核是**唯一**渲染路径，没有回退可走，因此必须让用户能
     * 自助排障——失败界面（`KernelUnavailableNotice`）要展示具体原因。
     *
     * 【为什么用 state 而不是 ref】它决定渲染内核还是失败界面，必须触发重渲染。
     *
     * 【为什么置位后不再尝试】失败原因（无 GL）在会话内不会自愈，而每次重渲染都重挂
     * 一次内核会反复失败并刷日志。要恢复只需刷新页面。
     */
    const [kernelUnavailableReason, setKernelUnavailableReason] = React.useState<string | null>(
        null,
    );

    /**
     * `TimelineKernelView` 回报内核不可用：记录原因并告警。
     *
     * 流程：记录原因（触发重渲染，切到失败界面）→ 控制台告警（带原因，供诊断）。
     *
     * 特殊说明 1：**没有回退**。旧实现（原生滚动 + Canvas2D）已随阶段 2/3 删除，
     * 因此这里不会、也无法切回任何第二套渲染实现；唯一出路是失败界面 + 重启。
     *
     * 特殊说明 2：用 `useCallback` 保持引用稳定——它经 props 传给内核视图，而视图把
     * 它放进「回调镜像」ref；引用抖动虽不会重建宿主，但稳定引用更省心。
     *
     * @param reason 失败原因（来自内核创建的 catch）。
     */
    const handleKernelUnavailable = React.useCallback((reason: string) => {
        frontendLog(
            "warn",
            `[TimelinePanel] timeline kernel unavailable (${reason}); there is no fallback render path`,
        );
        setKernelUnavailableReason(reason);
    }, []);

    return { kernelUnavailableReason, handleKernelUnavailable };
}
