/**
 * Single source of the status bar's "rendering" chip reading.
 * Reads the standalone Redux/bus state or the plugin apply-state snapshot.
 * Design notes: docs/frontend/features/ara/useRenderStatus.md
 */
import { useSyncExternalStore } from "react";

import { useAppSelector } from "../../app/hooks";
import { isPluginMode } from "../../services/hostCapabilities";
import { useDelayedFlag } from "../../ui/useDelayedFlag";
import { appStatusProgressBus } from "../../utils/appStatusProgressBus";
import { usePluginApplySnapshot } from "./pluginApplyStore";
import { selectPlaybackRenderingActive } from "../session/selectors/transport";

/** 状态片亮起前必须持续为真的时长（> 一次 250 ms 轮询，于是单拍采样点不亮）。 */
export const RENDER_CHIP_SHOW_DELAY_MS = 300;
/** 熄灭前的保持时长：避免"亮一下立刻灭"被读成闪烁。 */
export const RENDER_CHIP_HIDE_DELAY_MS = 400;

export interface RenderStatus {
    /** 后台是否真的有一个**看得见**的渲染任务（见 `RENDER_CHIP_SHOW_DELAY_MS`）。 */
    active: boolean;
    /** 进度（0..1）；`null` = 没有可报告的进度。 */
    progress: number | null;
    /** 当前听到的是不是旧版本（只在插件模式有意义）。 */
    stale: boolean;
    /** 本实例是否运行在插件宿主里。 */
    pluginMode: boolean;
}

function clampProgress(raw: unknown): number | null {
    return typeof raw === "number" && Number.isFinite(raw) ? Math.max(0, Math.min(1, raw)) : null;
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
    const pluginState = plugin.state;
    const rawActive = pluginMode ? pluginState?.rendering_active === true : renderingActive;
    // 【必须在分支之外调用】hook 的调用顺序不能随形态变化（React 的硬约束）。
    const active = useDelayedFlag(rawActive, RENDER_CHIP_SHOW_DELAY_MS, RENDER_CHIP_HIDE_DELAY_MS);
    // 【进度只在片真的亮着时报】否则"熄灭之后还挂着 42%"会变成一个没人清的读数。
    const rawProgress = pluginMode ? pluginState?.render_progress : status.renderingProgress;
    const progress = active ? clampProgress(rawProgress) : null;
    return {
        active,
        progress,
        stale: pluginMode && pluginState?.render_audible_stale === true,
        pluginMode,
    };
}
