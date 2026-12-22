import { configureStore } from "@reduxjs/toolkit";
import { appReducer } from "./rootReducer";
import { keybindingsPersistenceMiddleware } from "../features/keybindings/keybindingsSlice";
import { setLoudnessFetchHeld } from "../features/session/interactionSlice";
import {
    installLoudnessFetchGateDispatcher,
    syncLoudnessFetchGate,
} from "../features/session/loudnessFetchGate";
import {
    BRIDGE_SNAPSHOT_ACTION,
    createStoreBridgeMiddleware,
    installBridge,
    isSatelliteWindow,
} from "../features/dock/detachBridge";

export type RootState = ReturnType<typeof appReducer>;

/**
 * 创建应用 store。
 *
 * 【为什么是工厂】独立窗口需要**自己的** store 实例（另一个 JS 上下文），但 reducer
 * 与中间件必须与主窗口完全一致 —— 两边跑同一套 reducer，动作复制才能保证状态收敛。
 */
export function createAppStore() {
    const satellite = isSatelliteWindow();
    const store = configureStore({
        reducer: appReducer,
        middleware: (getDefaultMiddleware) =>
            getDefaultMiddleware({
                // 工程会话各切片（document / selection / transport / editPipeline /
                // jobs / presets / 编辑器偏好）包含 Tauri 后端返回的大体积纯数据 payload
                // （波形数组、参数曲线），序列化检查只在 dev 下运行，但整切片逐字段深检在
                // 高频播放轮询下开销可观，故按路径豁免。新增非序列化字段前请三思。
                serializableCheck: {
                    ignoredPaths: [
                        "document",
                        "editPipeline",
                        "jobs",
                        "presets",
                        "timelinePrefs",
                        "paramEditorPrefs",
                        "appPrefs",
                        "selection",
                        "transport",
                        "fileBrowser.fileBrowserView",
                        "fileBrowser.fileBrowserFavorites",
                        "fileBrowser.folderImportOptions",
                        // 目录列表与搜索结果：一次列出两万个文件时，这两个数组
                        // 本身就是两万个对象。dev 下两条检查中间件**每个 action**
                        // 都要深走一遍状态 —— 播放时每秒几十个 action，于是一次
                        // "打开一个大目录"就让整个应用卡住（不只是面板）。
                        // 数据来自后端 IPC 的 JSON，天生可序列化，豁免不损失什么。
                        "fileBrowser.entries",
                        "fileBrowser.searchResults",
                        // 手势快照含一次全量 clip 源几何投影；拖拽期间高频 action
                        // 不应每次深走它。数据来自纯 JSON 投影，序列化安全。
                        "interaction",
                    ],
                    ignoredActions: [BRIDGE_SNAPSHOT_ACTION],
                },
                // 同一组路径也要豁免不可变性检查：它同样是 dev 下的**每 action 深走**。
                immutableCheck: {
                    ignoredPaths: [
                        "document",
                        "editPipeline",
                        "jobs",
                        "presets",
                        "timelinePrefs",
                        "paramEditorPrefs",
                        "appPrefs",
                        "selection",
                        "transport",
                        "fileBrowser.fileBrowserView",
                        "fileBrowser.fileBrowserFavorites",
                        "fileBrowser.folderImportOptions",
                        "interaction",
                        "fileBrowser.entries",
                        "fileBrowser.searchResults",
                    ],
                },
            })
                .prepend(keybindingsPersistenceMiddleware.middleware)
                .concat(createStoreBridgeMiddleware(satellite ? "satellite" : "main")),
    });

    // 闸门 facade 与 interaction.loudnessFetchHeld 的唯一同步点。
    // 必须放在 installBridge 之前：快照应用后订阅器会立即把卫星窗口的缓存对齐。
    const unsubscribeLoudnessGate = store.subscribe(() => {
        syncLoudnessFetchGate(store.getState().interaction.loudnessFetchHeld);
    });
    syncLoudnessFetchGate(store.getState().interaction.loudnessFetchHeld);
    installLoudnessFetchGateDispatcher((held) => {
        store.dispatch(setLoudnessFetchHeld(held));
    });

    // 接线跨窗口状态桥。主窗口应答快照请求，卫星窗口请求并应用快照。
    const teardownBridge = installBridge({
        role: satellite ? "satellite" : "main",
        getState: () => store.getState(),
        dispatch: (action) => store.dispatch(action as never),
        onSnapshot: (state) => {
            // 【必须标记 hsRemote】否则这个动作会经桥中间件被广播回主窗口，而主窗口
            // 的根 reducer 会用它整体覆盖状态 —— 一次 detach 就把主窗口回滚到卫星
            // 请求快照那一刻（播放进度、布局等全部丢失）。
            store.dispatch({
                type: BRIDGE_SNAPSHOT_ACTION,
                payload: state,
                meta: { hsRemote: true },
            } as never);
        },
    });

    return {
        store,
        teardown: () => {
            unsubscribeLoudnessGate();
            installLoudnessFetchGateDispatcher(null);
            teardownBridge();
        },
    };
}

/** 主窗口的全局 store（各模块直接 import 它，因此必须保持单例）。 */
export const store = createAppStore().store;

export type AppDispatch = typeof store.dispatch;
