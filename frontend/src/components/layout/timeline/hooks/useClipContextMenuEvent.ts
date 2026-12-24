/**
 * Keyboard-opened clip context menu (Shift+F10 / ContextMenu key from the semantic timeline,
 * `hifi:openClipContextMenu`). It reuses the exact same menu state as a right-click.
 */
import { useEffect } from "react";

export function useClipContextMenuEvent(
    openMenu: (menu: { x: number; y: number; clipId: string }) => void,
): void {
    useEffect(() => {
        const onOpen = (event: Event) => {
            const detail = (event as CustomEvent<{ clipId?: string }>).detail;
            if (!detail?.clipId) return;
            openMenu({
                x: Math.round(window.innerWidth / 2),
                y: Math.round(window.innerHeight / 3),
                clipId: detail.clipId,
            });
        };
        window.addEventListener("hifi:openClipContextMenu", onOpen);
        return () => window.removeEventListener("hifi:openClipContextMenu", onOpen);
    }, [openMenu]);
}
