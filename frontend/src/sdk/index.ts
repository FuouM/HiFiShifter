/**
 * HiFiShifter extension API (`@hs/sdk`) — the ONLY public entry; `SDK_VERSION` is the contract version, exported types are contract.
 * Design notes: docs/frontend/sdk/index.md
 */

// ── 面板注册（扩展的核心入口）────────────────────────────────────────
// 【resetPanelRegistryForTests 不在此列】凡 `*ForTests` 都不进对外契约：
// 第三方没有"重置注册表"的合理用途，而一旦导出就成了必须永久保持行为的
// 公共表面（见上方"稳定性承诺"）。仓内测试直接从内部路径 import。
export {
    registerPanel,
    setPanelComponent,
    getPanel,
    listPanels,
    isPanelRegistered,
    getPanelRegistryVersion,
    subscribePanels,
    type DockPanelLifecycle,
    type DockPanelProps,
    type PanelDefinition,
} from "../features/dock/panelRegistry";

// ── 贡献点：往宿主 chrome 里加条目 ──────────────────────────────────
export {
    getContributionVersion,
    listCommands,
    listPanelTabMenuItems,
    listToolbarItems,
    registerCommand,
    registerPanelTabMenuItem,
    registerToolbarItem,
    subscribeContributions,
    usePanelTabMenuItems,
    useToolbarItems,
    type CommandContribution,
    type ContributionKind,
    type ContributionScope,
    type PanelTabMenuItemContribution,
    type ToolbarItemContribution,
} from "../features/dock/contributions";

// ── 停靠命令门面（菜单 / 快捷键 / 工具栏按钮共用的同一份行为）─────────
export {
    activeFormId,
    closeFormById,
    cycleFocus,
    deletePreset,
    detachFormToWindow,
    exportLayoutJson,
    getPanelProps,
    importLayoutJson,
    isPanelVisible,
    isRegistered,
    listPanelEntries,
    listPresetNames,
    maximizeActive,
    openPanelById,
    reclaimDetachedForm,
    resetLayout,
    savePreset,
    applyPreset,
    selectPanelVisible,
    setFormPropsById,
    setPanelProps,
    toggleFloatActive,
    togglePanelVisible,
    type DockPanelEntry,
    type GetState,
} from "../features/dock/dockApi";

// ── 布局类型 ────────────────────────────────────────────────────────
export type { DockForm, DockLayout, DockPlacement } from "../features/dock/dockTypes";

// ── UI 原语与组合壳（视觉契约）──────────────────────────────────────
export * from "../ui";

// ── 主题 ────────────────────────────────────────────────────────────
export { useAppTheme } from "../theme/AppThemeProvider";
export {
    QT_COLOR_TOKENS,
    QT_COLOR_TOKEN_LABELS,
    type AppearanceSettings,
    type CustomTheme,
    type QtColorToken,
} from "../theme/themeTypes";

// ── 本地化 ──────────────────────────────────────────────────────────
export { useI18n, translateOutsideReact } from "../i18n/I18nProvider";
// resetExtensionMessagesForTests 同上：测试辅助不进对外契约。
export { registerExtensionMessages, subscribeExtensionMessages } from "../i18n/extensionMessages";
export type { Locale } from "../i18n/messages";

// ── 错误上报（扩展崩溃也应进同一份日志）────────────────────────────
export { reportFrontendError } from "../services/frontendErrorLog";

// ── 平台工具 ────────────────────────────────────────────────────────
export { IS_LINUX, IS_MAC, IS_WINDOWS } from "../utils/platform";

/**
 * 扩展契约版本。
 *
 * 语义化版本，独立于应用版本。第三方可以据此判断自己依赖的表面是否兼容。
 */
export const SDK_VERSION = "0.1.0";
