/**
 * Shell of the parameter-editor toolbar's tool-family button (select family and draw family share it).
 * Left click runs the family default action; right click is opened by the caller.
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/ToolFamilyButton.md
 */
import type { MouseEvent as ReactMouseEvent, ReactNode } from "react";
import { AppIconButton } from "../../../../ui";

export interface ToolFamilyButtonProps {
    readonly active: boolean;
    readonly tooltip: string;
    readonly icon: ReactNode;
    readonly onClick: () => void;
    readonly onContextMenu: (event: ReactMouseEvent<HTMLElement>) => void;
}

export function ToolFamilyButton({
    active,
    tooltip,
    icon,
    onClick,
    onContextMenu,
}: ToolFamilyButtonProps) {
    return (
        <AppIconButton
            active={active}
            emphasis="accent"
            tooltip={tooltip}
            tabIndex={-1}
            onClick={onClick}
            onContextMenu={onContextMenu}
            menuCaret
            icon={icon}
        />
    );
}
