/**
 * Transport icon button: the ONLY primitive for stop / play / record / undo / redo / capture; `fill` and `active` are separate axes.
 * Design notes: docs/frontend/components/layout/transport/TransportIconButton.md
 */
import type { ReactNode, Ref } from "react";

import { AppIconButton } from "../../../ui/Button";

export type TransportTone = "neutral" | "accent" | "danger";
export type TransportFill = "ghost" | "soft" | "solid";

export interface TransportIconButtonProps {
    icon: ReactNode;
    /** 同时作为 `aria-label`（图标按钮没有可读文本）。 */
    tooltip: string;
    onClick?: (event: React.MouseEvent<HTMLButtonElement>) => void;
    onContextMenu?: (event: React.MouseEvent<HTMLButtonElement>) => void;
    disabled?: boolean;
    /** 切换态的"开"：强制实心并置 `aria-pressed`，不改变盒模型。 */
    active?: boolean;
    /** 语义色：`danger` 是录音这类破坏性/捕获动作的固定红。 */
    tone?: TransportTone;
    /** 填充家族。`active` 为真时强制实心。 */
    fill?: TransportFill;
    /** 键盘 Tab 顺序覆盖（传输栏整组默认不进 Tab 序）。 */
    tabIndex?: number;
    ref?: Ref<HTMLButtonElement>;
    "data-testid"?: string;
}

export function TransportIconButton({
    icon,
    tooltip,
    onClick,
    onContextMenu,
    disabled,
    active = false,
    tone = "neutral",
    fill = "ghost",
    tabIndex,
    ref,
    "data-testid": testId,
}: TransportIconButtonProps) {
    return (
        <AppIconButton
            ref={ref}
            icon={icon}
            tooltip={tooltip}
            onClick={onClick}
            onContextMenu={onContextMenu}
            disabled={disabled}
            active={active}
            // tone → AppIconButton 的语义维度：danger 是固定红，accent 走主题强调色。
            intent={tone === "danger" ? "danger" : "default"}
            emphasis={tone === "accent" ? "accent" : "neutral"}
            surface={fill}
            tabIndex={tabIndex}
            data-hs-transport-button=""
            data-hs-toolbar-control=""
            data-testid={testId}
        />
    );
}
