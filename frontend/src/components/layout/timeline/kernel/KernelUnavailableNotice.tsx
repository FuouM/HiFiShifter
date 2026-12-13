/**
 * Timeline render kernel · "unavailable" notice UI shown when WebGL2 is unavailable.
 * Rule: no retry button, no silent degrade; show reason, a hit-probability-ordered checklist and copyable diagnostics.
 * Design notes: docs/frontend/components/layout/timeline/kernel/KernelUnavailableNotice.md
 */
import React from "react";
import { Flex } from "@radix-ui/themes";
import { AppButton } from "../../../../ui";

import { useI18n } from "../../../../i18n/I18nProvider";
import { collectGlDiagnostics } from "../../renderKernel/gl/glDiagnostics";

interface Props {
    /** 失败原因（来自内核视图的回报，用于日志与展示）。 */
    readonly reason: string;
}

export const KernelUnavailableNotice: React.FC<Props> = ({ reason }) => {
    const { tf } = useI18n();
    const [copied, setCopied] = React.useState(false);
    // 「已复制」2 秒后复位。定时器句柄必须留存并在卸载时清掉：本界面会随内核
    // 恢复（上下文 restored）整棵卸载，未清理的 setTimeout 会对已卸载的组件
    // setState，React 19 下不再静默忽略而是打警告。
    const copiedTimerRef = React.useRef<ReturnType<typeof setTimeout> | null>(null);
    React.useEffect(
        () => () => {
            if (copiedTimerRef.current !== null) clearTimeout(copiedTimerRef.current);
        },
        [],
    );

    /**
     * 复制诊断信息到剪贴板。
     *
     * 流程：收集诊断 → 优先 `navigator.clipboard.writeText` → 失败则退回
     * `textarea` + `execCommand("copy")`（与面板既有的复制实现同一模式）→ 成功后
     * 短暂显示"已复制"。
     *
     * 特殊说明：两级兜底是必要的——Tauri / 非安全上下文下 `navigator.clipboard`
     * 可能不可用，而诊断信息正是排障时最需要交出去的东西。复制失败不阻断任何流程
     * （界面本身仍展示原因）。
     */
    const handleCopy = React.useCallback(async () => {
        const d = collectGlDiagnostics();
        const text = [
            `reason: ${reason}`,
            `webgl2: ${d.webgl2}`,
            `webgl1: ${d.webgl1}`,
            `devicePixelRatio: ${d.devicePixelRatio}`,
            `userAgent: ${d.userAgent}`,
        ].join("\n");
        try {
            await navigator.clipboard.writeText(text);
        } catch {
            try {
                const textarea = document.createElement("textarea");
                textarea.value = text;
                textarea.style.position = "fixed";
                textarea.style.opacity = "0";
                document.body.appendChild(textarea);
                textarea.select();
                document.execCommand("copy");
                textarea.remove();
            } catch {
                // 忽略复制失败：界面仍展示原因与排查清单。
            }
        }
        setCopied(true);
        if (copiedTimerRef.current !== null) clearTimeout(copiedTimerRef.current);
        copiedTimerRef.current = window.setTimeout(() => {
            copiedTimerRef.current = null;
            setCopied(false);
        }, 2000);
    }, [reason]);

    return (
        <Flex
            direction="column"
            gap="3"
            align="center"
            justify="center"
            className="absolute inset-0 px-6 text-center"
        >
            <span className="hs-type-section font-bold">{tf("kernel_unavailable_title")}</span>
            <span className="hs-type-muted">{tf("kernel_unavailable_reason")}</span>
            <span className="hs-type-caption max-w-[620px] text-left whitespace-pre-line">
                {tf("kernel_unavailable_hints")}
            </span>
            <AppButton size="sm" onClick={() => void handleCopy()}>
                {copied ? tf("kernel_unavailable_copied") : tf("kernel_unavailable_diagnostics")}
            </AppButton>
        </Flex>
    );
};
