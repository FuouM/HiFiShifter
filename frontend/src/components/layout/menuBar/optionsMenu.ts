/**
 * "Options" menu definition: project / global stretch settings, inference
 * device, editing toggles and the settings dialogs.
 */
import { persistUiSettings } from "../../../features/session/thunks/runtimeThunks";
import { setProjectStretchSettingsRemote } from "../../../features/session/thunks/projectThunks";
import {
    setDefaultHifiganMelStretch,
    setDefaultStretchAlgorithm,
    setOrtDeviceKey,
    setOrtEp,
    setSearchSettingsDialogOpen,
    toggleAutoBackgroundRender,
} from "../../../features/session/slices/appPrefsSlice";
import { toggleSyncEditsAcrossTakes } from "../../../features/session/slices/timelinePrefsSlice";
import { isPluginMode } from "../../../services/hostCapabilities";
import { backendHandles } from "../../../services/invoke";
import type { AppMenuItemSpec } from "../../../ui";
import type { MenuBuildContext } from "./menuContext";
import { STRETCH_ALGORITHMS, stretchAlgorithmLabelKey, withCheck } from "./menuModel";

/** One DirectML adapter as listed in the GPU device submenu. */
export interface DmlAdapterEntry {
    deviceId: number;
    name: string;
    memoryMb: number;
    vendorId: number;
    deviceIdPci: number;
}

export interface OptionsMenuInputs {
    gpuBackend: string | null | undefined;
    dmlAdapters: readonly DmlAdapterEntry[];
    autoReloadModifiedMedia: boolean;
    onAutoReloadModifiedMediaChange: (value: boolean) => void;
    loopNewClips: boolean;
    onLoopNewClipsChange: (value: boolean) => void;
}

/** Persisted stable key of an adapter (`vendor:device`); DXGI ordinals are per process. */
export const dmlAdapterKey = (adapter: DmlAdapterEntry) =>
    adapter.vendorId + ":" + adapter.deviceIdPci;

/*
 * ── 选项 ──
 *
 * 工程拉伸设置：**工程自带**渲染口径。之前这里是「工程覆盖 / 继承全局」两级，
 * 且「继承全局」让工程文件根本不携带这个决定 —— 工程换台机器就换个声音。现在保存
 * 时会把当时生效的值固化进工程，菜单因此只呈现「当前值 + 三个算法」。
 */
export function buildOptionsMenu(
    ctx: MenuBuildContext,
    inputs: OptionsMenuInputs,
): AppMenuItemSpec[] {
    const { t, tf, s, dispatch, openDialog } = ctx;
    const { gpuBackend, dmlAdapters } = inputs;
    const stretchAlgorithmLabel = (value: (typeof STRETCH_ALGORITHMS)[number]) =>
        tf(stretchAlgorithmLabelKey(value));
    const effectiveProjectStretchAlgorithm =
        s.project.stretchAlgorithmOverride ?? s.defaultStretchAlgorithm;
    const effectiveProjectHifiganMelStretch =
        s.project.hifiganMelStretchOverride ?? s.defaultHifiganMelStretch;
    const persistAfter = (action: () => void) => () => {
        action();
        void dispatch(persistUiSettings());
    };
    return [
        {
            key: "project-stretch",
            label: tf("stretch_project_override"),
            items: [
                {
                    key: "project-stretch-algorithm",
                    label:
                        tf("stretch_algorithm") +
                        ": " +
                        stretchAlgorithmLabel(effectiveProjectStretchAlgorithm),
                    items: STRETCH_ALGORITHMS.map((algorithm) => ({
                        key: algorithm,
                        label: withCheck(
                            effectiveProjectStretchAlgorithm === algorithm,
                            stretchAlgorithmLabel(algorithm),
                        ),
                        onSelect: () =>
                            void dispatch(
                                setProjectStretchSettingsRemote({
                                    stretchAlgorithmOverride: algorithm,
                                    hifiganMelStretchOverride: effectiveProjectHifiganMelStretch,
                                }),
                            ),
                    })),
                },
                {
                    key: "project-stretch-hifigan",
                    label:
                        tf("stretch_hifigan_mel") +
                        ": " +
                        (effectiveProjectHifiganMelStretch
                            ? tf("stretch_toggle_on")
                            : tf("stretch_toggle_off")),
                    items: [true, false].map((on) => ({
                        key: on ? "on" : "off",
                        label: withCheck(
                            effectiveProjectHifiganMelStretch === on,
                            tf(on ? "stretch_toggle_on" : "stretch_toggle_off"),
                        ),
                        onSelect: () =>
                            void dispatch(
                                setProjectStretchSettingsRemote({
                                    stretchAlgorithmOverride: effectiveProjectStretchAlgorithm,
                                    hifiganMelStretchOverride: on,
                                }),
                            ),
                    })),
                },
            ],
        },
        /*
         * 全局默认 = **只影响新建工程**的初值。已有工程在保存时固化了自己的值
         * （见后端 build_project_file_snapshot），这里改它不会动到任何已存在的工程
         * —— 标题因此写明「新建工程」。
         */
        {
            key: "global-stretch",
            label: tf("stretch_global_default"),
            separatorBefore: true,
            items: [
                {
                    key: "global-stretch-algorithm",
                    label:
                        tf("stretch_algorithm") +
                        ": " +
                        stretchAlgorithmLabel(s.defaultStretchAlgorithm),
                    items: STRETCH_ALGORITHMS.map((algorithm) => ({
                        key: algorithm,
                        label: withCheck(
                            s.defaultStretchAlgorithm === algorithm,
                            stretchAlgorithmLabel(algorithm),
                        ),
                        onSelect: persistAfter(() =>
                            dispatch(setDefaultStretchAlgorithm(algorithm)),
                        ),
                    })),
                },
                {
                    key: "global-stretch-hifigan",
                    label:
                        tf("stretch_hifigan_mel") +
                        ": " +
                        (s.defaultHifiganMelStretch
                            ? tf("stretch_toggle_on")
                            : tf("stretch_toggle_off")),
                    items: [true, false].map((on) => ({
                        key: on ? "on" : "off",
                        label: withCheck(
                            s.defaultHifiganMelStretch === on,
                            tf(on ? "stretch_toggle_on" : "stretch_toggle_off"),
                        ),
                        onSelect: persistAfter(() => dispatch(setDefaultHifiganMelStretch(on))),
                    })),
                },
            ],
        },
        /*
         * 推理设备。
         *
         * 【为什么插件里可用】插件与独立 App 共用同一份设置与同一个内核：
         * ui_settings_apply::apply 会把 ort_ep / ort_device_key 下发给会话，
         * 渲染管线按它选 EP。设备清单由内核的 DXGI 枚举提供（get_dml_adapters），
         * 不初始化 ORT。
         */
        {
            key: "inference-device",
            label:
                t("menu_inference_device") +
                ": " +
                (s.ortEp === "auto"
                    ? t("menu_inference_auto") + (gpuBackend ? " (" + gpuBackend + ")" : "")
                    : s.ortEp === "cpu"
                      ? t("menu_inference_cpu")
                      : t("menu_inference_gpu") + " (" + (gpuBackend || "GPU") + ")"),
            separatorBefore: true,
            items: [
                ...(["auto", "cpu", "gpu"] as const).map((ep) => ({
                    key: ep,
                    label: withCheck(
                        s.ortEp === ep,
                        ep === "auto"
                            ? t("menu_inference_auto")
                            : ep === "cpu"
                              ? t("menu_inference_cpu")
                              : t("menu_inference_gpu"),
                    ),
                    onSelect: persistAfter(() => dispatch(setOrtEp(ep))),
                })),
                /*
                 * GPU 设备选择 —— 只要 EP 可能用到 GPU 就显示（auto 也算）。
                 * 【为什么不是只在 gpu 下显示】设备选择与 EP 选择是两件事，auto
                 * 也会走 DirectML。此前只在 gpu 下渲染，于是「上次选过某块卡、后来
                 * 切回 auto」成了一个看不见也改不掉的状态（实测日志：choice=auto
                 * 却 DirectML device_id=1）。
                 * 【为什么按 vendorId:deviceIdPci 记】DXGI 序号是**本进程**的，同一
                 * 分钟内独立 App 与 VEGAS 插件可以互换。PCI 标识与枚举顺序无关。
                 */
                ...(s.ortEp !== "cpu" && dmlAdapters.length > 0
                    ? [
                          {
                              key: "gpu-device-heading",
                              label: tf("menu_gpu_device"),
                              heading: true,
                              separatorBefore: true,
                          },
                          {
                              key: "gpu-device-auto",
                              label: withCheck(s.ortDeviceKey == null, tf("menu_gpu_auto_select")),
                              onSelect: persistAfter(() => dispatch(setOrtDeviceKey(null))),
                          },
                          ...dmlAdapters.map((adapter) => {
                              const key = dmlAdapterKey(adapter);
                              return {
                                  key: "gpu-device-" + key,
                                  label: withCheck(
                                      s.ortDeviceKey === key,
                                      adapter.name + " (" + adapter.memoryMb + " MB)",
                                  ),
                                  onSelect: persistAfter(() => dispatch(setOrtDeviceKey(key))),
                              };
                          }),
                      ]
                    : []),
                /*
                 * 【为什么插件里也能跑】内核的 run_benchmark 自带全局单飞锁租约、
                 * 烟测超时与 EP 禁用收敛，「可能在 DAW 进程里硬崩」这个前提已不成立。
                 * 而它是用户排查「推理设备选哪个」的唯一手段，在插件里同样需要。
                 */
                {
                    key: "run-benchmark",
                    label: t("menu_run_benchmark"),
                    separatorBefore: true,
                    onSelect: () => openDialog("benchmark"),
                },
            ],
        },
        /*
         * 后台预渲染 —— 与推理设备同级、无分隔线。
         * 【为什么插件里**整项不渲染**】插件的渲染由宿主按需驱动（editor/session.rs
         * 的 schedule_analysis），从不读这个开关 —— 勾选它只会写下一个没人读的值，
         * 看起来像生效了。
         */
        ...(isPluginMode()
            ? []
            : [
                  {
                      key: "background-prerender",
                      label: withCheck(s.autoBackgroundRender, tf("menu_background_prerender")),
                      onSelect: async () => {
                          dispatch(toggleAutoBackgroundRender());
                          await dispatch(persistUiSettings());
                      },
                  },
              ]),
        {
            key: "sync-edits-across-takes",
            label: withCheck(s.syncEditsAcrossTakes, tf("sync_edits_across_takes")),
            onSelect: persistAfter(() => dispatch(toggleSyncEditsAcrossTakes())),
        },
        {
            key: "auto-reload-media",
            label: withCheck(
                inputs.autoReloadModifiedMedia,
                tf("options_auto_reload_modified_media"),
            ),
            onSelect: () => inputs.onAutoReloadModifiedMediaChange(!inputs.autoReloadModifiedMedia),
        },
        {
            key: "loop-new-clips",
            label: withCheck(inputs.loopNewClips, tf("options_loop_new_clips")),
            onSelect: () => inputs.onLoopNewClipsChange(!inputs.loopNewClips),
        },
        {
            key: "snap-grid-settings",
            label: tf("snap_grid_settings_title"),
            separatorBefore: true,
            onSelect: () => openDialog("snapSettings"),
        },
        {
            key: "param-block-settings",
            label: tf("param_block_settings_title"),
            onSelect: () => openDialog("paramBlockSettings"),
        },
        // 分割过渡设置：与工具栏按钮的右键同一个对话框。放在「参数块设置」旁边是因为
        // 二者都是「编辑行为」类设置 —— 用户在找「分割之后发生什么」时不会先去工具栏右键猜。
        {
            key: "split-transition-settings",
            label: tf("split_transition_settings_title"),
            onSelect: () => openDialog("splitTransitionSettings"),
        },
        // 搜索匹配设置：作用于全部搜索面，因此与吸附/网格同级，而不是塞进某个面板自己的设置页。
        {
            key: "search-settings",
            label: tf("search_settings_title"),
            onSelect: () => dispatch(setSearchSettingsDialogOpen(true)),
        },
        /*
         * 【为什么插件里**整项不渲染**】插件没有渲染缓存（get_render_cache_stats /
         * clear_render_cache / open_render_cache_dir 都不存在），对话框里每个动作
         * 都会报错。
         */
        ...(isPluginMode()
            ? []
            : [
                  {
                      key: "render-cache",
                      label: tf("menu_render_cache_manager"),
                      separatorBefore: true,
                      onSelect: () => openDialog("renderCache"),
                  },
              ]),
        // 颤音预设库。与上下文菜单用**不同**的文案：选项菜单这一层没有「颤音」语境，
        // 只写「管理预设」没人知道管的是哪一种。
        {
            key: "vibrato-presets",
            label: tf("menu_vibrato_presets"),
            // 插件里上一项被整项隐藏，这里要自己补回分隔线。
            separatorBefore: isPluginMode(),
            onSelect: () => openDialog("vibrato"),
        },
        {
            key: "channel-import-settings",
            label: tf("menu_channel_import_settings"),
            onSelect: () => openDialog("channelImport"),
        },
        {
            key: "pen-input-settings",
            label: tf("menu_pen_input_settings"),
            onSelect: () => openDialog("penInput"),
        },
        {
            key: "keybindings",
            label: t("menu_keybindings"),
            separatorBefore: true,
            onSelect: () => openDialog("keybindings"),
        },
        // The TS backend has no MCP server (a webview can't listen on a port).
        ...(backendHandles(isPluginMode() ? "plugin_mcp_status" : "get_mcp_status")
            ? [
                  {
                      key: "agent-mcp",
                      label: t("agent_access_title"),
                      separatorBefore: true,
                      onSelect: () => openDialog("mcp"),
                  },
              ]
            : []),
    ];
}
