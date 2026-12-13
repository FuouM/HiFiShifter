/**
 * Shortcut label for the right side of menu items: the only way in the app to get it.
 * Unbound (`__none__`) returns `undefined`; several bindings are all shown, joined with `;`.
 * Design notes: docs/frontend/ui/useMenuShortcut.md
 */
import { useAppSelector } from "../app/hooks";
import { formatKeybindingList, selectKeybindings } from "../features/keybindings/keybindingsSlice";
import type { ActionId } from "../features/keybindings/types";

/**
 * 取某动作当前生效的快捷键文本。
 *
 * 走 `useAppSelector`，因此用户在「快捷键设置」里改绑后，所有菜单下次打开即是新值。
 *
 * @param actionId 动作 id。
 * @returns 展示用文本（多绑定以 `;` 连接）；未绑定时为 `undefined`。
 */
export function useMenuShortcut(actionId: ActionId): string | undefined {
    const bindings = useAppSelector((state) => selectKeybindings(state, actionId));
    return formatKeybindingList(bindings, "") || undefined;
}
