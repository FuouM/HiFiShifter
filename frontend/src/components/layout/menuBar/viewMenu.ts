/**
 * "View" menu definition: dock windows/layout, display toggles, time display,
 * theme, appearance / host-link / capture panels, maintenance actions.
 */
import { store } from "../../../app/store";
import { openCaptureSettings } from "../../../features/capture/captureSettingsBus";
import { openPanelById, togglePanelVisible } from "../../../features/dock/dockApi";
import { openCalibration } from "../../../features/voicebank/library";
import { persistUiSettings, refreshRuntime } from "../../../features/session/thunks/runtimeThunks";
import {
    setPrimaryTimeUnit,
    setSecondaryTimeUnit,
    toggleClipboardPreview,
    toggleShowAllTakes,
    toggleTempoMapVisible,
} from "../../../features/session/slices/timelinePrefsSlice";
import {
    toggleClipPitchOverlay,
    toggleParamValuePopup,
} from "../../../features/session/slices/paramEditorPrefsSlice";
import type { TimeUnit } from "../../../features/session/sessionTypes";
import { isPluginMode } from "../../../services/hostCapabilities";
import type {
    AppearanceSettings,
    RadixAccentColor,
    RadixGrayColor,
    RadixRadius,
    ThemeModeSetting,
} from "../../../theme/themeTypes";
import type { AppMenuItemSpec } from "../../../ui";
import {
    PANEL_APPEARANCE,
    PANEL_HOST_LINK,
    PANEL_MIDI_EDITOR,
    PANEL_PARAM_EDITOR,
} from "../../dock/registerBuiltinPanels";
import { TIME_UNITS, TIME_UNIT_CHOICES } from "../timeline/timeFormat";
import type { MenuBuildContext } from "./menuContext";
import { timeUnitLabelKey, withCheck } from "./menuModel";

/** The part of the app theme the theme submenu reads and writes. */
export interface ThemeMenuState {
    modeSetting: ThemeModeSetting;
    accentColor: RadixAccentColor;
    grayColor: RadixGrayColor;
    radius: RadixRadius;
    fontFamily: string;
    activeCustomThemeId: string | null;
    applySettings: (settings: AppearanceSettings) => void;
}

export interface ViewMenuInputs {
    /** Dock "Windows" / "Layout" submenus (`useDockLayoutMenuItems`). */
    dockLayoutItems: AppMenuItemSpec[];
    theme: ThemeMenuState;
}

export function buildViewMenu(
    ctx: MenuBuildContext,
    { dockLayoutItems, theme }: ViewMenuInputs,
): AppMenuItemSpec[] {
    const { t, tf, s, dispatch, openDialog } = ctx;
    /** Toggle a persisted display flag. */
    const toggleAndPersist = (toggle: () => { type: string }) => () => {
        dispatch(toggle());
        void dispatch(persistUiSettings());
    };
    return [
        // 窗口 / 布局：原顶层「布局」选项卡并入视图。窗体显隐收进「窗口」，其余布局级
        // 操作收进「布局」二级菜单 —— 两个子菜单的停靠订阅都在 DockLayoutMenu 模块内部。
        ...dockLayoutItems,
        /*
         * 两个编辑器**成对出现**，而且挨着（S-13）。
         *
         * 【为什么参数编辑器此前没有菜单入口】它靠默认布局"反正已经开着"——
         * 用户一旦把那个标签关掉，就只能从「布局」里找。而 MIDI 编辑器有直达项，
         * 于是同一类窗口里"一个有名字、一个没有"。
         */
        {
            key: "view-param-editor",
            label: t("menu_view_param_editor"),
            onSelect: () => openPanelById(dispatch, store.getState, PANEL_PARAM_EDITOR),
        },
        {
            key: "view-midi-editor",
            label: t("menu_view_midi_editor"),
            onSelect: () => openPanelById(dispatch, store.getState, PANEL_MIDI_EDITOR),
        },
        {
            key: "view-tempo-map",
            label: withCheck(s.tempoMapVisible, tf("menu_view_tempo_map")),
            separatorBefore: true,
            onSelect: toggleAndPersist(toggleTempoMapVisible),
        },
        {
            key: "view-all-takes",
            label: withCheck(s.showAllTakes, tf("options_show_all_takes")),
            onSelect: toggleAndPersist(toggleShowAllTakes),
        },
        {
            key: "view-clipboard-preview",
            label: withCheck(s.showClipboardPreview, t("clipboard_preview")),
            onSelect: toggleAndPersist(toggleClipboardPreview),
        },
        {
            key: "view-param-value-popup",
            label: withCheck(s.showParamValuePopup, t("param_value_popup")),
            onSelect: toggleAndPersist(toggleParamValuePopup),
        },
        {
            key: "view-clip-pitch",
            label: withCheck(s.showClipPitchOverlay, t("menu_view_clip_pitch")),
            onSelect: toggleAndPersist(toggleClipPitchOverlay),
        },
        {
            key: "time-display",
            label: tf("time_display"),
            separatorBefore: true,
            items: [
                {
                    key: "time-unit-primary",
                    label: tf("time_unit_primary") + ": " + tf(timeUnitLabelKey(s.primaryTimeUnit)),
                    items: TIME_UNITS.map((unit) => ({
                        key: unit,
                        label: withCheck(s.primaryTimeUnit === unit, tf(timeUnitLabelKey(unit))),
                        onSelect: () => {
                            dispatch(setPrimaryTimeUnit(unit));
                            void dispatch(persistUiSettings());
                        },
                    })),
                },
                {
                    key: "time-unit-secondary",
                    label:
                        tf("time_unit_secondary") +
                        ": " +
                        (s.secondaryTimeUnit === "none"
                            ? tf("time_unit_none")
                            : tf(timeUnitLabelKey(s.secondaryTimeUnit as TimeUnit))),
                    items: TIME_UNIT_CHOICES.map((unit) => ({
                        key: unit,
                        label: withCheck(
                            s.secondaryTimeUnit === unit,
                            unit === "none"
                                ? tf("time_unit_none")
                                : tf(timeUnitLabelKey(unit as TimeUnit)),
                        ),
                        onSelect: () => {
                            dispatch(setSecondaryTimeUnit(unit));
                            void dispatch(persistUiSettings());
                        },
                    })),
                },
                {
                    key: "time-display-settings",
                    label: tf("timeline_display_settings"),
                    separatorBefore: true,
                    onSelect: () => openDialog("timeDisplaySettings"),
                },
            ],
        },
        {
            key: "theme",
            label: t("common_theme") + ": " + tf("theme_" + theme.modeSetting),
            items: (["auto", "dark", "light"] as const).map((mode) => ({
                key: mode,
                label: withCheck(theme.modeSetting === mode, tf("theme_" + mode)),
                onSelect: () => {
                    theme.applySettings({
                        mode,
                        accentColor: theme.accentColor,
                        grayColor: theme.grayColor,
                        radius: theme.radius,
                        fontFamily: theme.fontFamily,
                        activeCustomThemeId: theme.activeCustomThemeId,
                    });
                },
            })),
        },
        /*
         * 外观设置现在是停靠面板（居中浮出、不可停靠、不进「窗口」菜单）。
         * togglePanelVisible 让它与「窗口」菜单里的其它面板行为一致：已打开则关闭、
         * 关闭则打开 —— 比「每次新建一个」更符合用户预期，而且它声明了
         * singleton: true，重复打开本来就只会聚焦同一个窗体。
         */
        {
            key: "appearance-settings",
            label: tf("menu_appearance_settings"),
            onSelect: () => togglePanelVisible(dispatch, store.getState, PANEL_APPEARANCE),
        },
        ...(isPluginMode()
            ? []
            : [
                  {
                      key: "voicebank-calibration",
                      label: t("vb_calibration_menu"),
                      onSelect: openCalibration,
                  },
              ]),
        /*
         * 宿主链接**只在独立 App** 里出现：插件模式下工作区由插件自己导出，
         * 「打开哪个工作区」这一步属于接收侧。
         */
        ...(isPluginMode()
            ? []
            : [
                  {
                      key: "host-link",
                      label: tf("menu_host_link"),
                      onSelect: () => togglePanelVisible(dispatch, store.getState, PANEL_HOST_LINK),
                  },
              ]),
        /*
         * 捕获设置**只在插件形态**里出现。判据刻意**不**看「宿主给不给 ARA」：
         * 那要等 5 秒宽限期才落定，拿它当可见性判据会让入口在窗口开得早的会话里
         * 彻底消失（用户实测）。宿主正在走 ARA 时，设置窗口自己会说清「不需要捕获」。
         */
        ...(isPluginMode()
            ? [
                  {
                      key: "capture-settings",
                      label: tf("menu_capture"),
                      onSelect: openCaptureSettings,
                  },
              ]
            : []),
        // 刷新与缓存清理是维护性操作，沉底。
        {
            key: "refresh",
            label: t("action_refresh"),
            separatorBefore: true,
            onSelect: () => dispatch(refreshRuntime()),
        },
        /*
         * 【为什么插件里**整项不渲染**】clear_waveform_cache 只存在于独立 App。
         * 摆一个永远点不动的灰项只会让用户困惑「为什么有这一项却不能用」——
         * 它在本形态下是**结构性不存在**的能力，不是「暂时禁用」。
         */
        ...(isPluginMode()
            ? []
            : [
                  {
                      key: "clear-waveform-cache",
                      label: t("menu_clear_waveform_cache"),
                      onSelect: () => openDialog("waveformCacheConfirm"),
                  },
              ]),
    ];
}
