/**
 * Toolbar group: file browser and notebook panel toggles.
 */
import { Pencil1Icon } from "@radix-ui/react-icons";
import { AppToolbarGroup } from "../../../../ui/Toolbar";
import { AppIconButton } from "../../../../ui";
import { togglePanelVisible } from "../../../../features/dock/dockApi";
import { PANEL_FILE_BROWSER, PANEL_NOTEBOOK } from "../../../dock/registerBuiltinPanels";
import { store } from "../../../../app/store";
import type { ToolbarStripModel } from "../useToolbarStripModel";

export function PanelTogglesGroup({ model }: { model: ToolbarStripModel }) {
    const { dispatch, fileBrowserVisible, notebookVisible, t, tf } = model;
    return (
        <AppToolbarGroup>
            <AppIconButton
                data-toolbar-control="fileBrowser"
                active={fileBrowserVisible}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={tf("fb_title")}
                onClick={() => togglePanelVisible(dispatch, store.getState, PANEL_FILE_BROWSER)}
                icon={
                    <svg
                        width="15"
                        height="15"
                        viewBox="0 0 15 15"
                        fill="none"
                        xmlns="http://www.w3.org/2000/svg"
                    >
                        <path
                            d="M2 3.5C2 3.22386 2.22386 3 2.5 3H5.29289L6.64645 4.35355C6.74021 4.44732 6.86739 4.5 7 4.5H12.5C12.7761 4.5 13 4.72386 13 5V11.5C13 11.7761 12.7761 12 12.5 12H2.5C2.22386 12 2 11.7761 2 11.5V3.5Z"
                            fill="currentColor"
                        />
                    </svg>
                }
            />
            <AppIconButton
                data-toolbar-control="notebook"
                active={notebookVisible}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={t("common_notebook")}
                onClick={() => togglePanelVisible(dispatch, store.getState, PANEL_NOTEBOOK)}
                icon={<Pencil1Icon />}
            />
        </AppToolbarGroup>
    );
}
