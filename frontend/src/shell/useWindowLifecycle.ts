/**
 * Main-window lifecycle: the close guard (unsaved-changes prompt before the
 * native window closes), the confirmed close itself, the cross-window event
 * and timeline-viewport bridges, focus-surface tracking and browser guards.
 */
import { useCallback, useEffect, useRef } from "react";
import { useAppDispatch } from "../app/hooks";
import { store } from "../app/store";
import { runConfirmedExitClose } from "../confirmedExitClose";
import { installWindowEventBridge } from "../features/dock/windowEventBridge";
import { setActiveEditorWindow } from "../features/session/interactionSlice";
import { installFocusSurfaceTracking } from "../features/uiFocus/focusSurface";
import { useBrowserDefaultGuards } from "../hooks/useBrowserDefaultGuards";
import { coreApi } from "../services/api/core";
import { projectApi } from "../services/api/project";
import { loadStandaloneWindowApi } from "../services/hostWindow";
import { installTimelineViewportBridge } from "../utils/timelineViewportBridge";
import { createWindowCloseGuard } from "../windowCloseGuard";
import { selectProject } from "../features/session/selectors/document";

export interface WindowLifecycleOptions {
    /** Shows the unsaved-changes dialog; `action` runs once the user chose. */
    promptUnsavedAction: (mode: "switch" | "exit", action: () => Promise<void>) => void;
}

export interface WindowLifecycle {
    /** Closes the window now, bypassing the close guard once. */
    closeWindowNow: () => Promise<void>;
}

export function useWindowLifecycle({
    promptUnsavedAction,
}: WindowLifecycleOptions): WindowLifecycle {
    const dispatch = useAppDispatch();
    const allowWindowCloseRef = useRef(false);

    const closeWindowNow = useCallback(async () => {
        try {
            await runConfirmedExitClose({
                markAllowClose: () => {
                    allowWindowCloseRef.current = true;
                },
                destroyWindow: async () => {
                    const mod = await loadStandaloneWindowApi();
                    const currentWindow = mod.getCurrentWindow();
                    await currentWindow.destroy();
                },
                closeWindow: async () => {
                    await coreApi.closeWindow();
                },
            });
        } catch (error) {
            allowWindowCloseRef.current = false;
            throw error;
        }
    }, []);

    useEffect(() => {
        let disposed = false;
        let unlisten: null | (() => void) = null;

        async function setup() {
            try {
                const mod = await loadStandaloneWindowApi();
                if (disposed) return;
                const currentWindow = mod.getCurrentWindow();
                unlisten = await currentWindow.onCloseRequested(
                    createWindowCloseGuard({
                        isDisposed: () => disposed,
                        consumeAllowClose: () => {
                            const allowed = allowWindowCloseRef.current;
                            allowWindowCloseRef.current = false;
                            return allowed;
                        },
                        isProjectDirty: () => selectProject(store.getState()).dirty,
                        getProjectMeta: projectApi.getProjectMeta,
                        promptSave: () => promptUnsavedAction("exit", closeWindowNow),
                        closeWindow: closeWindowNow,
                    }),
                );
                if (disposed) {
                    unlisten();
                    unlisten = null;
                }
            } catch {
                // 非 Tauri 环境：忽略窗口关闭事件监听失败
            }
        }

        void setup();
        return () => {
            disposed = true;
            if (unlisten) unlisten();
        };
    }, [closeWindowNow, promptUnsavedAction]);

    // 浏览器默认行为守卫（Ctrl+F/P/G、页面缩放、右键菜单、文本选取、中键、
    // 触控板捏合）：抽到 useBrowserDefaultGuards，主窗口与独立窗口共用同一套
    //（独立窗口此前完全没有这层守卫 —— 见该 hook 的头注释）。
    useBrowserDefaultGuards();

    useEffect(() => installWindowEventBridge(), []);
    useEffect(() => installTimelineViewportBridge(), []);
    // 活动编辑表面跟踪：document 捕获阶段解析 pointerdown / focusin 落点，
    // 为编辑快捷键（复制/剪切/粘贴等）的归属裁决提供单一事实源 —— 捕获
    // 阶段位于传播链最前端，子元素的 preventDefault / stopPropagation 均
    // 无法逃过解析（时间轴正是靠 preventDefault 自管焦点的）。
    useEffect(
        () =>
            installFocusSurfaceTracking(() => {
                dispatch(setActiveEditorWindow("main"));
            }),
        [dispatch],
    );

    return { closeWindowNow };
}
