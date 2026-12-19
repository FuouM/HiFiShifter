/**
 * Everything a menu builder needs: translations, the session subset, the
 * shortcut column, the command runner, and the menu bar's own openers.
 * Builders are plain functions of this object and return `AppMenuItemSpec[]`.
 */
import type { AppDispatch } from "../../../app/store";
import type { ActionId } from "../../../features/keybindings/types";
import type { MessageKey } from "../../../i18n/messages";
import type { MenuBarSession } from "./menuModel";

/** Menu-bar-owned dialogs a menu item can open. */
export type MenuBarDialogId =
    | "keybindings"
    | "timeDisplaySettings"
    | "snapSettings"
    | "paramBlockSettings"
    | "splitTransitionSettings"
    | "exportAudio"
    | "autoBackup"
    | "recording"
    | "benchmark"
    | "about"
    | "renderCache"
    | "waveformCacheConfirm"
    | "channelImport"
    | "penInput"
    | "vibrato"
    | "mcp";

export interface MenuBuildContext {
    t: (key: MessageKey) => string;
    tf: (key: string) => string;
    s: MenuBarSession;
    dispatch: AppDispatch;
    /** Shortcut column text for an action (all bindings, `;`-joined). */
    shortcut: (actionId: ActionId) => string;
    /** Runs a command of the app command table (same path as its shortcut). */
    runCommand: (actionId: ActionId) => void;
    openDialog: (dialog: MenuBarDialogId) => void;
    /** Edit op routed like the keyboard (see `dispatchEditOp` in MenuBar). */
    dispatchEditOp: (op: string, data?: Record<string, unknown>) => void;
}
