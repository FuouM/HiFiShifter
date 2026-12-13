/**
 * Dock layout persistence for the main window: loads and hydrates the saved
 * layout once at startup, then writes layout changes back (debounced, only
 * after hydration and never while a panel is maximized).
 */
import { useEffect } from "react";
import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { store } from "../../app/store";
import { hydrateDock } from "./dockSlice";
import { finalizeDockHydration, loadDockSettings, persistDockSettings } from "./dockThunks";

export function useDockPersistence(): void {
    const dispatch = useAppDispatch();
    const dockLayout = useAppSelector((state) => state.dock.layout);
    const dockSettings = useAppSelector((state) => state.dock.settings);
    const dockHydrated = useAppSelector((state) => state.dock.hydrated);
    const dockMaximized = useAppSelector((state) => Boolean(state.dock.maximized));

    useEffect(() => {
        // 【必须显式 hydrate】thunk 只负责取回磁盘内容，把结果写进切片是这里的
        // 责任。漏掉这一步的后果不是"界面不好看"，而是**布局永远不落盘**：
        // `hydrated` 闸门始终为 false，持久化副作用永不触发（曾实际发生）。
        void dispatch(loadDockSettings())
            .unwrap()
            .then((payload) => {
                if (
                    import.meta.env.DEV &&
                    new URLSearchParams(window.location.search).has("mock")
                ) {
                    // mock 的设置对象没有 Disk 上的 dock 布局；但必须走真实的
                    // hydrate 路径，让 Dock 的默认工作区立刻可交互。
                    dispatch(hydrateDock({ settings: null, layout: null, mode: "standalone" }));
                    finalizeDockHydration(dispatch, store.getState);
                    return;
                }
                dispatch(hydrateDock(payload));
                // 归一化与面板注册都已完成，此时才能安全处理"套用启动预设"与
                // "把浮窗收回停靠位"这两件事（见 `finalizeDockHydration`）。
                finalizeDockHydration(dispatch, store.getState);
            })
            .catch(() => {
                // 读不到设置时保持出厂布局；`hydrated` 仍为 false，因此不会把
                // 默认布局写回去覆盖磁盘内容。纯浏览器 mock 没有可恢复的磁盘布局，
                // 必须显式 hydrate 一次出厂布局，否则 Dock 的工作区与参数编辑器
                // 根本不会挂载 —— 表现为“界面看得见、下方全空、点击无反应”。
                if (
                    import.meta.env.DEV &&
                    new URLSearchParams(window.location.search).has("mock")
                ) {
                    dispatch(hydrateDock({ settings: null, layout: null, mode: "standalone" }));
                    finalizeDockHydration(dispatch, store.getState);
                }
            });
    }, [dispatch]);

    // ── 布局持久化 ──────────────────────────────────────────────────
    //
    // 去抖后写回：拖分隔条/移浮窗会在松手瞬间各触发一次布局变化，而后端
    // `save_ui_settings` 是"读-改-写整个配置文件 + 原子替换 + 备份"（约 8 次
    // 文件操作），不宜按次调用。
    //
    // 【闸门】必须等 `hydrated` 为真：切片初始状态是出厂布局，若在读到磁盘
    // 内容之前就写回，用户的布局会被默认值覆盖 —— 也就是"打开应用发现界面
    // 被重置"这类最恼人的故障。
    //
    // 【最大化时也必须跳过】最大化把 `state.layout` 的某个根临时换成单组树，
    // 而 `maximized` 本身刻意不持久化（重启后回到用户排好的布局）。若此刻仍
    // 落盘，写下的就是那棵临时树；用户没还原就退出，原排布被永久覆盖且无从
    // 恢复。`dockMaximized` 进入依赖：还原时它变回 false，effect 重新运行，
    // 恢复后的真实布局随即被保存，去抖不会永久失效。
    useEffect(() => {
        if (!dockHydrated || dockMaximized) return;
        const timer = window.setTimeout(() => {
            void dispatch(persistDockSettings());
        }, dockSettings.saveDebounceMs);
        return () => window.clearTimeout(timer);
    }, [dockLayout, dockSettings, dockHydrated, dockMaximized, dispatch]);
}
