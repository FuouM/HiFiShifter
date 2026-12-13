/**
 * Toolbar group: follow playhead and click-to-select-track toggles.
 */
import { AppToolbarGroup } from "../../../../ui/Toolbar";
import { AppIconButton } from "../../../../ui";
import { persistUiSettings } from "../../../../features/session/thunks/runtimeThunks";
import {
    toggleParamEditorSeekPlayhead,
    toggleParamEditorTimelineClickSelectTrack,
} from "../../../../features/session/slices/paramEditorPrefsSlice";
import type { ToolbarStripModel } from "../useToolbarStripModel";

export function SelectionTogglesGroup({ model }: { model: ToolbarStripModel }) {
    const { dispatch, s, tf } = model;
    return (
        <AppToolbarGroup>
            <AppIconButton
                data-toolbar-control="followPlayhead"
                active={s.paramEditorSeekPlayheadEnabled}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={tf("param_editor_seek_playhead")}
                tabIndex={-1}
                onClick={() => {
                    dispatch(toggleParamEditorSeekPlayhead());
                    void dispatch(persistUiSettings());
                }}
                icon={
                    <svg
                        width="15"
                        height="15"
                        viewBox="0 0 15 15"
                        fill="none"
                        xmlns="http://www.w3.org/2000/svg"
                    >
                        <path d="M2 2.5H13" stroke="currentColor" strokeWidth="0.8" opacity="0.5" />
                        <path
                            d="M2 12.5H13"
                            stroke="currentColor"
                            strokeWidth="0.8"
                            opacity="0.5"
                        />
                        <path d="M7.5 3.5V11.5" stroke="currentColor" strokeWidth="1.2" />
                        <path d="M6 4.5L7.5 3L9 4.5" stroke="currentColor" strokeWidth="1" />
                        <path
                            d="M7.8 8.2C8.9 8.2 9.8 9.1 9.8 10.2C9.8 11.3 8.9 12.2 7.8 12.2C6.9 12.2 6.2 11.6 6 10.8H7.8V8.2Z"
                            fill="currentColor"
                        />
                    </svg>
                }
            />

            {/* Allow timeline clicks to switch the parameter editor track */}
            <AppIconButton
                data-toolbar-control="clickSelectTrack"
                active={s.paramEditorTimelineClickSelectTrackEnabled}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={tf("param_editor_timeline_click_select_track")}
                tabIndex={-1}
                onClick={() => {
                    dispatch(toggleParamEditorTimelineClickSelectTrack());
                    void dispatch(persistUiSettings());
                }}
                icon={
                    <svg
                        width="15"
                        height="15"
                        viewBox="0 0 15 15"
                        fill="none"
                        xmlns="http://www.w3.org/2000/svg"
                    >
                        <defs>
                            <marker
                                id="hs-track-switch-arrow"
                                viewBox="0 0 6 6"
                                refX="3"
                                refY="3"
                                markerWidth="5"
                                markerHeight="5"
                                orient="auto-start-reverse"
                            >
                                <path d="M0,0 L6,3 L0,6 Z" fill="currentColor" />
                            </marker>
                        </defs>
                        <rect
                            x="1.5"
                            y="2"
                            width="8"
                            height="3"
                            rx="1"
                            stroke="currentColor"
                            strokeWidth="1"
                        />
                        <rect
                            x="5.5"
                            y="10"
                            width="8"
                            height="3"
                            rx="1"
                            stroke="currentColor"
                            strokeWidth="1"
                        />
                        <line
                            x1="9.5"
                            y1="4.5"
                            x2="5.5"
                            y2="10.5"
                            stroke="currentColor"
                            strokeWidth="1"
                            markerStart="url(#hs-track-switch-arrow)"
                            markerEnd="url(#hs-track-switch-arrow)"
                        />
                    </svg>
                }
            />
        </AppToolbarGroup>
    );
}
