/**
 * Open flags of the dialogs the menu bar hosts (each independent, all closed
 * initially), plus `{ open, onOpenChange }` props per dialog.
 */
import { useCallback, useState } from "react";
import type { MenuBarDialogId } from "./menuContext";

export interface MenuBarDialogState {
    isOpen: (dialog: MenuBarDialogId) => boolean;
    setOpen: (dialog: MenuBarDialogId, open: boolean) => void;
    /** `{ open, onOpenChange }` for one dialog. */
    dialogProps: (dialog: MenuBarDialogId) => {
        open: boolean;
        onOpenChange: (open: boolean) => void;
    };
}

/** Open flags of the menu-bar dialogs (each independent, all closed initially). */
export function useMenuBarDialogState(): MenuBarDialogState {
    const [open, setOpenMap] = useState<Partial<Record<MenuBarDialogId, boolean>>>({});
    const setOpen = useCallback((dialog: MenuBarDialogId, value: boolean) => {
        setOpenMap((current) => ({ ...current, [dialog]: value }));
    }, []);
    const isOpen = (dialog: MenuBarDialogId) => open[dialog] ?? false;
    return {
        isOpen,
        setOpen,
        dialogProps: (dialog) => ({
            open: isOpen(dialog),
            onOpenChange: (value: boolean) => setOpen(dialog, value),
        }),
    };
}
