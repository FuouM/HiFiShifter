/**
 * React context that hands the app's single action dispatcher (built by
 * `useAppCommands` in `App`) to menu surfaces, so a menu item runs exactly the
 * same command as its keyboard shortcut. Menus dispatch synthetically: no
 * hold-repeat is ever armed for them.
 */
import { createContext, useCallback, useContext } from "react";
import { SYNTHETIC_DISPATCH } from "../keybindings/dispatchContext";
import type { ActionId } from "../keybindings/types";
import type { KeybindingActionDispatcher } from "./useAppCommands";

/** Synthetic stroke for menu-triggered actions (no key was pressed). */
const MENU_ACTION_STROKE = {
    code: "__menu__",
    ctrl: false,
    shift: false,
    alt: false,
    meta: false,
};

/** Provided by `App` with the dispatcher from `useAppCommands`. */
export const AppCommandRunnerContext = createContext<KeybindingActionDispatcher | null>(null);

/** Returns `run(actionId)`: runs the command as a menu (synthetic) dispatch. */
export function useRunAppCommand(): (actionId: ActionId) => void {
    const dispatcher = useContext(AppCommandRunnerContext);
    if (!dispatcher) {
        throw new Error("useRunAppCommand must be used within AppCommandRunnerContext.Provider");
    }
    return useCallback(
        (actionId: ActionId) => {
            dispatcher(actionId, MENU_ACTION_STROKE, null, SYNTHETIC_DISPATCH);
        },
        [dispatcher],
    );
}
