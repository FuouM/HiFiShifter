/**
 * Startup and background services of the main window: first timeline /
 * runtime fetch, recording settings, vslib probe, auto-backup settings and
 * scheduler, and the debounced background pre-render after parameter edits.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { useAppDispatch, useAppSelector } from "../app/hooks";
import { loadRecordingSettings } from "../features/recording/recordingSlice";
import { fetchTimeline } from "../features/session/thunks/transportThunks";
import { refreshRuntime } from "../features/session/thunks/runtimeThunks";
import { setVslibAvailable } from "../features/session/slices/appPrefsSlice";
import { useAutoBackupScheduler } from "../hooks/useAutoBackupScheduler";
import { projectApi, type AutoBackupSettings } from "../services/api/project";
import { isPluginMode } from "../services/hostCapabilities";
import { webApi } from "../services/webviewApi";
import { selectProject } from "../features/session/selectors/document";
import { selectParamsEpoch } from "../features/session/selectors/editPipeline";
import { selectAutoBackgroundRender } from "../features/session/selectors/editorPrefs";
import { selectStatus } from "../features/session/selectors/jobs";

const DEFAULT_AUTO_BACKUP_SETTINGS: AutoBackupSettings = {
    saveOnSaveEnabled: true,
    timedBackupEnabled: false,
    timedBackupIntervalSec: 300,
    timedBackupPathTemplate:
        "<ProjectFolder>/HiFiShifter Backup/<ProjectName>_%Y-%m-%d-%H-%M-%S.hshp",
};

export interface AppBoot {
    autoBackupSettings: AutoBackupSettings;
    handleAutoBackupSettingsSaved: (settings: AutoBackupSettings) => void;
}

export function useAppBoot(): AppBoot {
    const dispatch = useAppDispatch();
    const status = useAppSelector(selectStatus);
    const projectDirty = useAppSelector((state) => selectProject(state).dirty);
    const paramsEpoch = useAppSelector(selectParamsEpoch);

    /*
     * vslib 能力探测：启动时问一次后端，供算法列表过滤掉不可用的 vslib。
     *
     * 【为什么是"一次"而不是轮询】可用性是编译期 + 链接期决定的静态事实，
     * 运行期不会变（DLL 缺失会让进程根本起不来）。探测失败时保持 `null`
     * （未知），算法列表按"不可用"处理 —— 详见 pitchAlgoOptions.ts。
     */
    useEffect(() => {
        let cancelled = false;
        void webApi
            .getVslibStatus()
            .then((status) => {
                if (cancelled) return;
                dispatch(setVslibAvailable(Boolean(status?.available)));
            })
            .catch(() => {
                // 取不到状态：保持 null（未知 → 隐藏 vslib）。
            });
        return () => {
            cancelled = true;
        };
    }, [dispatch]);

    useEffect(() => {
        void dispatch(fetchTimeline());
        void dispatch(refreshRuntime());

        // loadUiSettings 不在这里发起：UI 设置的唯一一次加载由 useImportPreferences
        // 的"加载 UI 持久化设置" effect 持有（unwrap 后回填 MIDI 字段），否则启动会有
        // 两轮 get_ui_settings 往返（后端的 get_ui_settings 不是纯读）。
        if (!isPluginMode()) void dispatch(loadRecordingSettings());
    }, [dispatch]);

    const [autoBackupSettings, setAutoBackupSettings] = useState<AutoBackupSettings>(
        DEFAULT_AUTO_BACKUP_SETTINGS,
    );
    const handleAutoBackupSettingsSaved = useCallback((settings: AutoBackupSettings) => {
        const interval = Number(settings.timedBackupIntervalSec);
        setAutoBackupSettings({
            ...DEFAULT_AUTO_BACKUP_SETTINGS,
            ...settings,
            timedBackupIntervalSec: Number.isFinite(interval)
                ? Math.max(1, Math.floor(interval))
                : DEFAULT_AUTO_BACKUP_SETTINGS.timedBackupIntervalSec,
            timedBackupPathTemplate:
                String(settings.timedBackupPathTemplate ?? "").trim() ||
                DEFAULT_AUTO_BACKUP_SETTINGS.timedBackupPathTemplate,
        });
    }, []);

    useAutoBackupScheduler({
        settings: autoBackupSettings,
        paramsEpoch,
        projectDirty,
        status,
    });

    useEffect(() => {
        let cancelled = false;

        async function loadAutoBackupSettings() {
            if (isPluginMode()) return;
            try {
                const settings = await projectApi.getAutoBackupSettings();
                if (cancelled || !settings) return;
                handleAutoBackupSettingsSaved(settings);
            } catch {
                // 保持默认配置。
            }
        }

        void loadAutoBackupSettings();
        return () => {
            cancelled = true;
        };
    }, [handleAutoBackupSettingsSaved]);

    // ── 后台预渲染：paramsEpoch 变更时自动触发 ──────────────────────────────────
    const autoBackgroundRender = useAppSelector(selectAutoBackgroundRender);
    const prevParamsEpochRef = useRef(paramsEpoch);
    useEffect(() => {
        if (isPluginMode() || !autoBackgroundRender) return;
        // 跳过初始加载（prevParamsEpochRef 与当前 epoch 相同时跳过）
        if (prevParamsEpochRef.current === paramsEpoch) return;
        prevParamsEpochRef.current = paramsEpoch;

        // 防抖：延迟 200ms 后再触发，避免连续编辑时频繁启动渲染线程
        const timer = setTimeout(() => {
            void (async () => {
                try {
                    const result = await webApi.startBackgroundRender();
                    if (result?.skipped) {
                        // 已在渲染中，无需重复启动
                        return;
                    }
                } catch {
                    // 静默失败；后台渲染为可选增强功能
                }
            })();
        }, 200);

        return () => clearTimeout(timer);
    }, [paramsEpoch, autoBackgroundRender]);

    return { autoBackupSettings, handleAutoBackupSettingsSaved };
}
