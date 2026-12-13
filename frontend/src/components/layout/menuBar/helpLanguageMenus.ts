/**
 * "Help" menu and the language menu at the right end of the menu bar.
 */
import type { Locale } from "../../../i18n/messages";
import type { AppMenuItemSpec } from "../../../ui";
import type { LogVerbosityMenu } from "../useLogVerbosityMenu";
import type { MenuBuildContext } from "./menuContext";

export interface HelpMenuInputs {
    logVerbosity: LogVerbosityMenu;
    onOpenLogFolder: () => Promise<void>;
    onExportDiagnostics: () => void;
    diagnosticsExporting: boolean;
}

export function buildHelpMenu(ctx: MenuBuildContext, inputs: HelpMenuInputs): AppMenuItemSpec[] {
    const { t, tf, openDialog } = ctx;
    const { logVerbosity } = inputs;
    const helpMenuItems: AppMenuItemSpec[] = [
        // 日志详细程度的唯一入口：一级菜单只占一行，四档在子菜单里。
        {
            key: "log-verbosity",
            label: logVerbosity.triggerLabel,
            disabled: logVerbosity.disabled,
            items: logVerbosity.items,
        },
        {
            key: "open-log-folder",
            label: tf("menu_open_log_folder"),
            onSelect: inputs.onOpenLogFolder,
        },
        {
            key: "export-diagnostics",
            label: tf("menu_export_diagnostics"),
            // 插件里**也能导出** —— 走的是精简版（日志 + 构建身份 + 运行时 + 宿主版本），
            // 不含推理设备基准测试：那条路径在 DAW 进程里崩掉会带走用户整个会话。
            // 详见 editor/plugin_diagnostics.rs。
            disabled: inputs.diagnosticsExporting,
            onSelect: inputs.onExportDiagnostics,
        },
        {
            key: "about",
            label: t("menu_about"),
            separatorBefore: true,
            onSelect: () => openDialog("about"),
        },
    ];
    return helpMenuItems;
}

const LANGUAGES = [
    ["en-US", "lang_en"],
    ["zh-CN", "lang_zh"],
    ["zh-TW", "lang_zh_tw"],
    ["ja-JP", "lang_ja"],
    ["ko-KR", "lang_ko"],
] as const;

/* ── 语言（菜单栏右端） ── */
export function buildLanguageMenu(
    ctx: MenuBuildContext,
    locale: Locale,
    setLocale: (locale: Locale) => void,
): AppMenuItemSpec[] {
    const languageMenuItems: AppMenuItemSpec[] = LANGUAGES.map(([value, labelKey]) => ({
        key: value,
        label: ctx.t(labelKey),
        // 语言是单选项：menuitemradio + aria-checked，否则读屏与键盘用户
        // 无从得知当前语言。
        radio: true,
        checked: locale === value,
        onSelect: () => setLocale(value as Locale),
    }));
    return languageMenuItems;
}
