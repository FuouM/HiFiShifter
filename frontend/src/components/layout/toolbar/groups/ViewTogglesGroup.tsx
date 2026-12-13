/**
 * Toolbar group: playhead zoom and auto-scroll.
 */
import { AutoScrollButton } from "../../AutoScrollButton";
import { AppToolbarGroup } from "../../../../ui/Toolbar";
import { AppIconButton } from "../../../../ui";
import { persistUiSettings } from "../../../../features/session/thunks/runtimeThunks";
import {
    togglePlayheadZoom,
    toggleAutoScroll,
    setAutoScrollMode,
} from "../../../../features/session/slices/timelinePrefsSlice";
import type { ToolbarStripModel } from "../useToolbarStripModel";

export function ViewTogglesGroup({ model }: { model: ToolbarStripModel }) {
    const { dispatch, s, tf } = model;
    return (
        <AppToolbarGroup>
            {/* Playhead Zoom */}
            <AppIconButton
                data-toolbar-control="playheadZoom"
                active={s.playheadZoomEnabled}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={tf("playhead_zoom")}
                tabIndex={-1}
                onClick={() => {
                    dispatch(togglePlayheadZoom());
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
                        <path d="M7.5 2V13" stroke="currentColor" strokeWidth="1.2" />
                        <path d="M6 3.5L7.5 2L9 3.5" stroke="currentColor" strokeWidth="1" />
                        <path d="M5.5 5.5L4 7.5L5.5 9.5" stroke="currentColor" strokeWidth="1.2" />
                        <path d="M9.5 5.5L11 7.5L9.5 9.5" stroke="currentColor" strokeWidth="1.2" />
                        <path d="M3 12H12" stroke="currentColor" strokeWidth="0.8" opacity="0.5" />
                    </svg>
                }
            />

            {/* 自动滚屏：左键开关，右键选择模式（滚动式 / 翻页式） */}
            <AutoScrollButton
                enabled={s.autoScrollEnabled}
                mode={s.autoScrollMode}
                onToggle={() => {
                    dispatch(toggleAutoScroll());
                    void dispatch(persistUiSettings());
                }}
                onSelectMode={(mode) => {
                    dispatch(setAutoScrollMode(mode));
                    // 选模式 = 立即生效：模式是"要怎么滚"的声明，只有滚着才有意义。
                    // 用当前渲染里的 s.autoScrollEnabled 判定即可 —— 本回调由
                    // 这一次点击同步触发，不存在跨帧的陈旧读。
                    if (!s.autoScrollEnabled) dispatch(toggleAutoScroll());
                    void dispatch(persistUiSettings());
                }}
            />
        </AppToolbarGroup>
    );
}
