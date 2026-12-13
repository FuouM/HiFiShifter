/**
 * Toolbar group: undo / redo; right-click opens the history panel.
 */
import { TransportIconButton } from "../../transport/TransportIconButton";
import { AppToolbarGroup } from "../../../../ui/Toolbar";
import { undoRemote, redoRemote } from "../../../../features/session/thunks/projectThunks";
import { formatKeybindingList } from "../../../../features/keybindings/keybindingsSlice";
import { UndoIcon } from "./toolbarIcons";
import { RedoIcon } from "./toolbarIcons";
import type { ToolbarStripModel } from "../useToolbarStripModel";

export function UndoRedoGroup({ model }: { model: ToolbarStripModel }) {
    const { dispatch, s, t, undoButtonRef, openHistoryPanel, undoShortcutKb, redoShortcutKb } =
        model;
    return (
        <AppToolbarGroup>
            <TransportIconButton
                ref={undoButtonRef}
                fill="ghost"
                icon={<UndoIcon />}
                tooltip={`${t("menu_undo")} (${formatKeybindingList(undoShortcutKb, "")})`}
                disabled={s.historyUndoDepth <= 0}
                tabIndex={-1}
                onClick={() => {
                    void dispatch(undoRemote());
                }}
                onContextMenu={(event) => {
                    event.preventDefault();
                    openHistoryPanel();
                }}
            />
            <TransportIconButton
                fill="ghost"
                icon={<RedoIcon />}
                tooltip={`${t("menu_redo")} (${formatKeybindingList(redoShortcutKb, "")})`}
                disabled={s.historyRedoDepth <= 0}
                tabIndex={-1}
                onClick={() => {
                    void dispatch(redoRemote());
                }}
                onContextMenu={(event) => {
                    event.preventDefault();
                    openHistoryPanel();
                }}
            />
        </AppToolbarGroup>
    );
}
