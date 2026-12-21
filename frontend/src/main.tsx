/**
 * Entry: hydrate user preferences first, then dynamically load and mount the app (`./mount`).
 * Design notes: docs/frontend/main.md
 */

import { installGlobalErrorReporting, installFrontendLogPolicy } from "./services/frontendErrorLog";
import { installMainThreadWatchdog } from "./services/mainThreadWatchdog";
import { hydrateUiStorage, installUiStorageFlushHooks } from "./services/uiStorage";
import { invoke } from "./services/invoke";
import { hydrateSurfaceProfile } from "./services/surfaceProfileStore";

// 日志策略先就位：Off 档下连错误监听器都不许跨 IPC 上报。
void installFrontendLogPolicy();
// 全局兜底：未捕获异常 / 未处理的 Promise rejection 回传到后端统一日志。
installGlobalErrorReporting();

// ── 主线程看门狗 ──────────────────────────────────────────────────────────
//
// 【为什么必须在这里】这套机制（跨线程判定 + IndexedDB 日志本 + 慢阶段上报）
// 此前**只被它自己的单测调用过** —— 代码、门禁、测试全都在，入口没接。于是现场
// 一条 `ui.hang.forensic` 都没有、一条 `ui.stage.slow` 都没有，而"日志里什么都
// 没有"正是这一轮反复踩的坑。装在这里之后，从偏好灌入到应用挂载的整段时间都在
// 监控范围内；开机取证（上一次进程若被强杀，记录还躺在 IndexedDB 里）也随之生效。
installMainThreadWatchdog();

// dev-only 后端替身：URL 带 `?mock=1` 时在灌数据之前安装假后端，使前端可在纯浏览器
// 里独立运行（本工程默认依赖 Tauri / 插件后端）。生产构建不打包该模块。
if (import.meta.env.DEV && new URLSearchParams(window.location.search).has("mock")) {
    const { installMockBackend } = await import("./dev/mockBackend");
    installMockBackend();
}

// dev-only: `?tsbackend=1` routes every command to the TypeScript port of the backend
// (`src/tsBackend`) over an in-memory file system, so the port can be tried in a browser.
if (import.meta.env.DEV && new URLSearchParams(window.location.search).has("tsbackend")) {
    const { installDevTsBackend, wantsTsBackend } = await import("./dev/tsBackendSwitch");
    if (wantsTsBackend(window.location.search)) installDevTsBackend();
}

// 写入是去抖的：关窗前的最后一次变更必须在 `pagehide` 补交。
installUiStorageFlushHooks();

// 偏好就位（后端不可用时静默降级为本地缓存），此后加载的应用模块才能读到正确的值。
await hydrateUiStorage();

// ── 形态剖面就位 ──────────────────────────────────────────────────────────
//
// 【为什么必须在这里、而不是在 mount 里】形态决定的是一批**模块加载期**就要定型的
// 东西：停靠布局的出厂值（`dockSlice` 的初始 state）、控件密度默认值、输入剖面。
// 那些读取点在模块求值时就跑完了，晚一步灌入就等于没灌 —— 用户会看到"移动端以
// 桌面布局起手"，而重启一次又好了（因为第二次读到了缓存），是最难复现的一类。
//
// 与 `hydrateUiStorage` 同一时机、同一理由。失败时静默回落桌面剖面（浏览器预览）。
await hydrateSurfaceProfile(() => invoke("get_surface_profile"));

const { mountApp } = await import("./mount");
await mountApp();
