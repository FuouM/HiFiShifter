/**
 * Import entry points and persisted import preferences owned by the app shell:
 * direct MIDI import (menu / file association / drop), the "import tempo map
 * from MIDI" dialog state, and the media toggles "auto-reload modified media"
 * and "loop new clips". Loads them from the one startup `get_ui_settings` call.
 */
import { useCallback, useEffect, useState } from "react";
import { useAppDispatch } from "../app/hooks";
import { store } from "../app/store";
import type { ImportMidiRequestDetail } from "../features/session/projectOpenEvents";
import { importMidiDirectRemote } from "../features/session/thunks/importThunks";
import { loadUiSettings } from "../features/session/thunks/runtimeThunks";
import { settingsApi, type UiSettings } from "../services/api/settings";
import { webApi } from "../services/webviewApi";
import { selectPlayheadSec } from "../features/session/selectors/transport";
import { selectSelectedTrackId } from "../features/session/selectors/selection";

/** State + setter that also writes `key` to the UI settings file. */
function usePersistedUiSetting<T>(key: keyof UiSettings, initial: T) {
    const [value, setValue] = useState<T>(initial);
    const change = useCallback(
        (v: T) => {
            setValue(v);
            void settingsApi.saveUiSettings({ [key]: v } as Partial<UiSettings>).catch(() => {});
        },
        [key],
    );
    return [value, setValue, change] as const;
}

export interface ImportPreferences {
    /** File menu / shortcut: pick a MIDI file and import it at the playhead on the selected track. */
    openMidiImportFromMenu: () => void;
    /** Window request (file association / drop / file browser): import one file directly. */
    openMidiImportForFile: (detail: ImportMidiRequestDetail) => void;
    /** File menu: pick a MIDI file and open the tempo-map import dialog for it. */
    openMidiTempoMapImport: () => void;
    /** Source file of the tempo-map import dialog (`null` = dialog closed). */
    tempoMapImportPath: string | null;
    closeMidiTempoMapImport: () => void;
    autoReloadModifiedMedia: boolean;
    onAutoReloadModifiedMediaChange: (v: boolean) => void;
    loopNewClips: boolean;
    onLoopNewClipsChange: (v: boolean) => void;
}

export function useImportPreferences(): ImportPreferences {
    const dispatch = useAppDispatch();

    /** 从 MIDI 导入速度映射的源文件（null = 对话框关闭）。 */
    const [tempoMapImportPath, setTempoMapImportPath] = useState<string | null>(null);
    const [autoReloadModifiedMedia, setAutoReloadModifiedMedia, onAutoReloadModifiedMediaChange] =
        usePersistedUiSetting("autoReloadModifiedMedia", true);
    // 为新的音频块启用循环（Loop / 循环源，默认开启）
    const [loopNewClips, setLoopNewClips, onLoopNewClipsChange] = usePersistedUiSetting(
        "loopNewClips",
        true,
    );

    // 加载 UI 持久化设置，并回填本地的媒体开关。
    //
    // 【为什么唯一一次 get_ui_settings 由这里发起】后端的 get_ui_settings 不是
    // 纯读；启动路径此前有两轮往返（boot effect 里的 thunk + 本处的直读）。
    // 现在这次加载由本 effect 持有：unwrap 得到的载荷喂给下面的 setState，
    // 同时经 loadUiSettings.fulfilled 进入各切片（autoCrossfade / 吸附
    // 等全局项的权威来源仍是那些 reducer）。
    useEffect(() => {
        let cancelled = false;
        dispatch(loadUiSettings())
            .unwrap()
            .then((s) => {
                if (cancelled) return;
                if (typeof s?.autoReloadModifiedMedia === "boolean") {
                    setAutoReloadModifiedMedia(s.autoReloadModifiedMedia);
                }
                if (typeof s?.loopNewClips === "boolean") {
                    setLoopNewClips(s.loopNewClips);
                }
            })
            .catch(() => {
                // 读不到设置时保持出厂默认；切片 reducer 同样不会执行。
            });
        return () => {
            cancelled = true;
        };
        // The raw setters are stable `useState` setters.
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [dispatch]);

    /**
     * 没有对话框的 MIDI 导入（菜单 / 文件关联 / 默认拖放共用）。
     *
     * 默认值集中在 `MIDI_DIRECT_IMPORT`。一次导入 = 一个撤销步，所以"做错了"
     * 有全局撤销；角色、拆分都是**事后**动作（片段右键菜单）。
     *
     * 【为什么导入后**不**打开 MIDI 编辑器】用户拖一个 .mid 进来，想要的是时间轴上
     * 多出一条片段；不是丢掉当前布局、把焦点切到一个他还没选中的编辑器上。
     * REAPER 导入 MIDI 也不会打开 MIDI 编辑器。真正的反馈是片段出现在时间轴上，
     * 而"想编辑它"有它自己的入口（双击片段）。
     */
    const importMidiDirectly = useCallback(
        async (midiPath: string, trackId: string | null, startSec: number) => {
            await dispatch(importMidiDirectRemote({ midiPath, trackId, startSec })).unwrap();
        },
        [dispatch],
    );

    // 文件 → 导入 MIDI：**选文件之后直接导入**，不再先问五个问题。
    // playheadSec / selectedTrackId 只在选完文件的瞬间需要快照，经 store.getState()
    // 读取即可 —— 订阅它们会让外壳随播放头移动 / seek 高频重渲。
    const openMidiImportFromMenu = useCallback(async () => {
        const picked = await webApi.openMidiDialog();
        if (!picked.ok || picked.canceled || !picked.path) return;
        const state = store.getState();
        await importMidiDirectly(
            picked.path,
            selectSelectedTrackId(state) ?? null,
            selectPlayheadSec(state) ?? 0,
        );
    }, [importMidiDirectly]);

    // 文件关联 / 系统"打开方式"：与菜单导入同一件事 —— 立即导入，不弹窗。
    const openMidiImportForFile = useCallback(
        (detail: ImportMidiRequestDetail) => {
            void importMidiDirectly(detail.path, detail.trackId ?? null, detail.startSec ?? 0);
        },
        [importMidiDirectly],
    );

    /**
     * 文件 → 从 MIDI 导入速度映射。
     *
     * 【为什么是一条独立命令】tempo map 是**工程级**数据。把它挂在"导入为音高参考块"
     * 下面，等于说"只有音高参考块才需要速度"—— 而任何 MIDI 导入都可能需要它。
     */
    const openMidiTempoMapImport = useCallback(async () => {
        const picked = await webApi.openMidiDialog();
        if (!picked.ok || picked.canceled || !picked.path) return;
        setTempoMapImportPath(picked.path);
    }, []);

    const closeMidiTempoMapImport = useCallback(() => setTempoMapImportPath(null), []);

    return {
        openMidiImportFromMenu: () => void openMidiImportFromMenu(),
        openMidiImportForFile,
        openMidiTempoMapImport: () => void openMidiTempoMapImport(),
        tempoMapImportPath,
        closeMidiTempoMapImport,
        autoReloadModifiedMedia,
        onAutoReloadModifiedMediaChange,
        loopNewClips,
        onLoopNewClipsChange,
    };
}
