/**
 * Single source of the status bar's "rendering" chip reading.
 * Reads the standalone Redux/bus state or the plugin apply-state snapshot.
 * Design notes: docs/frontend/features/ara/useRenderStatus.md
 */
import { useSyncExternalStore } from "react";

import { useAppSelector } from "../../app/hooks";
import { isPluginMode } from "../../services/hostCapabilities";
import { appStatusProgressBus } from "../../utils/appStatusProgressBus";
import { usePluginApplySnapshot } from "./pluginApplyStore";
import { selectPlaybackRenderingActive } from "../session/selectors/transport";

export interface RenderStatus {
    /** 后台是否真的有一个渲染任务。 */
    active: boolean;
    /** 进度（0..1）；`null` = 没有可报告的进度。 */
    progress: number | null;
    /** 当前听到的是不是旧版本（只在插件模式有意义）。 */
    stale: boolean;
    /** 本实例是否运行在插件宿主里。 */
    pluginMode: boolean;
}

export function useRenderStatus(): RenderStatus {
    const pluginMode = isPluginMode();
    const plugin = usePluginApplySnapshot();
    const renderingActive = useAppSelector(selectPlaybackRenderingActive);
    const status = useSyncExternalStore(
        appStatusProgressBus.subscribe,
        appStatusProgressBus.getSnapshot,
        appStatusProgressBus.getSnapshot,
    );
    if (pluginMode) {
        const state = plugin.state;
        const active = state?.rendering_active === true;
        const raw = state?.render_progress;
        const progress =
            active && typeof raw === "number" && Number.isFinite(raw)
                ? Math.max(0, Math.min(1, raw))
                : null;
        return {
            active,
            progress,
            stale: state?.render_audible_stale === true,
            pluginMode: true,
        };
    }
    return {
        active: renderingActive,
        progress: status.renderingProgress,
        stale: false,
        pluginMode: false,
    };
}
