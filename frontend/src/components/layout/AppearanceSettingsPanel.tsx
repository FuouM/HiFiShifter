/**
 * Appearance settings panel: a floating, non-dockable dock panel (formerly a separate OS window).
 * Design notes: docs/frontend/components/layout/AppearanceSettingsPanel.md
 */

import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { closeForm } from "../../features/dock/dockSlice";
import { broadcastAppearanceToSatellites } from "../../features/dock/detachBridge";
import { useI18n } from "../../i18n/I18nProvider";
import { useAppTheme } from "../../theme/AppThemeProvider";
import type { AppearanceSettings } from "../../theme/themeTypes";
import {
    QT_COLOR_TOKENS,
    DEFAULT_FONT_FAMILY,
    type RadixAccentColor,
    type RadixGrayColor,
    type RadixRadius,
    type CustomTheme,
    type QtColorToken,
} from "../../theme/themeTypes";
import { getBuiltinThemeColors } from "../../theme/defaultThemes";
import {
    AppButton,
    AppConfirmDialog,
    AppNoticeDialog,
    AppSegmentedControl,
    AppStatusChip,
} from "../../ui";
import { effectiveSearchMode } from "../../features/search/searchSettings";
import { useTranslitIndex } from "../../features/search/useTranslitIndex";
import { buildQuery, fallbackTranslit, matchTranslit } from "../../features/search/translit";
import { exportThemeJson } from "../../services/api/jsonExport";
import {
    loadCustomThemes,
    loadAppearance,
    saveCustomThemes,
    exportThemeAsJson,
    importThemeFromJson,
} from "../../theme/themeStorage";
import { SavedThemesSection } from "./appearance/SavedThemesSection";
import { ThemeModeSection } from "./appearance/ThemeModeSection";
import { AccentColorSection } from "./appearance/AccentColorSection";
import { RadiusSection } from "./appearance/RadiusSection";
import { PaletteSection } from "./appearance/PaletteSection";
import { FontFamilySection } from "./appearance/FontFamilySection";
import { SystemFontsSection } from "./appearance/SystemFontsSection";
import type { SettingsTab } from "./appearance/appearanceOptions";
import {
    NO_FONT_TEXTS,
    PALETTE_GROUPS,
    PREVIEW_COLORS_KEY,
    PREVIEW_SETTINGS_KEY,
    getAutoGray,
} from "./appearance/appearanceOptions";
import {
    exportFileBaseName,
    extractFontFamilies,
    uniqueSortedStrings,
} from "./appearance/systemFonts";
import { useSystemFonts } from "./appearance/useSystemFonts";
import { selectSearchSettings } from "../../features/session/selectors/editorPrefs";

/* ═══════════════════════════════════════════════════════════
 * 主组件
 * ═══════════════════════════════════════════════════════════ */

export interface AppearanceSettingsPanelProps {
    /** 本面板所在的停靠窗体 id —— 关闭时用它从布局里移除自己。 */
    formId: string;
}

export const AppearanceSettingsPanel: React.FC<AppearanceSettingsPanelProps> = ({ formId }) => {
    const { tf, plural } = useI18n();
    const theme = useAppTheme();
    // 解构出稳定引用供下面的实时预览 effect 使用：effect 只依赖具体成员、
    // 不依赖整个 context 对象（对象身份随 provider 任意更新翻转，见该 effect 处说明）。
    const applyThemeSettings = theme.applySettings;
    const themeModeSetting = theme.modeSetting;
    const dispatch = useAppDispatch();
    /*
     * 字体列表的过滤要读搜索设置（转写开关与宽严）。设置本身在**独立的
     * 「搜索与匹配设置」对话框**里改 —— 它不是外观的一部分。
     */
    const searchSettings = useAppSelector(selectSearchSettings);

    /**
     * 关闭本面板。
     *
     * 【为什么不是 `window.close()`】它不再是独立 OS 窗口，而是停靠系统里的一个
     * 浮窗：关闭 = 从布局里移除该窗体，由停靠内核收尾（浮窗层卸载、布局落盘）。
     */
    const onRequestClose = useCallback(() => {
        dispatch(closeForm(formId));
    }, [dispatch, formId]);

    /**
     * 打开面板那一刻的外观。关闭**未应用的草稿**时回滚到它。
     *
     * 【为什么自己存一份，而不用 `theme.revertPreview()`】provider 的快照语义是
     * "上一次 `applySettings` 之前的状态"，而**预览本身就调 `applySettings`** ——
     * 于是第一次预览之后 provider 的快照已经变成预览值，`revertPreview()` 会
     * "回退到预览"，等于没回退。面板自己记下打开前的样子，语义才准确。
     *
     * 【为什么必须有回滚】预览会落盘（`applySettings` 会 `saveAppearance`）。
     * 于是用户点浮动窗的 X 关掉面板时，如果他只是随手试了试颜色，那些颜色会
     * **变成已保存的设置** —— 用户以为取消了，实际生效了。这是必须堵住的。
     */
    const openedWithRef = useRef<AppearanceSettings | null>(null);
    const themeRef = useRef(theme);
    const draftDirtyBox = useRef({ value: false });
    useEffect(() => {
        themeRef.current = theme;
    }, [theme]);

    useEffect(() => {
        const draftState = draftDirtyBox.current;
        const openedState = openedWithRef;
        const current = themeRef.current;
        openedWithRef.current = {
            mode: current.modeSetting,
            accentColor: current.accentColor,
            grayColor: current.grayColor,
            radius: current.radius,
            fontFamily: current.fontFamily,
            activeCustomThemeId: current.activeCustomThemeId,
        };
        return () => {
            // 卸载 = 关闭（浮动窗的 X、菜单开关、布局重置都会走到这里）。
            // 草稿未应用就回滚，否则预览会被当成用户的选择留下来。
            if (!draftState.value) return;
            draftState.value = false;
            const opened = openedState.current;
            if (opened) current.applySettings(opened);
            localStorage.removeItem(PREVIEW_SETTINGS_KEY);
            localStorage.removeItem(PREVIEW_COLORS_KEY);
            void broadcastAppearanceToSatellites();
        };
    }, [draftDirtyBox, openedWithRef, themeRef]);

    /* ── Tab ── */
    const [activeTab, setActiveTab] = useState<SettingsTab>("theme");
    /** 「重置全部颜色」确认框：会丢弃当前所有自定义色覆盖，先确认再执行。 */
    const [resetColorsConfirmOpen, setResetColorsConfirmOpen] = useState(false);
    /**
     * 导入 / 导出失败的通知。
     *
     * 【为什么必须有】这个面板此前**没有任何提示通道**：导入坏文件静默、导出被
     * WebView 拦下也静默，用户只知道"不起作用"。提示走 `AppNoticeDialog`（与
     * 全应用其它通知同一壳），不弹浏览器原生 alert。
     */
    const [notice, setNotice] = useState("");

    /* ── 本地编辑状态 ── */
    const [accentColor, setAccentColor] = useState<RadixAccentColor>(theme.accentColor);
    const [grayColor, setGrayColor] = useState<RadixGrayColor>(theme.grayColor);
    const [radius, setRadius] = useState<RadixRadius>(theme.radius);
    const [fontFamily, setFontFamily] = useState(theme.fontFamily);

    const [initialThemeDraft] = useState(() => {
        const themes = loadCustomThemes();
        const active = themes.find((ct) => ct.id === theme.activeCustomThemeId);
        return {
            themes,
            colors: active?.colors ?? {},
            waveform: active?.waveformColors,
            name: active?.name ?? "",
        };
    });
    const [customThemes, setCustomThemes] = useState<CustomTheme[]>(initialThemeDraft.themes);
    const [activeThemeId, setActiveThemeId] = useState<string | null>(theme.activeCustomThemeId);
    const [editColors, setEditColors] = useState<Partial<Record<QtColorToken, string>>>(
        initialThemeDraft.colors,
    );
    const [editWaveform, setEditWaveform] = useState<{ fill: string; stroke: string } | undefined>(
        initialThemeDraft.waveform,
    );
    const [editThemeName, setEditThemeName] = useState(initialThemeDraft.name);
    const [activePaletteGroup, setActivePaletteGroup] = useState(PALETTE_GROUPS[0].labelKey);

    const [fontSearch, setFontSearch] = useState("");
    const systemFonts = useSystemFonts();
    const fileInputRef = useRef<HTMLInputElement>(null);

    /**
     * 未保存草稿标记：任何用户编辑（调色板/强调色/圆角/字体/主题名/主题
     * 选择/导入）置位，focus / storage 同步据此跳过对编辑态的覆盖。
     * 应用（handleApply）会落盘并关闭窗口，无需复位。
     */
    const markDraftDirty = useCallback(() => {
        draftDirtyBox.current.value = true;
    }, [draftDirtyBox]);

    /* ── 初始化 ── */
    useLayoutEffect(() => {
        systemFonts.detect();
    }, [systemFonts]);

    useEffect(() => {
        const syncFromStorage = () => {
            // 有未保存的草稿（用户正在编辑颜色/主题名/字体等，尚未点“应用”）
            // 时，focus / storage / appearance-applied 同步一律跳过：否则在
            // 编辑过程中点一下主窗口再切回来（或收到外部应用事件），全部
            // 草稿会被 localStorage 旧值静默覆盖。
            if (draftDirtyBox.current.value) return;
            const latest = loadAppearance();
            theme.applySettings(latest);
            setAccentColor(latest.accentColor);
            setGrayColor(latest.grayColor);
            setRadius(latest.radius);
            setFontFamily(latest.fontFamily);
            setActiveThemeId(latest.activeCustomThemeId);

            const themes = loadCustomThemes();
            setCustomThemes(themes);
            const active = themes.find((ct) => ct.id === latest.activeCustomThemeId);
            if (active) {
                setEditColors(active.colors);
                setEditWaveform(active.waveformColors);
                setEditThemeName(active.name);
            } else {
                setEditColors({});
                setEditWaveform(undefined);
                setEditThemeName("");
            }
        };

        const onWindowFocus = () => syncFromStorage();
        const onVisibilityChange = () => {
            if (document.visibilityState === "visible") syncFromStorage();
        };
        const onStorage = (e: StorageEvent) => {
            if (!e.key || e.key.startsWith("hifishifter.")) syncFromStorage();
        };

        window.addEventListener("focus", onWindowFocus);
        document.addEventListener("visibilitychange", onVisibilityChange);
        window.addEventListener("storage", onStorage);

        let unlistenPromise: Promise<(() => void) | undefined> | null = null;
        try {
            unlistenPromise = import("../../services/hostEvents")
                .then((mod) => mod.listen("appearance-applied", syncFromStorage))
                .catch(() => undefined);
        } catch {
            unlistenPromise = null;
        }

        return () => {
            window.removeEventListener("focus", onWindowFocus);
            document.removeEventListener("visibilitychange", onVisibilityChange);
            window.removeEventListener("storage", onStorage);
            if (unlistenPromise) {
                void unlistenPromise.then((unlisten) => unlisten?.());
            }
        };
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, []);

    /* ── 强调色 → 灰阶自动映射 ──
     * 注意：映射只应在“用户点击强调色块”时执行一次（见强调色点击处理器）。
     * 不能用 effect 监听 accentColor —— 任何来源的 accentColor 变化
     * （focus 同步、主题选择带出的 grayColor）都会被自动映射覆盖，用户
     * 手动选择的不同灰阶会被静默改掉。 */

    /* ── 内置颜色 ── */
    const builtinColors = useMemo(() => getBuiltinThemeColors(theme.mode), [theme.mode]);

    const getDisplayColor = useCallback(
        (token: QtColorToken) => editColors[token] ?? builtinColors[token] ?? "#000000",
        [editColors, builtinColors],
    );

    /* ── 实时预览（Radix 属性） ── */
    useEffect(() => {
        theme.setAccentColor(accentColor);
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [accentColor]);

    useEffect(() => {
        theme.setGrayColor(grayColor);
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [grayColor]);

    useEffect(() => {
        theme.setRadius(radius);
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [radius]);

    useEffect(() => {
        theme.setFontFamily(fontFamily);
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [fontFamily]);

    /* ── 实时预览（自定义颜色 CSS 变量） ── */
    useEffect(() => {
        const root = document.documentElement;
        for (const token of QT_COLOR_TOKENS) {
            const val = editColors[token];
            if (val) {
                root.style.setProperty(`--${token}`, val);
            } else {
                root.style.removeProperty(`--${token}`);
            }
        }
    }, [editColors, theme.mode]);

    /*
     * 实时预览：直接作用到**共享的** `AppThemeProvider`。
     *
     * 此前这里把设置写进 localStorage 再 `emit("appearance-preview")`，由主窗口
     * 收到事件后应用 —— 那是跨窗口通信的必需品。现在主窗口与面板在同一个 React 树里，
     * 直接调用即可：少一次序列化、少一次 IPC，也少一个"事件没送到就不同步"的失败面。
     *
     * localStorage 仍然写：`draftDirtyRef` 的同步逻辑与"预览在重载后仍生效"
     * 都依赖它（见 `applyPreviewFromStorage` 的语义）。
     */
    useEffect(() => {
        /*
         * 用户没编辑过就什么都不做。
         *
         * 这个 effect 的每一次执行都会**落盘**（`applySettings` → `saveAppearance`）。
         * 它此前在挂载的第一次 pass 就无条件跑一遍：`activeCustomThemeId` 写死为
         * `null`，于是"只是打开面板看一眼"就会把正在启用的自定义主题停用并落盘、
         * 同时清掉 `<html>` 上所有 `--qt-*` 覆盖。此时若用户不点「应用」直接关
         * （浮动窗 X / 布局重置），卸载清理又因 `draftDirtyRef` 仍为 false 而跳过
         * 回滚 —— 停用就永久留下来了。
         *
         * 所有用户编辑都在改 state 之前先 `markDraftDirty()`，因此以它为闸门：
         * 首次挂载（干净）被跳过，任何真实编辑照旧预览 + 落盘。
         */
        if (!draftDirtyBox.current.value) return;
        localStorage.setItem(
            PREVIEW_SETTINGS_KEY,
            JSON.stringify({
                mode: themeModeSetting,
                accentColor,
                grayColor,
                radius,
                fontFamily,
            }),
        );
        localStorage.setItem(PREVIEW_COLORS_KEY, JSON.stringify(editColors));
        applyThemeSettings({
            mode: themeModeSetting,
            accentColor,
            grayColor,
            radius,
            fontFamily,
            activeCustomThemeId: null,
        });
        // 依赖只列具体成员、不含 `theme` 对象：context 对象身份随 provider 的任何
        // 更新翻转（如 auto 模式下的系统深浅色切换会重建 toggleMode），把它放进
        // 依赖会让本 effect 在用户未触碰面板时重跑，把**正激活的自定义主题静默
        // 写回为已停用**（applySettings 会持久化）。`theme.applySettings` 是
        // useCallback([]) 的稳定引用，列进来只为满足 lint，不引入额外触发。
    }, [
        applyThemeSettings,
        themeModeSetting,
        accentColor,
        grayColor,
        radius,
        fontFamily,
        editColors,
    ]);

    /* ── 应用 & 关闭 ── */
    const handleApply = useCallback(() => {
        const hasCustom = Object.keys(editColors).length > 0 || editWaveform;
        // if / else 两条分支都会赋值，初始值用不到。
        let themeId: string | null;

        if (hasCustom) {
            const existing = customThemes.find((ct) => ct.id === activeThemeId);
            const id = existing?.id ?? crypto.randomUUID();
            const newTheme: CustomTheme = {
                id,
                name: editThemeName || tf("appearance_custom_theme"),
                base: theme.mode,
                colors: editColors,
                waveformColors: editWaveform,
                accentColor,
                grayColor,
                radius,
            };
            const updated = existing
                ? customThemes.map((ct) => (ct.id === id ? newTheme : ct))
                : [...customThemes, newTheme];
            setCustomThemes(updated);
            saveCustomThemes(updated);
            themeId = id;
            setActiveThemeId(id);
        } else {
            setActiveThemeId(null);
            themeId = null;
        }

        theme.applySettings({
            mode: theme.modeSetting,
            accentColor,
            grayColor,
            radius,
            fontFamily,
            activeCustomThemeId: themeId,
        });
        localStorage.removeItem(PREVIEW_SETTINGS_KEY);
        localStorage.removeItem(PREVIEW_COLORS_KEY);
        // 草稿已应用：卸载时的回滚逻辑据此跳过。
        draftDirtyBox.current.value = false;

        /*
         * 拆到独立窗口的面板不共享主题（另一个 JS 上下文），必须显式通知。
         * 此前这条链是"外观窗口发事件 → 主窗口的桥收到 → 转发给卫星"；现在外观设置
         * 就在主窗口里，直接调用即可。
         */
        void broadcastAppearanceToSatellites();

        // 主题已经是共享实例上的最新值（`applySettings` 刚刚落盘），直接关面板。
        onRequestClose();
    }, [
        accentColor,
        grayColor,
        radius,
        fontFamily,
        editColors,
        editWaveform,
        editThemeName,
        activeThemeId,
        customThemes,
        theme,
        tf,
        onRequestClose,
    ]);

    const handleClose = useCallback(() => {
        /*
         * 直接调 `revertPreview()` 在这里**不够**（见 `openedWithRef` 的说明：
         * provider 的快照会被预览覆盖）。改为显式回到打开前的设置。
         */
        const opened = openedWithRef.current;
        if (opened) theme.applySettings(opened);
        localStorage.removeItem(PREVIEW_SETTINGS_KEY);
        localStorage.removeItem(PREVIEW_COLORS_KEY);
        // 清掉草稿标记：卸载时的回滚逻辑据此跳过（这里已经回滚过了）。
        draftDirtyBox.current.value = false;
        // 回滚也改变了外观 —— 卫星窗口同样要跟上。
        void broadcastAppearanceToSatellites();
        onRequestClose();
    }, [theme, onRequestClose]);

    const paletteTokens = useMemo(() => PALETTE_GROUPS.flatMap((group) => group.tokens), []);
    const paletteTokenSet = useMemo(() => new Set<QtColorToken>(paletteTokens), [paletteTokens]);

    /* ── 颜色操作 ── */
    const handleResetColors = useCallback(() => {
        markDraftDirty();
        setEditColors((prev) => {
            const next = { ...prev };
            for (const token of paletteTokens) {
                delete next[token];
            }
            return next;
        });
        setEditWaveform(undefined);
        setEditThemeName("");
        setActiveThemeId(null);
    }, [paletteTokens, markDraftDirty]);

    const handleSelectTheme = useCallback(
        (item: CustomTheme) => {
            markDraftDirty();
            setActiveThemeId(item.id);
            setEditColors(item.colors);
            setEditWaveform(item.waveformColors);
            setEditThemeName(item.name);
            if (item.accentColor) setAccentColor(item.accentColor);
            if (item.grayColor) setGrayColor(item.grayColor);
            if (item.radius) setRadius(item.radius);
        },
        [markDraftDirty],
    );

    const handleDeleteTheme = useCallback(
        (id: string) => {
            const updated = customThemes.filter((ct) => ct.id !== id);
            setCustomThemes(updated);
            saveCustomThemes(updated);
            if (activeThemeId === id) {
                setActiveThemeId(null);
                setEditColors({});
                setEditWaveform(undefined);
                setEditThemeName("");
            }
        },
        [customThemes, activeThemeId],
    );

    /**
     * 导出当前外观为主题 JSON。
     *
     * 【为什么不是浏览器下载】此前这里是 `Blob` + 游离 `<a download>` —— 而 wry
     * （Tauri 的 WebView）默认**拦截页面发起的下载**，于是在应用壳里点「导出」什么
     * 都不会发生（也没有任何报错）。现在与布局导出共用后端命令：原生保存对话框 +
     * 后端写文件（见 `services/api/jsonExport.ts`）。
     */
    const handleExportTheme = useCallback(async () => {
        const themeData: CustomTheme = {
            id: activeThemeId ?? crypto.randomUUID(),
            name: editThemeName || `${theme.mode === "dark" ? "Dark" : "Light"} Theme`,
            base: theme.mode,
            colors: editColors,
            waveformColors: editWaveform,
            accentColor,
            grayColor,
            radius,
        };
        const json = exportThemeAsJson(themeData, { accentColor, grayColor, radius });
        setNotice("");
        try {
            const result = await exportThemeJson(
                json,
                `${exportFileBaseName(themeData.name)}.json`,
            );
            // 取消不是错误；只有真正失败才提示。
            if (!result.ok && !result.canceled) {
                setNotice(result.error || tf("appearance_export_failed"));
            }
        } catch {
            setNotice(tf("appearance_export_failed"));
        }
    }, [
        activeThemeId,
        editThemeName,
        theme.mode,
        editColors,
        editWaveform,
        accentColor,
        grayColor,
        radius,
        tf,
    ]);

    /**
     * 导入主题 JSON。
     *
     * 【为什么要提示失败】`importThemeFromJson` 对坏文件返回 `null`，旧实现在那种
     * 情况下**什么都不做**（静默）—— 用户点完「导入...」选了个文件，界面毫无反应，
     * 于是"导入不起作用"。失败必须说出来。
     */
    const handleImportTheme = useCallback(
        async (files: File[]) => {
            const file = files[0];
            if (!file) return;
            setNotice("");
            let text: string;
            try {
                text = await file.text();
            } catch {
                setNotice(tf("appearance_import_failed"));
                return;
            }
            const result = importThemeFromJson(text);
            if (!result) {
                setNotice(tf("appearance_import_failed"));
                return;
            }
            markDraftDirty();
            const updated = [...customThemes, result.theme];
            setCustomThemes(updated);
            saveCustomThemes(updated);
            setActiveThemeId(result.theme.id);
            setEditColors(result.theme.colors);
            setEditWaveform(result.theme.waveformColors);
            setEditThemeName(result.theme.name);
            if (result.accentColor) setAccentColor(result.accentColor);
            if (result.grayColor) setGrayColor(result.grayColor);
            if (result.radius) setRadius(result.radius);
        },
        [customThemes, markDraftDirty, tf],
    );

    const updateColorToken = useCallback(
        (token: QtColorToken, value: string) => {
            markDraftDirty();
            setEditColors((prev) => ({ ...prev, [token]: value }));
        },
        [markDraftDirty],
    );

    const modifiedColorCount = useMemo(
        () =>
            Object.keys(editColors).filter((token) => paletteTokenSet.has(token as QtColorToken))
                .length,
        [editColors, paletteTokenSet],
    );
    const hasCustomColors = modifiedColorCount > 0;

    /* ── 字体过滤 ── */
    const availableFonts = useMemo(
        () =>
            uniqueSortedStrings([
                ...systemFonts.fonts,
                ...extractFontFamilies(fontFamily),
                ...extractFontFamilies(DEFAULT_FONT_FAMILY),
            ]),
        [fontFamily, systemFonts.fonts],
    );

    /*
     * 字体过滤也走同一套匹配：中文字体名（「微软雅黑」）能被打成 `yahei` 搜到，
     * 而拉丁字体名的行为与改动前一致（字面匹配）。
     *
     * 转写索引只在**字体页签可见时**才取：字体列表可能有几百项，没打开这一页
     * 就发起一次 IPC 是白费。
     */
    const fontTranslitTexts = useMemo(
        () => (activeTab === "font" ? availableFonts : NO_FONT_TEXTS),
        [activeTab, availableFonts],
    );
    const fontTranslitIndex = useTranslitIndex(fontTranslitTexts, searchSettings);

    const filteredFonts = useMemo(() => {
        if (!fontSearch) return availableFonts;
        const query = buildQuery(fontSearch);
        const mode = effectiveSearchMode(searchSettings);
        return availableFonts.filter((font) => {
            const forms = fontTranslitIndex.get(font) ?? fallbackTranslit(font);
            return matchTranslit(forms, query, mode) !== null;
        });
    }, [availableFonts, fontSearch, fontTranslitIndex, searchSettings]);

    const tabItems = useMemo(
        () => [
            { id: "theme", label: tf("appearance_tab_theme") },
            { id: "font", label: tf("appearance_tab_font") },
        ],
        [tf],
    );

    /* ═══════════════════════════════════════════════════════════
     * 渲染
     * ═══════════════════════════════════════════════════════════ */
    return (
        /*
         * `h-full` 而不是 `h-screen`：面板高度由停靠宿主决定。`h-screen` 在浮窗里
         * 会撑到整屏高，超出浮窗自身的框。
         *
         * 不再渲染自带标题栏：浮动窗已经有一条标题栏（`.hs-dock-float-title`），
         * 再画一条会出现**两个标题**。标题由注册表的 `titleKey` 提供。
         *
         * 【为什么没有卡片】此前内容是六张同色圆角卡片的堆叠（实测间距 8px、
         * 页边距 4px），卡中卡让层级消失。分组交给 `AppFormSection` 的留白 +
         * 节标题 —— 与本应用其它设置表单同一套语言。
         */
        <div className="flex h-full flex-col overflow-hidden">
            {/* ═══════ 页眉行：Tab 切换 + 修改计数（唯一一处，不再在颜色节重复） ═══════ */}
            <div className="flex shrink-0 items-center justify-between gap-3 border-b border-qt-border px-3 py-2">
                <AppSegmentedControl
                    size="md"
                    value={activeTab}
                    options={tabItems.map((tab) => ({ value: tab.id, label: tab.label }))}
                    onChange={(id) => setActiveTab(id as SettingsTab)}
                    ariaLabel={tf("appearance_title")}
                />
                {modifiedColorCount > 0 ? (
                    <AppStatusChip tone="accent">
                        {plural("appearance_modified_count", modifiedColorCount)}
                    </AppStatusChip>
                ) : null}
            </div>

            {/* ═══════ 内容区 ═══════ */}
            <div className="hs-scroll-gutter-flush min-h-0 flex-1 overflow-y-auto custom-scrollbar px-3">
                <div className="pb-3">
                    {/* ═══════ Tab: 主题 ═══════ */}
                    {activeTab === "theme" && (
                        <>
                            <SavedThemesSection
                                customThemes={customThemes}
                                activeThemeId={activeThemeId}
                                fileInputRef={fileInputRef}
                                onImportTheme={handleImportTheme}
                                onExportTheme={handleExportTheme}
                                onSelectTheme={handleSelectTheme}
                                onDeleteTheme={handleDeleteTheme}
                                hasCustomColors={hasCustomColors}
                                editThemeName={editThemeName}
                                onThemeNameChange={(name) => {
                                    markDraftDirty();
                                    setEditThemeName(name);
                                }}
                            />

                            {/* ── 主题模式 ── */}
                            <ThemeModeSection
                                modeSetting={theme.modeSetting}
                                onSelectMode={(mode) => {
                                    // 模式改动也是草稿：标记后上面的预览 effect
                                    // 才会落盘，卸载清理也才会回滚。
                                    markDraftDirty();
                                    theme.setMode(mode);
                                }}
                            />

                            {/* ── 强调色 ── */}
                            <AccentColorSection
                                accentColor={accentColor}
                                onSelectAccent={(c) => {
                                    markDraftDirty();
                                    setAccentColor(c);
                                    // 强调色 → 灰阶自动映射只在用户
                                    // 主动点选强调色时执行一次（主题
                                    // 自带/存储带入的 grayColor 不被覆盖）。
                                    setGrayColor(getAutoGray(c));
                                }}
                            />

                            {/* ── 圆角 ── */}
                            <RadiusSection
                                radius={radius}
                                onSelectRadius={(r) => {
                                    markDraftDirty();
                                    setRadius(r);
                                }}
                            />

                            {/* ── 颜色编辑（单套色卡） ── */}
                            <PaletteSection
                                hasCustomColors={hasCustomColors}
                                onRequestResetColors={() => setResetColorsConfirmOpen(true)}
                                activePaletteGroup={activePaletteGroup}
                                onPaletteGroupChange={setActivePaletteGroup}
                                getDisplayColor={getDisplayColor}
                                onColorTokenChange={updateColorToken}
                            />
                        </>
                    )}

                    {/* ═══════ Tab: 字体 ═══════ */}
                    {activeTab === "font" && (
                        <>
                            <FontFamilySection
                                fontFamily={fontFamily}
                                onFontFamilyChange={(value) => {
                                    markDraftDirty();
                                    setFontFamily(value);
                                }}
                                onRestoreDefaultFont={() => {
                                    markDraftDirty();
                                    setFontFamily(DEFAULT_FONT_FAMILY);
                                    setFontSearch("");
                                }}
                            />

                            <SystemFontsSection
                                systemFonts={systemFonts}
                                availableFonts={availableFonts}
                                filteredFonts={filteredFonts}
                                fontFamily={fontFamily}
                                fontSearch={fontSearch}
                                onFontSearchChange={setFontSearch}
                                onPickFont={(f) => {
                                    markDraftDirty();
                                    setFontFamily(f);
                                    setFontSearch("");
                                }}
                            />
                        </>
                    )}
                </div>
            </div>

            {/* ═══════ 底部按钮 ═══════ */}
            <div className="flex shrink-0 items-center justify-end gap-2 border-t border-qt-border px-3 py-2">
                <AppButton onClick={handleClose}>{tf("close")}</AppButton>
                <AppButton intent="primary" onClick={handleApply}>
                    {tf("appearance_apply")}
                </AppButton>
            </div>

            {/* 重置全部颜色确认：丢弃当前所有自定义色覆盖。 */}
            <AppConfirmDialog
                open={resetColorsConfirmOpen}
                onOpenChange={setResetColorsConfirmOpen}
                title={tf("appearance_reset_all_colors")}
                message={tf("appearance_reset_all_colors_confirm")}
                confirmLabel={tf("appearance_reset_all_colors")}
                cancelLabel={tf("cancel")}
                intent="danger"
                onConfirm={handleResetColors}
            />

            {/* 导入 / 导出失败：纯通知（用户唯一能做的就是关闭）。 */}
            <AppNoticeDialog
                open={notice.length > 0}
                onOpenChange={(open) => {
                    if (!open) setNotice("");
                }}
                title={tf("status_error_prefix")}
                message={notice}
                closeLabel={tf("ok")}
            />
        </div>
    );
};
