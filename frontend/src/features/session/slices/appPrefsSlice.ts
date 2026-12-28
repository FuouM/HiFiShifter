// Application preferences: metronome, search, render / stretch defaults, import policy, pen input.
import { type SilenceDetectSettings, SILENCE_DETECT_DEFAULTS } from "../sessionTypes";
import {
    type SearchSettings,
    DEFAULT_SEARCH_SETTINGS,
    normalizeSearchSettings,
} from "../../search/searchSettings";
import {
    type ChannelImportPolicy,
    type PenInputSettings,
    type RenderCacheSettings,
    DEFAULT_CHANNEL_IMPORT_POLICY,
    DEFAULT_PEN_INPUT_SETTINGS,
    DEFAULT_RENDER_CACHE_SETTINGS,
} from "../../../services/api/settings";
import { pushCommandPaletteRecent } from "../../commandPalette/commandRecent";
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import type { StretchAlgorithmOption } from "../sessionSlice/types";

export interface AppPrefsState {
    /** 节拍器：是否启用（跟随网格标尺发出节拍器声音） */
    metronomeEnabled: boolean;
    /** 节拍器音量 0..1 */
    metronomeGain: number;
    /** 节拍器细分模式：grid（跟随网格标尺）/ beat（仅每拍）/ bar（仅小节首） */
    metronomeMode: "grid" | "beat" | "bar";
    /** 节拍器音色（程序化合成预设） */
    metronomeSound: "click" | "woodblock" | "beep";
    /** 节拍器是否强调小节首（重音音色） */
    metronomeAccent: boolean;
    /** 静音检测对话框的上次使用参数（持久化到 UiSettings） */
    silenceDetectOptions: SilenceDetectSettings;
    /** 搜索匹配设置（转写 / 宽严 / 各语言子开关，持久化到 UiSettings.search） */
    searchSettings: SearchSettings;
    /** 应用级命令带的最近使用 command id (跨工程, 属于偏好而非工程)。 */
    commandPaletteRecent: string[];
    /**
     * 「搜索与匹配设置」对话框是否打开。
     *
     * 【为什么放在切片里】三个地方都要能把它打开：选项菜单、文件浏览器与快速搜索
     * 各自的「文A」右键菜单。各自持一份 `useState` 就会出现三个窗口实例 ——
     * 对话框是单例，开关状态也只能有一份。
     */
    searchSettingsDialogOpen: boolean;
    /** 快速搜索放置音频时自动规格化 */
    quickSearchAutoNormalizeEnabled: boolean;
    /**
     * **新建工程**默认是否保存 UNDO 操作记录数据（全局设置的初值，默认关闭）。
     *
     * 保存时是否写出 UNDO 由工程级开关（`project.saveUndoHistory`）决定；
     * 打开工程时后端总是尝试读取伴生文件（静默失败即无历史）。
     */
    saveUndoHistoryByDefault: boolean;
    /** 全局默认外部拉伸算法 */
    defaultStretchAlgorithm: StretchAlgorithmOption;
    /** 全局默认 HiFiGAN mel stretch 开关 */
    defaultHifiganMelStretch: boolean;
    ortEp: string;
    ortDeviceKey: string | null;
    /**
     * vslib 是否可用（启动时经 `get_vslib_status` 探测）。
     *
     * `null` = 尚未取到后端状态 —— 算法列表按"不可用"处理（隐藏 vslib），
     * 详见 `features/tracks/pitchAlgoOptions.ts` 的说明。
     */
    vslibAvailable: boolean | null;
    /** 后台预渲染：编辑后立即在后台渲染，无需等待播放触发 */
    autoBackgroundRender: boolean;
    /** 渲染缓存设置：把合成结果落盘，重新打开工程时直接复用。 */
    renderCache: RenderCacheSettings;
    /** 导入媒体时的声道处理策略（假立体声 → 单声道）。 */
    channelImportPolicy: ChannelImportPolicy;
    /** 指针设备（触控板 / 数位板 / 触控笔 / 触摸）的输入偏好。 */
    penInput: PenInputSettings;
}

const initialAppPrefsState: AppPrefsState = {
    metronomeEnabled: false,
    metronomeGain: 0.5,
    metronomeMode: "grid",
    metronomeSound: "click",
    metronomeAccent: true,
    silenceDetectOptions: { ...SILENCE_DETECT_DEFAULTS },
    searchSettings: { ...DEFAULT_SEARCH_SETTINGS },
    commandPaletteRecent: [],
    searchSettingsDialogOpen: false,
    quickSearchAutoNormalizeEnabled: false,
    saveUndoHistoryByDefault: false,
    defaultStretchAlgorithm: "signalsmith",
    defaultHifiganMelStretch: true,
    ortEp: "auto",
    ortDeviceKey: null,
    vslibAvailable: null,
    autoBackgroundRender: true,
    renderCache: { ...DEFAULT_RENDER_CACHE_SETTINGS },
    channelImportPolicy: { ...DEFAULT_CHANNEL_IMPORT_POLICY },
    penInput: { ...DEFAULT_PEN_INPUT_SETTINGS },
};

const appPrefsSlice = createSlice({
    name: "appPrefs",
    initialState: initialAppPrefsState,
    reducers: {
        /** 更新节拍器配置（引擎应用 + 持久化由 thunk `updateMetronome` 负责）。 */
        setMetronomeConfig(
            state,
            action: PayloadAction<
                Partial<{
                    metronomeEnabled: boolean;
                    metronomeGain: number;
                    metronomeMode: "grid" | "beat" | "bar";
                    metronomeSound: "click" | "woodblock" | "beep";
                    metronomeAccent: boolean;
                }>
            >,
        ) {
            const p = action.payload;
            if (p.metronomeEnabled != null) state.metronomeEnabled = p.metronomeEnabled;
            if (p.metronomeGain != null)
                state.metronomeGain = Math.min(1, Math.max(0, Number(p.metronomeGain) || 0));
            if (
                p.metronomeMode === "grid" ||
                p.metronomeMode === "beat" ||
                p.metronomeMode === "bar"
            )
                state.metronomeMode = p.metronomeMode;
            if (
                p.metronomeSound === "click" ||
                p.metronomeSound === "woodblock" ||
                p.metronomeSound === "beep"
            )
                state.metronomeSound = p.metronomeSound;
            if (p.metronomeAccent != null) state.metronomeAccent = p.metronomeAccent;
        },
        /** 更新静音检测对话框参数（持久化由调用方走 persistUiSettings）。 */
        setSilenceDetectOptions(state, action: PayloadAction<Partial<SilenceDetectSettings>>) {
            state.silenceDetectOptions = {
                ...state.silenceDetectOptions,
                ...action.payload,
            };
        },
        /**
         * 更新搜索匹配设置（部分字段；持久化由调用方走 persistUiSettings）。
         *
         * 合并后统一过一遍 `normalizeSearchSettings`：调用点只传改动的那一项，
         * 未传的项保持不变，非法值（旧配置 / 手改文件）在这里被收敛。
         */
        setSearchSettings(state, action: PayloadAction<Partial<SearchSettings>>) {
            state.searchSettings = normalizeSearchSettings({
                ...state.searchSettings,
                ...action.payload,
            });
        },
        setSearchSettingsDialogOpen(state, action: PayloadAction<boolean>) {
            state.searchSettingsDialogOpen = action.payload;
        },
        /** 记录应用级命令带的最近使用（写入口只有 CommandPaletteHost 的调用成功路径）。 */
        recordCommandPaletteRecent(state, action: PayloadAction<string>) {
            state.commandPaletteRecent = pushCommandPaletteRecent(
                state.commandPaletteRecent,
                action.payload,
            );
        },
        toggleQuickSearchAutoNormalize(state) {
            state.quickSearchAutoNormalizeEnabled = !state.quickSearchAutoNormalizeEnabled;
        },
        setSaveUndoHistoryByDefault(state, action: PayloadAction<boolean>) {
            state.saveUndoHistoryByDefault = Boolean(action.payload);
        },
        setDefaultStretchAlgorithm(state, action: PayloadAction<StretchAlgorithmOption>) {
            state.defaultStretchAlgorithm = action.payload;
        },
        setDefaultHifiganMelStretch(state, action: PayloadAction<boolean>) {
            state.defaultHifiganMelStretch = action.payload;
        },
        setOrtEp(state, action: PayloadAction<string>) {
            state.ortEp = action.payload;
        },
        /** 记录 vslib 可用性（启动探测一次）。null = 未知，按不可用处理。 */
        setVslibAvailable(state, action: PayloadAction<boolean | null>) {
            state.vslibAvailable = action.payload;
        },
        setOrtDeviceKey(state, action: PayloadAction<string | null>) {
            state.ortDeviceKey = action.payload;
        },
        toggleAutoBackgroundRender(state) {
            state.autoBackgroundRender = !state.autoBackgroundRender;
        },
        /** 覆盖整块渲染缓存设置（对话框保存时调用）。 */
        setRenderCacheSettings(state, action: PayloadAction<Partial<RenderCacheSettings>>) {
            state.renderCache = { ...state.renderCache, ...action.payload };
        },
        /** 覆盖整块导入声道策略（对话框保存时调用）。 */
        setChannelImportPolicy(state, action: PayloadAction<Partial<ChannelImportPolicy>>) {
            state.channelImportPolicy = { ...state.channelImportPolicy, ...action.payload };
        },
        /** 覆盖整块指针设备偏好（设置面板保存时调用）。 */
        setPenInputSettings(state, action: PayloadAction<Partial<PenInputSettings>>) {
            state.penInput = { ...state.penInput, ...action.payload };
        },
    },
});

export const {
    setMetronomeConfig,
    setSilenceDetectOptions,
    setSearchSettings,
    setSearchSettingsDialogOpen,
    recordCommandPaletteRecent,
    toggleQuickSearchAutoNormalize,
    setSaveUndoHistoryByDefault,
    setDefaultStretchAlgorithm,
    setDefaultHifiganMelStretch,
    setOrtEp,
    setVslibAvailable,
    setOrtDeviceKey,
    toggleAutoBackgroundRender,
    setRenderCacheSettings,
    setChannelImportPolicy,
    setPenInputSettings,
} = appPrefsSlice.actions;

export default appPrefsSlice.reducer;
