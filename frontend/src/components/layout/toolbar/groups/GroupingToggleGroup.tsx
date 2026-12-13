/**
 * Last toolbar group (no trailing divider): ignore track grouping toggle.
 */
import { AppToolbarGroup } from "../../../../ui/Toolbar";
import { AppIconButton } from "../../../../ui";
import { persistUiSettings } from "../../../../features/session/thunks/runtimeThunks";
import { toggleIgnoreGrouping } from "../../../../features/session/slices/timelinePrefsSlice";
import type { ToolbarStripModel } from "../useToolbarStripModel";

export function GroupingToggleGroup({ model }: { model: ToolbarStripModel }) {
    const { dispatch, s, tf } = model;
    return (
        <AppToolbarGroup divider={false}>
            {/* Ignore Grouping (broken chain) */}
            <AppIconButton
                data-toolbar-control="ignoreGrouping"
                active={s.ignoreGrouping}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={tf("ignore_grouping")}
                tabIndex={-1}
                onClick={() => {
                    dispatch(toggleIgnoreGrouping());
                    void dispatch(persistUiSettings());
                }}
                icon={
                    <svg
                        width="15"
                        height="15"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                    >
                        <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" />
                        <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" />
                        <line
                            x1="2"
                            y1="2"
                            x2="22"
                            y2="22"
                            stroke="currentColor"
                            strokeWidth="2.5"
                            opacity="0.7"
                        />
                    </svg>
                }
            />
        </AppToolbarGroup>
    );
}
